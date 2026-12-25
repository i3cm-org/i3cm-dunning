//! The letters: each issued invoice, cancellation and reminder gets one document, which the module
//! `tpl` makes from a template. Asked for by a schedule, not when the invoice is issued, so that a
//! template that fails keeps nobody from issuing.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

use crate::dunning::BUDGET;
use crate::issue::tax_account;
use crate::money::{CENT, format_decimal, parse_money, parse_value, times, vat, vat_within};
use crate::state::{State, debtor_name, group_of};
use crate::{
    ACCOUNT, DEBTOR, ENTRY_LINE, Host, INVOICE, ISSUER, LINE, OPEN_ITEM, REMINDER, dates, end_of,
    error, find, first_end, has, int, local, module_only, module_room, part, text,
};

pub const TEMPLATE: &str = "tpl:Template";
pub const EDITION: &str = "tpl:Edition";
const RETIRED: &str = "tpl:Retired";
pub const PAPER: &str = "invoicing:Paper";
pub const HELD: &str = "invoicing:LetterHeld";
// a query may follow references only by named filters
const NO_INVOICE_PAPER: &str = "@invoicing:invoiceUnwritten";
const NO_REMINDER_PAPER: &str = "@invoicing:reminderUnwritten";
/// Letters in one run at most: `tpl` checks each document again at the end of the order, and that counts
/// against the ten seconds of the order as well.
const PORTION: usize = 6;
/// Letters put off are looked at once a day.
const HELD_DUE: &str = "heldOn < today()";

/// The templates the module brings: purpose, name, kind, type, title and file.
const BROUGHT: [(&str, &str, &str, &str, &str, &str); 3] = [
    (
        "invoicing:invoice",
        "Rechnung",
        "invoice",
        INVOICE,
        "Rechnung {invoice.number}",
        include_str!("../templates/invoice.typ"),
    ),
    (
        "invoicing:cancellation",
        "Stornorechnung",
        "invoice",
        INVOICE,
        "Stornorechnung {invoice.number}",
        include_str!("../templates/invoice.typ"),
    ),
    (
        "invoicing:reminder.1",
        "Mahnung",
        "dunning",
        REMINDER,
        "Mahnung {reminder.number}",
        include_str!("../templates/reminder.typ"),
    ),
];

/// The room `tpl`, which lies beside the module's own.
fn templates_room(sys: &dyn Host) -> Result<String, String> {
    let beside = first_end(&sys.get(&module_room(sys)?)?, "parent");
    for id in find(sys, "base:Room", Some("name = 'tpl'"), 100)? {
        if first_end(&sys.get(&id)?, "parent") == beside {
            return Ok(id);
        }
    }
    Err(error(
        "invoicing.no_room",
        409,
        "the room of the module tpl is missing",
        "Ask the operator to sync the module tpl.",
        json!({}),
    ))
}

/// Brings the templates that are missing. One that is there stays, retired or changed by an author.
/// Answers how many steps it made: `tpl` publishes an edition only in an order in which nobody else wrote
/// it, so a template is made in one run and published in the next.
pub fn bring_templates(sys: &dyn Host) -> Result<usize, String> {
    let made = "purpose.startsWith('invoicing:') and _createdBy = %me";
    let mut steps = 0;
    for id in find(sys, TEMPLATE, Some(made), 20)? {
        let v = sys.get(&id)?;
        let draft = first_end(&v, "editions").filter(|_| first_end(&v, "current").is_none());
        let Some(draft) = draft.filter(|_| !has(&v, RETIRED)) else {
            continue;
        };
        // an author was at it meanwhile: a refusal of `publish` would take back every run
        let found = sys.call("tpl:check", &json!({ "edition": draft }))?;
        let wrong = |f: &Value| f["level"] == "error";
        if !found["findings"]
            .as_array()
            .is_some_and(|f| f.iter().any(wrong))
        {
            sys.call("tpl:publish", &json!({ "template": id }))?;
            steps += 1;
        }
    }
    if steps > 0 {
        return Ok(steps);
    }
    for (purpose, name, kind, for_type, title, file) in BROUGHT {
        let there = format!("purpose = '{purpose}'");
        if !find(sys, TEMPLATE, Some(&there), 1)?.is_empty() {
            continue;
        }
        let room = templates_room(sys)?;
        let (series, edition) = (local("template", purpose), local("edition", purpose));
        let mut technique = json!({ "engine": "typst", "output": "pdf", "titlePattern": title });
        if kind == "invoice" {
            technique["pdfStandard"] = json!("a-3b");
            technique["eInvoice"] = json!("factur-x-en16931");
        }
        let ticket = sys.upload(file.as_bytes())?;
        sys.order(&json!([
            { "op": "create", "ref": series, "room": room, "types": { TEMPLATE: { "name": name, "kind": kind, "purpose": purpose, "forType": for_type } } },
            { "op": "create", "ref": edition, "room": room, "types": { EDITION: technique } },
            { "op": "link", "reference": "tpl:Edition.template", "from": edition, "to": series },
            { "op": "content", "id": edition, "mediaType": "text/plain", "filename": "template.typ", "ticket": ticket },
        ]))?;
        steps += 1;
    }
    Ok(steps)
}

/// The template in force for a purpose and a type; none if the tenant retired it.
fn in_force(sys: &dyn Host, purpose: &str, for_type: &str) -> Result<Option<String>, String> {
    for id in find(sys, TEMPLATE, Some(&format!("purpose = '{purpose}'")), 20)? {
        let v = sys.get(&id)?;
        let fits =
            part(&v, TEMPLATE).is_some_and(|p| text(p, "forType").is_none_or(|t| t == for_type));
        // `tpl` would refuse, and a refused call takes back the whole run
        if fits && !has(&v, RETIRED) && first_end(&v, "current").is_some() {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Text as the electronic invoice takes it: on one line, without control characters, not too long.
fn plain_text(t: &str, most: usize) -> String {
    let words: Vec<&str> = t.split_whitespace().collect();
    words
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(most)
        .collect()
}

fn unfit(why: &str) -> String {
    error(
        "invoicing.letter_unfit",
        422,
        &format!("the letter cannot be written: {why}"),
        "Report this.",
        json!({ "reason": why }),
    )
}

/// The attributes of `from` under the names of the invoice form of `tpl`; empty ones are left out.
fn named(p: &Map<String, Value>, names: &[(&str, &str)]) -> Map<String, Value> {
    names
        .iter()
        .filter_map(|(from, to)| Some((to.to_string(), json!(plain_text(text(p, from)?, 200)))))
        .collect()
}

/// Issuer, customer and bank account.
fn parties(sys: &dyn Host, customer: &Value) -> Result<Value, String> {
    let issuer = match find(sys, ISSUER, None, 1)?.first() {
        Some(i) => sys.get(i)?,
        None => return Err(unfit("there is no issuer")),
    };
    let iss = part(&issuer, ISSUER).ok_or_else(|| unfit("the issuer cannot be read"))?;
    let mut seller = named(
        iss,
        &[
            ("name", "name"),
            ("street", "street"),
            ("postcode", "postcode"),
            ("city", "city"),
            ("country", "country"),
            ("vatId", "vatId"),
            ("taxNumber", "taxNumber"),
            ("registration", "registration"),
            ("sellerId", "id"),
            ("email", "email"),
        ],
    );
    let contact = named(
        iss,
        &[
            ("contactName", "name"),
            ("contactPhone", "phone"),
            ("contactEmail", "email"),
        ],
    );
    if !contact.is_empty() {
        seller.insert("contact".into(), Value::Object(contact));
    }
    let deb = part(customer, DEBTOR).ok_or_else(|| unfit("the customer cannot be read"))?;
    let mut buyer = named(
        deb,
        &[
            ("contactName", "contactName"),
            ("street", "street"),
            ("postcode", "postcode"),
            ("city", "city"),
            ("country", "country"),
            ("vatId", "vatId"),
            ("number", "number"),
            ("email", "email"),
        ],
    );
    let name = debtor_name(customer).ok_or_else(|| unfit("the customer has no name"))?;
    buyer.insert("name".into(), json!(name));
    let mut out = json!({ "seller": seller, "buyer": buyer });
    if text(iss, "iban").is_some() {
        let mut pay = named(
            iss,
            &[
                ("iban", "iban"),
                ("bic", "bic"),
                ("accountName", "accountName"),
            ],
        );
        pay.insert("means".into(), json!("58"));
        out["payment"] = Value::Object(pay);
    }
    Ok(out)
}

/// A quantity as people write it: `3`, `2.5`.
fn plain(v: i128) -> String {
    let s = format_decimal(v);
    match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.').into(),
        false => s,
    }
}

/// VAT category and rate.
type Rate = (String, i128);

/// Lines, VAT and reasons of an issued invoice in the invoice form of `tpl`, as they were booked.
/// `positions` are the ones the customer agreed to, end prices included, for the picture; `lines`
/// say the same in net prices, as the electronic invoice wants them.
fn amounts(sys: &dyn Host, id: &str, view: &Value) -> Result<Value, String> {
    let inv = part(view, INVOICE).ok_or_else(|| unfit("the invoice cannot be read"))?;
    let entry = first_end(view, "entry").ok_or_else(|| unfit("the invoice is not booked"))?;
    // what the entry says: per revenue account its VAT, per other account the amount
    let mut rates: BTreeMap<String, Rate> = BTreeMap::new();
    let mut reasons: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut others: BTreeMap<String, i128> = BTreeMap::new();
    let ev = sys.get(&entry)?;
    for l in end_of(sys, &ev, &entry, "lines")? {
        let v = sys.get(&l)?;
        let (Some(p), Some(account)) = (part(&v, ENTRY_LINE), first_end(&v, "account")) else {
            return Err(unfit("a line of the entry cannot be read"));
        };
        if text(p, "side") != Some("credit") {
            continue;
        }
        let (amount, _) = parse_money(&p["amount"]).map_err(|_| unfit("an amount is not valid"))?;
        let av = sys.get(&account)?;
        let a = part(&av, ACCOUNT).ok_or_else(|| unfit("an account cannot be read"))?;
        if text(a, "kind") != Some("revenue") {
            *others.entry(account).or_default() += amount;
            continue;
        }
        let (category, rate, reason) = match text(p, "taxCategory") {
            Some(c) => (
                c,
                p.get("taxRate"),
                text(p, "exemptionReason")
                    .or(text(a, "exemptionReason").filter(|_| text(a, "vatCategory") == Some(c))),
            ),
            None => (
                text(a, "vatCategory").ok_or_else(|| unfit("an account has no VAT category"))?,
                a.get("vatRate"),
                text(a, "exemptionReason"),
            ),
        };
        let rate = match rate.filter(|r| category == "S" && !r.is_null()) {
            Some(r) => parse_value(r).map_err(|_| unfit("a VAT rate is not valid"))?,
            None => 0,
        };
        if let Some(why) = reason.filter(|_| !["S", "Z"].contains(&category)) {
            let list = reasons.entry(category.into()).or_default();
            if !list.iter().any(|r| r == why) {
                list.push(why.into());
            }
        }
        rates.insert(account, (category.into(), rate));
    }

    let mut order = vec![];
    for l in end_of(sys, view, id, "lines")? {
        let v = sys.get(&l)?;
        let (Some(p), Some(account)) = (part(&v, LINE), first_end(&v, "account")) else {
            return Err(unfit("a position cannot be read"));
        };
        let rate = rates
            .get(&account)
            .ok_or_else(|| unfit("a position was not booked"))?;
        order.push((int(p, "position").unwrap_or(0), p.clone(), rate.clone()));
    }
    order.sort_by_key(|(n, _, _)| *n);
    if order.len() > 1000 {
        return Err(unfit("an electronic invoice has at most 1000 positions"));
    }
    let mut positions = vec![];
    // per position: what the form says, its net amount; per rate the end prices
    let mut lines: Vec<(Value, i128)> = vec![];
    let mut ends: BTreeMap<Rate, Vec<(usize, i128)>> = BTreeMap::new();
    for (i, (_, p, (category, rate))) in order.iter().enumerate() {
        let number = |k: &str| {
            parse_value(p.get(k).unwrap_or(&Value::Null))
                .map_err(|_| unfit("a position is not valid"))
        };
        let (quantity, price) = (number("quantity")?, number("unitPrice")?);
        let amount =
            times(quantity, price).ok_or_else(|| unfit("the amount of a position is too large"))?;
        let gross = p.get("priceIncludesTax") == Some(&json!(true));
        let what = plain_text(text(p, "description").unwrap_or("-"), 900);
        let what = what.as_str();
        let unit = text(p, "unit").unwrap_or("");
        positions.push(json!({ "name": what, "quantity": format_decimal(quantity), "unitName": unit,
            "unitPrice": format_decimal(price), "total": format_decimal(amount), "includesTax": gross,
            "vatRate": format_decimal(*rate) }));
        let mut line = json!({ "id": (i + 1).to_string(), "name": what, "unit": "C62",
            "vatCategory": category, "vatRate": format_decimal(*rate) });
        if gross {
            line["name"] = json!(
                [plain(quantity).as_str(), unit, what]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            ends.entry((category.clone(), *rate))
                .or_default()
                .push((i, amount));
        } else {
            // the form knows no negative price
            let sign = if price < 0 { -1 } else { 1 };
            line["quantity"] = json!(format_decimal(quantity * sign));
            line["unitPrice"] = json!(format_decimal(price * sign));
        }
        lines.push((line, amount));
    }
    // end prices: the VAT is taken out of the sum of a rate; cents left over go to the largest one
    for ((_, rate), of_rate) in &ends {
        let large = || unfit("the amount is too large");
        let sum: i128 = of_rate.iter().map(|(_, a)| a).sum();
        let mut rest = sum - vat_within(sum, *rate).ok_or_else(large)?;
        for (i, a) in of_rate {
            lines[*i].1 = a - vat_within(*a, *rate).ok_or_else(large)?;
            rest -= lines[*i].1;
        }
        if let Some((largest, _)) = of_rate.iter().max_by_key(|(_, a)| *a) {
            lines[*largest].1 += rest;
        }
        for (i, _) in of_rate {
            let (line, net) = &mut lines[*i];
            line["quantity"] = json!(if *net < 0 { "-1" } else { "1" });
            line["unitPrice"] = json!(format_decimal(net.abs()));
        }
    }

    let mut bases: BTreeMap<Rate, i128> = BTreeMap::new();
    for ((_, _, rate), (_, net)) in order.iter().zip(&lines) {
        *bases.entry(rate.clone()).or_default() += net;
    }
    // the VAT worked out as on issue: net prices and end prices each on their own
    let large = || unfit("the amount is too large");
    let mut taxes: BTreeMap<Rate, i128> = BTreeMap::new();
    for (key, base) in &bases {
        let (mut within, mut net) = (0, *base);
        for (i, a) in ends.get(key).into_iter().flatten() {
            within += a;
            net -= lines[*i].1;
        }
        let tax =
            vat(net, key.1).ok_or_else(large)? + vat_within(within, key.1).ok_or_else(large)?;
        taxes.insert(key.clone(), tax);
    }
    // an entry another module prepared may differ by a cent per rate: what is booked counts. First
    // where a rate has an account of its own, then anywhere
    let mut booked_on: BTreeMap<String, Vec<Rate>> = BTreeMap::new();
    for key in taxes.keys().filter(|(c, _)| c == "S") {
        if let Some(a) = tax_account(sys, key.1)? {
            booked_on.entry(a).or_default().push(key.clone());
        }
    }
    let mut moved = vec![];
    for (account, keys) in &booked_on {
        if let ([key], Some(booked)) = (keys.as_slice(), others.get(account))
            && (booked - taxes[key]).abs() <= CENT
        {
            taxes.insert(key.clone(), *booked);
            moved.push(key.clone());
        }
    }
    let mut rest = others.values().sum::<i128>() - taxes.values().sum::<i128>();
    for (key, tax) in taxes.iter_mut().filter(|((c, _), _)| c == "S") {
        if rest != 0 && !moved.contains(key) {
            let cent = CENT * rest.signum();
            *tax += cent;
            rest -= cent;
        }
    }
    let net: i128 = bases.values().sum();
    let tax: i128 = taxes.values().sum();
    let taxes: Vec<Value> = taxes
        .iter()
        .map(|((category, rate), amount)| json!({ "category": category, "rate": format_decimal(*rate), "amount": format_decimal(*amount) }))
        .collect();
    let (total, _) = parse_money(&inv["total"]).map_err(|_| unfit("the total is not valid"))?;
    if net + tax != total {
        return Err(unfit("its positions do not add up to what was booked"));
    }
    let reasons: Map<String, Value> = reasons
        .into_iter()
        .map(|(c, r)| (c, json!(r.join("; "))))
        .collect();
    Ok(
        json!({ "positions": positions, "lines": lines.into_iter().map(|(l, _)| l).collect::<Vec<_>>(),
        "totals": { "taxes": taxes }, "reasons": reasons }),
    )
}

/// The data of an issued invoice. A cancellation says the amounts of the invoice it takes back, as
/// the form wants a credit note, and names it.
fn invoice_data(sys: &dyn Host, id: &str, view: &Value) -> Result<Value, String> {
    let inv = part(view, INVOICE).ok_or_else(|| unfit("the invoice cannot be read"))?;
    let customer =
        first_end(view, "customer").ok_or_else(|| unfit("the invoice has no customer"))?;
    let issuer_terms = match find(sys, ISSUER, None, 1)?.first() {
        Some(i) => part(&sys.get(i)?, ISSUER)
            .and_then(|p| text(p, "paymentTerms"))
            .map(String::from),
        None => None,
    };
    let mut out = parties(sys, &sys.get(&customer)?)?;
    let cancelled = first_end(view, "reverses");
    let sums = match &cancelled {
        Some(i) => amounts(sys, i, &sys.get(i)?)?,
        None => amounts(sys, id, view)?,
    };
    // invoices of earlier versions were issued without asking for this
    let used = |c: &str| {
        let taxes = sums["totals"]["taxes"].as_array();
        taxes.is_some_and(|t| t.iter().any(|t| t["category"] == c))
    };
    let no = |who: &str, k: &str| out[who][k].is_null();
    if no("seller", "id") && no("seller", "registration") && (used("O") || no("seller", "vatId")) {
        return Err(unfit(
            "the issuer has no identifier (sellerId, registration or VAT ID)",
        ));
    }
    if used("G") && no("seller", "vatId") || used("AE") && no("buyer", "vatId") {
        return Err(unfit("a VAT ID is missing"));
    }
    if ["E", "AE", "G", "O"]
        .iter()
        .any(|c| used(c) && sums["reasons"][*c].is_null())
    {
        return Err(unfit("the reason for the VAT exemption is missing"));
    }
    let currency = parse_money(&inv["total"]).map_or("EUR".into(), |(_, c)| c);
    let mut head = named(
        inv,
        &[
            ("number", "number"),
            ("date", "date"),
            ("orderReference", "orderReference"),
        ],
    );
    head.insert("currency".into(), json!(currency));
    if let Some(i) = &cancelled {
        let of = sys.get(i)?;
        let of = part(&of, INVOICE).ok_or_else(|| unfit("the cancelled invoice cannot be read"))?;
        let day = text(of, "date").unwrap_or("");
        let number = text(of, "number").unwrap_or("");
        head.insert("type".into(), json!("381"));
        head.insert(
            "paymentTerms".into(),
            json!(format!("Storno der Rechnung {number}")),
        );
        out["cancels"] =
            json!({ "number": number, "date": day, "reason": text(inv, "cancelReason") });
    } else {
        head.insert("type".into(), json!("380"));
        if let Some(d) = text(inv, "dueDate") {
            head.insert("dueDate".into(), json!(d));
        }
        if let Some(t) = issuer_terms {
            head.insert("paymentTerms".into(), json!(t));
        }
        if let Some(start) = text(inv, "serviceStart") {
            let end = text(inv, "serviceEnd").unwrap_or(start);
            head.insert("period".into(), json!({ "start": start, "end": end }));
        }
    }
    if sums["reasons"].as_object().is_some_and(|r| !r.is_empty()) {
        head.insert("exemptionReasons".into(), sums["reasons"].clone());
    }
    out["invoice"] = Value::Object(head);
    for k in ["positions", "lines", "totals"] {
        out[k] = sums[k].clone();
    }
    if let Some(t) = text(inv, "subject") {
        out["subject"] = json!(t);
    }
    if let Some(t) = text(inv, "buyerText") {
        // the country stands in the address only when it is another one
        let home = out["seller"]["country"].as_str().unwrap_or("");
        let domestic = t.strip_suffix(home).and_then(|t| t.strip_suffix('\n'));
        out["buyerText"] = json!(domestic.filter(|_| !home.is_empty()).unwrap_or(t));
    }
    for k in ["intro", "closing"] {
        // text with a format, or plain
        let t = inv.get(k).unwrap_or(&Value::Null);
        if let Some(t) = t["content"].as_str().or(t.as_str()).map(str::trim)
            && !t.is_empty()
        {
            out[k] = json!(t);
        }
    }
    Ok(out)
}

fn reminder_data(sys: &dyn Host, view: &Value) -> Result<Value, String> {
    let r = part(view, REMINDER).ok_or_else(|| unfit("the reminder cannot be read"))?;
    let item = first_end(view, "item").ok_or_else(|| unfit("the reminder has no open item"))?;
    let state = State::load_billed(sys, &item)?;
    let debtor = state
        .debtor
        .as_deref()
        .ok_or_else(|| unfit("the claim has no customer"))?;
    let customer = sys.get(debtor)?;
    let mut out = parties(sys, &customer)?;
    let mut invoice = Map::new();
    if let Some(n) = &state.number {
        invoice.insert("number".into(), json!(n));
    }
    if let Some(i) = &state.invoice {
        let v = sys.get(i)?;
        if let Some(p) = part(&v, INVOICE) {
            invoice.extend(named(p, &[("date", "date"), ("dueDate", "dueDate")]));
        }
    }
    let (open, currency) =
        parse_money(&r["openAmount"]).map_err(|_| unfit("an amount is not valid"))?;
    let (fee, _) = parse_money(&r["fee"]).map_err(|_| unfit("an amount is not valid"))?;
    // fees of earlier reminders are open items of their own
    let mut earlier = 0;
    for l in state
        .reminders
        .iter()
        .filter(|l| !l.withdrawn && l.fee > 0 && Some(l.number.as_str()) != text(r, "number"))
    {
        let Some(entry) = first_end(&sys.get(&l.id)?, "feeEntry") else {
            continue;
        };
        for line in end_of(sys, &sys.get(&entry)?, &entry, "lines")? {
            let Some(fee_item) = first_end(&sys.get(&line)?, "openItem") else {
                continue;
            };
            let v = sys.get(&fee_item)?;
            if let Some(Ok((open, c))) = part(&v, OPEN_ITEM).map(|p| parse_money(&p["openAmount"]))
                && c == currency
            {
                earlier += open;
            }
        }
    }
    let on = text(r, "createdOn").unwrap_or_default();
    let days = group_of(sys, Some(&customer))?.payment_days;
    out["invoice"] = Value::Object(invoice);
    out["reminder"] = json!({ "number": text(r, "number"), "stage": r["stage"], "date": on,
        "payUntil": dates::add(on, days), "currency": currency, "openAmount": format_decimal(open),
        "fee": format_decimal(fee), "hasFee": fee >= CENT,
        "earlierFees": format_decimal(earlier), "hasEarlierFees": earlier >= CENT,
        "total": format_decimal(open + fee + earlier) });
    Ok(out)
}

/// Ask `tpl` for the document of one letter.
fn request(
    sys: &dyn Host,
    room: &str,
    template: &str,
    id: &str,
    kind: &str,
    data: Value,
    date: &str,
) -> Result<(), String> {
    let link = match kind {
        "reminder" => "invoicing:Paper.paperReminder",
        _ => "invoicing:Paper.paperInvoice",
    };
    let mut mark = json!({ "letterKind": kind });
    // only letters made while a mailbox is set go out by mail, never the older ones
    if crate::dispatch::mailbox(sys)?.is_some() {
        mark["byMail"] = json!(true);
    }
    sys.call(
        "tpl:request",
        &json!({ "template": template, "object": id, "room": room, "data": data,
        "documentDate": date, "mark": { "type": PAPER, "values": mark, "links": { link: id } } }),
    )?;
    Ok(())
}

/// Asks for the document of one letter, or answers why it cannot be written now.
fn write(sys: &dyn Host, room: &str, id: &str) -> Result<Result<(), String>, String> {
    let view = sys.get(id)?;
    let t = if part(&view, REMINDER).is_some() {
        REMINDER
    } else {
        INVOICE
    };
    let p = part(&view, t).cloned().unwrap_or_default();
    let kind = match t {
        REMINDER => "reminder",
        _ if text(&p, "kind") == Some("cancellation") => "cancellation",
        _ => "invoice",
    };
    // of a reminder the template of its stage, else of the stage before
    let purposes: Vec<String> = match kind {
        "reminder" => (1..=int(&p, "stage").unwrap_or(1).clamp(1, 20))
            .rev()
            .map(|s| format!("invoicing:reminder.{s}"))
            .collect(),
        _ => vec![format!("invoicing:{kind}")],
    };
    let mut template = None;
    for purpose in &purposes {
        template = in_force(sys, purpose, t)?;
        if template.is_some() {
            break;
        }
    }
    let Some(template) = template else {
        return Ok(Err("no template in force".into()));
    };
    let data = match kind {
        "reminder" => reminder_data(sys, &view),
        _ => invoice_data(sys, id, &view),
    };
    let data = match data {
        Ok(data) => data,
        // an error of this module or of the kernel, as JSON
        Err(e) => {
            let why = serde_json::from_str::<Value>(&e).ok();
            let why = why.as_ref().and_then(|v| v["description"].as_str());
            return Ok(Err(plain_text(why.unwrap_or(&e), 400)));
        }
    };
    let date = match text(&p, if t == REMINDER { "createdOn" } else { "date" }) {
        Some(d) => d.to_string(),
        None => sys.today()?,
    };
    request(sys, room, &template, id, kind, data, &date)?;
    Ok(Ok(()))
}

/// Schedule `letters`: brings missing templates, then asks for the documents still missing. A letter
/// that cannot be written now is put off till the next day, with the reason at `LetterHeld`, so that it
/// holds up no other. Answers how many were `requested` and how many `held`.
pub fn letters(host: &dyn Host, _params: &Value) -> Result<Value, String> {
    let started = Instant::now();
    let sys = host.system()?;
    let sys = sys.as_ref();
    module_only(host, sys)?;
    // on its own: an order has ten seconds
    let brought = bring_templates(sys)?;
    if brought > 0 {
        return Ok(json!({ "templates": brought }));
    }
    let room = module_room(sys)?;
    let today = sys.today()?;
    // in turn, so that none of the three waits for the others
    let mut kinds: [Vec<(String, Option<String>)>; 3] = Default::default();
    for (i, (t, which)) in [(INVOICE, NO_INVOICE_PAPER), (REMINDER, NO_REMINDER_PAPER)]
        .into_iter()
        .enumerate()
    {
        let found = find(sys, t, Some(which), PORTION)?;
        kinds[i] = found.into_iter().map(|id| (id, None)).collect();
    }
    for hold in find(sys, HELD, Some(HELD_DUE), PORTION)? {
        let v = sys.get(&hold)?;
        if let Some(id) = first_end(&v, "heldInvoice").or(first_end(&v, "heldReminder")) {
            kinds[2].push((id, Some(hold)));
        }
    }
    let mut work = vec![];
    for i in 0..PORTION {
        work.extend(kinds.iter().filter_map(|k| k.get(i).cloned()));
    }
    let (mut requested, mut held) = (0, 0);
    for (i, (id, hold)) in work.iter().enumerate() {
        if i > 0 && (requested + held >= PORTION || started.elapsed() >= BUDGET) {
            break;
        }
        let view = sys.get(id)?;
        // taken back or sent meanwhile
        let over = part(&view, REMINDER)
            .is_some_and(|p| text(p, "withdrawnBecause").or(text(p, "sentOn")).is_some());
        let mut ops = vec![];
        let out = if over { Ok(()) } else { write(sys, &room, id)? };
        match (out, hold) {
            (Ok(()), hold) => {
                requested += usize::from(!over);
                if let Some(h) = hold {
                    // not deleted: a task somebody made about it would refuse that, and with it every run
                    let end = match part(&view, REMINDER) {
                        Some(_) => "heldReminder",
                        None => "heldInvoice",
                    };
                    ops.push(json!({ "op": "unlink", "id": h, "end": end }));
                    ops.push(
                        json!({ "op": "update", "id": h, "types": { HELD: { "heldOn": null } } }),
                    );
                }
            }
            (Err(why), Some(h)) => {
                held += 1;
                ops.push(json!({ "op": "update", "id": h, "types": { HELD: { "heldReason": why, "heldOn": today } } }));
            }
            (Err(why), None) => {
                held += 1;
                let name = local("held", id);
                let end = match part(&view, REMINDER) {
                    Some(_) => "invoicing:LetterHeld.heldReminder",
                    None => "invoicing:LetterHeld.heldInvoice",
                };
                ops.push(json!({ "op": "create", "ref": name, "room": room, "types": { HELD: { "heldReason": why, "heldOn": today } } }));
                ops.push(json!({ "op": "link", "reference": end, "from": name, "to": id }));
            }
        }
        if !ops.is_empty() {
            sys.order(&Value::Array(ops))?;
        }
    }
    Ok(json!({ "requested": requested, "held": held }))
}
