//! Issuing an invoice: number, booking and freezing in one order.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

use crate::articles;
use crate::money::{format_decimal, money, parse_value, times, vat, vat_within};
use crate::state::{Books, Group, books, debtor_name, group_of, makes_items, year_of};
use crate::{
    ACCOUNT, DEBTOR, ENTRY, ENTRY_LINE, Host, INVOICE, ISSUER, LINE, OPEN_TASK, TAX_ACCOUNT, dates,
    day, end_of, error, find, first_end, has, hook_only, int, local, module_room, needs,
    next_number, not_allowed, part, text,
};

/// One line of a journal entry to be booked.
pub struct Booking<'a> {
    pub account: &'a str,
    pub debit: bool,
    pub amount: i128,
    /// The VAT of a revenue line as `accounting` keeps it at the line, else empty.
    pub vat: Map<String, Value>,
}

/// What a journal entry of this module says.
pub struct EntryData<'a> {
    pub number: &'a str,
    pub text: &'a str,
    pub date: &'a str,
    pub due: &'a str,
    pub service: Option<(&'a str, &'a str)>,
    pub year: &'a str,
    pub debtor: Option<&'a str>,
    pub currency: &'a str,
}

/// The operations of a finalized entry; its local name is the answer's first value.
pub fn entry_ops(e: &EntryData, lines: &[Booking]) -> (String, Vec<Value>) {
    // the kernel tells a module only its own rooms: book where the first ledger account lies
    let like = lines.first().map_or("", |l| l.account);
    let name = local("entry", e.number);
    let mut values = json!({ "documentDate": e.date, "postingDate": e.date, "documentNumber": e.number,
        "text": e.text, "dueDate": e.due, "status": "finalized" });
    if let Some((start, end)) = e.service {
        values["serviceStart"] = json!(start);
        values["serviceEnd"] = json!(end);
    }
    let mut ops = vec![
        json!({ "op": "create", "ref": name, "sameRoomsAs": like, "types": { ENTRY: values } }),
        json!({ "op": "link", "reference": "accounting:JournalEntry.fiscalYear", "from": name, "to": e.year }),
    ];
    if let Some(d) = e.debtor {
        ops.push(json!({ "op": "link", "reference": "accounting:JournalEntry.debtor", "from": name, "to": d }));
    }
    for (i, l) in lines.iter().enumerate() {
        let line = format!("{name}_{i}");
        let mut values = l.vat.clone();
        values.insert(
            "side".into(),
            json!(if l.debit { "debit" } else { "credit" }),
        );
        values.insert("amount".into(), money(l.amount, e.currency));
        ops.push(json!({ "op": "create", "ref": line, "sameRoomsAs": like, "types": { ENTRY_LINE: values } }));
        ops.push(json!({ "op": "link", "reference": "accounting:JournalLine.entry", "from": line, "to": name }));
        ops.push(json!({ "op": "link", "reference": "accounting:JournalLine.account", "from": line, "to": l.account }));
    }
    (name, ops)
}

/// The amounts of an invoice: per revenue account net, per VAT rate tax.
#[derive(Debug, Default, PartialEq)]
pub struct Sums {
    pub accounts: Vec<(String, i128)>,
    pub taxes: Vec<(i128, i128)>,
    pub net: i128,
    pub tax: i128,
    /// Per revenue account its VAT today, for the lines of the entry: the account may change later.
    pub vat: BTreeMap<String, Map<String, Value>>,
    /// The VAT categories in use.
    pub categories: BTreeSet<String>,
    /// Is revenue without VAT among it that does not say why?
    pub unexplained: bool,
}

fn bad_line(position: i64, reason: &str) -> String {
    error(
        "invoicing.bad_line",
        422,
        &format!("a position cannot be invoiced: {reason}"),
        "Correct the position.",
        json!({ "position": position, "reason": reason }),
    )
}

/// Positions in cents. Net prices: VAT once per category and rate on the sum. End prices
/// (`priceIncludesTax`): VAT once per category and rate out of the sum, the net is the rest, so the
/// customer pays exactly the end prices. Both kinds may stand on one invoice. The VAT is that of the
/// revenue account, unless the position says `taxCategory` and `taxRate` itself, as a journal line may.
pub fn sums(host: &dyn Host, lines: &[(i64, Map<String, Value>, String)]) -> Result<Sums, String> {
    let large = || bad_line(0, "the amount is too large");
    let mut out = Sums::default();
    let mut accounts: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    // category, rate and kind of price → sum per account, in the order of the positions
    let mut groups: BTreeMap<(String, i128, bool), Vec<(String, i128)>> = BTreeMap::new();
    for (pos, l, account) in lines {
        let number = |k: &str| {
            parse_value(l.get(k).unwrap_or(&Value::Null))
                .map_err(|_| bad_line(*pos, &format!("no valid {k}")))
        };
        let amount = times(number("quantity")?, number("unitPrice")?)
            .ok_or_else(|| bad_line(*pos, "the amount is too large"))?;
        if !accounts.contains_key(account) {
            let view = host.get(account)?;
            let a =
                part(&view, ACCOUNT).ok_or_else(|| bad_line(*pos, "the account cannot be read"))?;
            if text(a, "kind") != Some("revenue") {
                return Err(bad_line(*pos, "the account is no revenue account"));
            }
            if a.get("active") == Some(&json!(false)) {
                return Err(bad_line(*pos, "the account is not active any more"));
            }
            accounts.insert(account.clone(), a.clone());
        }
        let a = &accounts[account];
        let own = text(l, "taxCategory");
        let category = own
            .or(text(a, "vatCategory"))
            .ok_or_else(|| bad_line(*pos, "the account has no VAT category"))?;
        let given = if own.is_some() {
            l.get("taxRate")
        } else {
            a.get("vatRate")
        };
        let rate = match given.filter(|v| !v.is_null()) {
            Some(v) => parse_value(v).map_err(|_| bad_line(*pos, "the VAT rate is not valid"))?,
            None => 0,
        };
        if (category == "S") != (rate > 0) {
            return Err(bad_line(*pos, "the VAT rate does not fit its category"));
        }
        if own.is_none() {
            let vat = out.vat.entry(account.clone()).or_default();
            vat.insert("taxCategory".into(), json!(category));
            if let (true, Some(v)) = (rate > 0, given) {
                vat.insert("taxRate".into(), v.clone());
            } else if let Some(why) = text(a, "exemptionReason") {
                vat.insert("exemptionReason".into(), json!(why));
            }
        }
        let why = match own {
            Some(c) => text(l, "exemptionReason")
                .or(text(a, "exemptionReason").filter(|_| text(a, "vatCategory") == Some(c))),
            None => text(a, "exemptionReason"),
        };
        out.unexplained |= !["S", "Z"].contains(&category) && why.is_none();
        out.categories.insert(category.into());
        let category = category.to_string();
        let gross = l.get("priceIncludesTax") == Some(&json!(true));
        let group = groups.entry((category, rate, gross)).or_default();
        match group.iter_mut().find(|(a, _)| a == account) {
            Some((_, sum)) => *sum = sum.checked_add(amount).ok_or_else(large)?,
            None => group.push((account.clone(), amount)),
        }
    }
    if groups.keys().any(|(c, _, _)| c == "O") && groups.keys().any(|(c, _, _)| c != "O") {
        return Err(bad_line(
            0,
            "revenue not subject to VAT needs an invoice of its own",
        ));
    }
    let add = |list: &mut Vec<(String, i128)>, account: String, v: i128| match list
        .iter_mut()
        .find(|(a, _)| *a == account)
    {
        Some((_, sum)) => *sum += v,
        None => list.push((account, v)),
    };
    for ((_, rate, gross), accounts) in groups {
        let mut sum = 0i128;
        for (_, v) in &accounts {
            sum = sum.checked_add(*v).ok_or_else(large)?;
        }
        let tax = if gross {
            vat_within(sum, rate)
        } else {
            vat(sum, rate)
        }
        .ok_or_else(large)?;
        let net = if gross { sum - tax } else { sum };
        // several accounts share the net of end prices; cents left over go to the largest one
        let mut shares = accounts;
        if gross && tax != 0 {
            for (_, v) in shares.iter_mut() {
                *v -= vat_within(*v, rate).ok_or_else(large)?;
            }
            let rest = net - shares.iter().map(|(_, v)| v).sum::<i128>();
            if let Some(largest) = shares.iter_mut().max_by_key(|(_, v)| *v) {
                largest.1 += rest;
            }
        }
        for (account, v) in shares {
            add(&mut out.accounts, account, v);
        }
        if tax != 0 {
            match out.taxes.iter_mut().find(|(r, _)| *r == rate) {
                Some((_, t)) => *t += tax,
                None => out.taxes.push((rate, tax)),
            }
        }
        out.net += net;
        out.tax += tax;
    }
    if out.accounts.iter().any(|(_, v)| *v <= 0) {
        return Err(bad_line(
            0,
            "the positions of an account do not add up to a positive amount",
        ));
    }
    if out.taxes.iter().any(|(_, v)| *v <= 0) {
        return Err(bad_line(
            0,
            "the VAT of a rate does not add up to a positive amount",
        ));
    }
    Ok(out)
}

/// The account VAT of a rate is booked on.
pub(crate) fn tax_account(sys: &dyn Host, rate: i128) -> Result<Option<String>, String> {
    for id in find(sys, TAX_ACCOUNT, None, 500)? {
        let v = sys.get(&id)?;
        if part(&v, TAX_ACCOUNT).is_some_and(|t| parse_value(&t["rate"]) == Ok(rate)) {
            return Ok(first_end(&v, "taxBookedOn"));
        }
    }
    Ok(None)
}

/// The date of a draft as `day` takes it; none means today.
fn view_date(inv: &Map<String, Value>) -> Value {
    json!({ "date": text(inv, "date") })
}

/// The recipient of an invoice, and what is missing there or at the issuer (§ 14 UStG).
pub struct Buyer {
    pub name: Option<String>,
    /// Name and address in lines, as they are kept with the invoice.
    pub address: String,
    pub group: Group,
    pub missing: Vec<&'static str>,
    /// Has the issuer a VAT ID, has it another identifier, has the customer a VAT ID?
    ids: [bool; 3],
}

impl Buyer {
    /// What an electronic invoice (EN 16931) needs besides, depending on the VAT of its revenue.
    pub fn lacks(&self, sums: &Sums) -> Vec<&'static str> {
        let [vat_id, other_id, customer_vat_id] = self.ids;
        let has = |c: &str| sums.categories.contains(c);
        let mut out = vec![];
        if !other_id && (has("O") || !vat_id) {
            out.push("issuer.sellerId");
        }
        if has("G") && !vat_id {
            out.push("issuer.vatId");
        }
        if has("AE") && !customer_vat_id {
            out.push("customer.vatId");
        }
        if sums.unexplained {
            out.push("exemptionReason");
        }
        out
    }
}

/// Reads the issuer and the customer as the module's account.
pub fn buyer(sys: &dyn Host, customer: Option<&str>) -> Result<Buyer, String> {
    let mut missing = vec![];
    let issuer = match find(sys, ISSUER, None, 1)?.first() {
        Some(i) => sys.get(i)?,
        None => Value::Null,
    };
    let empty = Map::new();
    let iss = part(&issuer, ISSUER).unwrap_or(&empty);
    for (k, what) in [
        ("name", "issuer.name"),
        ("street", "issuer.street"),
        ("postcode", "issuer.postcode"),
        ("city", "issuer.city"),
    ] {
        if text(iss, k).is_none() {
            missing.push(what);
        }
    }
    if text(iss, "vatId").is_none() && text(iss, "taxNumber").is_none() {
        missing.push("issuer.taxNumber");
    }
    let view = match customer {
        Some(c) => sys.get(c)?,
        None => Value::Null,
    };
    let deb = part(&view, DEBTOR).unwrap_or(&empty);
    let name = debtor_name(&view);
    if name.is_none() {
        missing.push("customer.name");
    }
    for (k, what) in [
        ("street", "customer.street"),
        ("postcode", "customer.postcode"),
        ("city", "customer.city"),
    ] {
        if text(deb, k).is_none() {
            missing.push(what);
        }
    }
    let group = group_of(sys, customer.map(|_| &view))?;
    if group.way == "mail" && text(deb, "email").is_none() {
        missing.push("customer.email");
    }
    let address: Vec<String> = [
        name.clone(),
        // from `accounting` 0.7.0 on
        text(deb, "contactName").map(String::from),
        text(deb, "street").map(String::from),
        Some(format!(
            "{} {}",
            text(deb, "postcode").unwrap_or(""),
            text(deb, "city").unwrap_or("")
        )),
        text(deb, "country").map(String::from),
    ]
    .into_iter()
    .flatten()
    .collect();
    Ok(Buyer {
        name,
        address: address.join("\n"),
        group,
        missing,
        ids: [
            text(iss, "vatId").is_some(),
            text(iss, "registration")
                .or(text(iss, "sellerId"))
                .is_some(),
            text(deb, "vatId").is_some(),
        ],
    })
}

/// Operation `issue` (`{id, version?}`): give a draft its number, book it and freeze it.
pub fn issue(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let view = host.get(id)?;
    let inv = part(&view, INVOICE).ok_or_else(|| {
        error(
            "invoicing.not_an_invoice",
            404,
            "the object is not an invoice",
            "Pass the ID of an invoicing:Invoice.",
            json!({ "id": id }),
        )
    })?;
    if text(inv, "status") != Some("draft") {
        return Err(error(
            "invoicing.already_issued",
            409,
            "the invoice is already issued",
            "Nothing to do.",
            json!({ "id": id }),
        ));
    }
    if !host.may(id, "freeze")? {
        // the kernel does not say why; an open task at the draft or a position is the likely reason
        let sys = host.system()?;
        let mut all = end_of(host, &view, id, "lines")?;
        all.push(id.into());
        if all
            .iter()
            .any(|o| sys.get(o).is_ok_and(|v| has(&v, OPEN_TASK)))
        {
            return Err(error(
                "invoicing.open_task",
                409,
                "a task at the draft or one of its positions is still open",
                "Finish the task first. Issuing also needs the right to do so.",
                json!({ "id": id }),
            ));
        }
        return Err(not_allowed("issue invoices"));
    }
    // what is issued is what the person saw; positions are parts, their changes count as well
    let seen = params.get("version").filter(|v| !v.is_null());
    if seen.is_some_and(|v| *v != view["_version"]) {
        return Err(error(
            "invoicing.draft_changed",
            409,
            "somebody changed the draft in the meantime",
            "Open it again, look at it and issue it then.",
            json!({ "id": id }),
        ));
    }
    let sys = host.system()?;
    let sys = sys.as_ref();
    let set: Books = books(sys)?;

    let customer = first_end(&view, "customer");
    let buyer = buyer(sys, customer.as_deref())?;
    let mut missing = buyer.missing.clone();
    let group = buyer.group.clone();

    let (start, end) = (text(inv, "serviceStart"), text(inv, "serviceEnd"));
    let service = match (start, end) {
        (Some(s), Some(e)) => Some((s, e)),
        (Some(d), None) | (None, Some(d)) => Some((d, d)),
        (None, None) => None,
    };
    if service.is_none() {
        missing.push("serviceStart");
    }
    let mut lines = vec![];
    for l in end_of(sys, &view, id, "lines")? {
        let v = sys.get(&l)?;
        let Some(p) = part(&v, LINE) else { continue };
        let pos = int(p, "position").unwrap_or(0);
        if text(p, "description").is_none() {
            missing.push("lines.description");
        }
        match first_end(&v, "account") {
            Some(a) => lines.push((pos, p.clone(), a)),
            None => missing.push("lines.account"),
        }
    }
    lines.sort_by_key(|(p, _, _)| *p);
    if lines.is_empty() {
        missing.push("lines");
    }
    match &set.receivables {
        Some(r) if makes_items(sys, r)? => {}
        _ => missing.push("settings.receivables"),
    }
    // goods: without `stock` there is nothing to hand out
    let sold = articles::sold(&lines);
    let stock = !sold.is_empty() && articles::stock_active(sys)?;
    let from = if stock && inv.get("handedOver") == Some(&json!(true)) {
        let from = text(inv, "handedOverFrom");
        if from.is_none() {
            missing.push("handedOverFrom");
        }
        from
    } else {
        None
    };
    let sums = if missing.is_empty() {
        sums(sys, &lines)?
    } else {
        Sums::default()
    };
    if missing.is_empty() {
        missing.extend(buyer.lacks(&sums));
    }
    let mut taxes = vec![];
    for (rate, tax) in &sums.taxes {
        match tax_account(sys, *rate)? {
            Some(a) => taxes.push((a, *tax)),
            None => missing.push("settings.taxAccount"),
        }
    }
    let today = sys.today()?;
    let date = day(&view_date(inv), "date", &today)?;
    let year = year_of(sys, &date)?;
    if year.is_none() {
        missing.push("fiscalYear");
    }
    let due =
        text(inv, "dueDate").map_or_else(|| dates::add(&date, group.payment_days), String::from);
    missing.sort_unstable();
    missing.dedup();
    let (Some(year), Some(receivables), Some(customer), Some(buyer_name), true) = (
        year,
        set.receivables,
        customer,
        buyer.name,
        missing.is_empty(),
    ) else {
        return Err(error(
            "invoicing.incomplete",
            422,
            "the invoice cannot be issued: something is missing",
            "Fill in what `missing` names, then issue it again. `issuer` is accounting:Issuer, `customer` the billing data of the person or company, `settings` the module's settings, `fiscalYear` an open fiscal year for the invoice date.",
            json!({ "id": id, "missing": missing }),
        ));
    };
    if due < date || service.is_some_and(|(s, e)| e < s) {
        return Err(error(
            "invoicing.bad_date",
            422,
            "the dates of the invoice are in the wrong order",
            "The due date is not before the invoice date, and the service does not end before it starts.",
            json!({ "date": date, "dueDate": due }),
        ));
    }

    let currency = text(inv, "currency").unwrap_or("EUR").to_string();
    let total = sums.net + sums.tax;
    let number = next_number(sys, &module_room(sys)?, &set.invoice_prefix, &date)?;
    let mut bookings = vec![Booking {
        account: &receivables,
        debit: true,
        amount: total,
        vat: Map::new(),
    }];
    bookings.extend(sums.accounts.iter().map(|(a, v)| Booking {
        account: a,
        debit: false,
        amount: *v,
        vat: sums.vat.get(a).cloned().unwrap_or_default(),
    }));
    bookings.extend(taxes.iter().map(|(a, v)| Booking {
        account: a,
        debit: false,
        amount: *v,
        vat: Map::new(),
    }));
    let entry = EntryData {
        number: &number,
        text: text(inv, "subject").unwrap_or(&buyer_name),
        date: &date,
        due: &due,
        service,
        year: &year,
        debtor: Some(&customer),
        currency: &currency,
    };
    let (name, mut ops) = entry_ops(&entry, &bookings);
    ops.push(json!({ "op": "update", "id": id, "types": { INVOICE: {
        "status": "issued", "number": number, "date": date, "dueDate": due, "currency": currency,
        "buyerText": buyer.address, "net": money(sums.net, &currency), "tax": money(sums.tax, &currency),
        "total": money(total, &currency) } } }));
    ops.push(
        json!({ "op": "link", "reference": "invoicing:Invoice.entry", "from": id, "to": name }),
    );
    ops.push(json!({ "op": "link", "reference": "invoicing:Invoice.issuedBy", "from": id, "to": host.me() }));
    ops.push(json!({ "op": "freeze", "id": id }));
    let done = sys.order(&json!({ "ops": ops, "expectVersions": { id: view["_version"] } }))?;
    let mut out = json!({ "id": id, "number": number, "date": date, "dueDate": due,
        "total": format_decimal(total), "currency": currency, "entry": done[&name] });
    if stock {
        // as the caller: taking goods out needs a profile of `stock`, noting them does not
        out["handOver"] = articles::hand_over(host, id, &sold, from)?;
    }
    Ok(out)
}

/// Operation `copyAsDraft` (`{id}`): a new draft with the same customer, texts and positions.
pub fn copy_as_draft(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let view = host.get(id)?;
    let inv = part(&view, INVOICE).ok_or_else(|| {
        error(
            "invoicing.not_an_invoice",
            404,
            "the object is not an invoice",
            "Pass the ID of an invoicing:Invoice.",
            json!({ "id": id }),
        )
    })?;
    if text(inv, "kind") == Some("cancellation") {
        return Err(error(
            "invoicing.not_an_invoice",
            422,
            "a cancellation is not copied",
            "Copy the invoice it takes back.",
            json!({ "id": id }),
        ));
    }
    let room = module_room(host)?;
    let pick = |p: &Map<String, Value>, keys: &[&str]| -> Map<String, Value> {
        keys.iter()
            .filter_map(|k| Some((k.to_string(), p.get(*k).filter(|v| !v.is_null())?.clone())))
            .collect()
    };
    let mut values = pick(
        inv,
        &[
            "serviceStart",
            "serviceEnd",
            "orderReference",
            "subject",
            "intro",
            "closing",
            "currency",
        ],
    );
    values.insert("kind".into(), json!("invoice"));
    values.insert("status".into(), json!("draft"));
    let copy = local("copy", id);
    let mut ops =
        vec![json!({ "op": "create", "ref": copy, "room": room, "types": { INVOICE: values } })];
    if let Some(c) = first_end(&view, "customer") {
        ops.push(json!({ "op": "link", "reference": "invoicing:Invoice.customer", "from": copy, "to": c }));
    }
    for l in end_of(host, &view, id, "lines")? {
        let v = host.get(&l)?;
        let Some(p) = part(&v, LINE) else { continue };
        let line = local("copy", &l);
        ops.push(json!({ "op": "create", "ref": line, "room": room,
            "types": { LINE: pick(p, &["position", "description", "quantity", "unit", "unitPrice", "priceIncludesTax", "article",]) } }));
        ops.push(json!({ "op": "link", "reference": "invoicing:Line.invoice", "from": line, "to": copy }));
        if let Some(a) = first_end(&v, "account") {
            ops.push(json!({ "op": "link", "reference": "invoicing:Line.account", "from": line, "to": a }));
        }
    }
    let done = host.order(&Value::Array(ops))?;
    Ok(json!({ "id": done[&copy] }))
}

/// Hook `before` on invoices: what only the module writes stays its own. A draft is created as such;
/// number, amounts, booking and freezing come from `issue`. An issued invoice is never deleted.
pub fn guard_invoice(host: &dyn Host, params: &Value) -> Result<Value, String> {
    hook_only(params)?;
    if host.me() == host.system()?.me() {
        return Ok(json!({}));
    }
    let refuse = |what: &str| {
        Err(error(
            "invoicing.module_only",
            409,
            &format!("{what} is written only by the module"),
            "Issue the draft with the operation `issue`; correct an issued invoice with a new one.",
            json!({ "id": params["id"] }),
        ))
    };
    match params["on"].as_str() {
        Some("freeze") => refuse("the frozen state of an invoice"),
        Some("link") => refuse("the booking or cancellation of an invoice"),
        Some("delete") => {
            let Some(id) = params["id"].as_str() else {
                return Ok(json!({}));
            };
            match host.get(id)? {
                v if part(&v, INVOICE).is_some_and(|i| text(i, "status") == Some("issued")) => {
                    Err(error(
                        "invoicing.not_deletable",
                        409,
                        "an issued invoice cannot be deleted",
                        "Issued invoices are kept.",
                        json!({ "id": id }),
                    ))
                }
                _ => Ok(json!({})),
            }
        }
        _ => {
            let values = &params["op"]["types"][INVOICE];
            for k in ["number", "buyerText", "net", "tax", "total", "cancelReason"] {
                if values.get(k).is_some_and(|v| !v.is_null()) {
                    return refuse(&format!("`{k}`"));
                }
            }
            for (k, only) in [("status", "draft"), ("kind", "invoice")] {
                if values.get(k).is_some_and(|v| v != only) {
                    return refuse(&format!("`{k}`"));
                }
            }
            Ok(json!({}))
        }
    }
}
