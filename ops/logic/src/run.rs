//! Issuing invoices for journal entries that another module prepared and marked as waiting for one,
//! such as the fees of a club. The entry is numbered and finalized with the caller's rights, so nobody
//! books here what they could not book in `accounting`.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

use crate::dunning::{BUDGET, PORTION};
use crate::issue::{Sums, buyer, sums, tax_account};
use crate::money::{CENT, format_decimal, money, parse_money, parse_value};
use crate::state::books;
use crate::{
    ACCOUNT, ENTRY, ENTRY_LINE, Host, INVOICE, LINE, OPEN_TASK, dates, day, end_of, error,
    first_end, has, local, module_room, next_number, not_allowed, part, text,
};

/// Most entries named in one call.
const MOST: usize = 200;

/// What the invoice of a waiting entry says, read from the entry.
struct Waiting {
    version: Value,
    customer: String,
    buyer_text: String,
    subject: String,
    service: (String, String),
    due: String,
    currency: String,
    /// Net amount and revenue account per position.
    lines: Vec<(i128, String)>,
    sums: Sums,
    total: i128,
    /// Revenue lines that do not say their VAT: ID, version and account.
    untaxed: Vec<(String, Value, String)>,
}

/// Operation `issueWaiting` (`{ids, date?}`): issue the invoices of waiting journal entries, as many as
/// one order allows. Answers what was `issued`, what was `skipped` and why, and what is `left`.
pub fn issue_waiting(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let started = Instant::now();
    let mut ids: Vec<&str> = vec![];
    for id in params["ids"].as_array().into_iter().flatten() {
        if let Some(id) = id.as_str().filter(|id| !ids.contains(id)) {
            ids.push(id);
        }
    }
    if ids.is_empty() || ids.len() > MOST {
        return Err(error(
            "invoicing.missing_parameter",
            400,
            "the operation needs `ids`, 1 to 200 of them",
            "Pass the IDs of journal entries that wait for their invoice.",
            json!({ "parameter": "ids" }),
        ));
    }
    let sys = host.system()?;
    let sys = sys.as_ref();
    let room = module_room(sys)?;
    if !host.may(&room, &format!("create@{INVOICE}"))? {
        return Err(not_allowed("issue invoices"));
    }
    let date = day(params, "date", &sys.today()?)?;
    let prefix = books(sys)?.invoice_prefix;
    let (mut issued, mut skipped, mut left) = (vec![], vec![], vec![]);
    for (i, id) in ids.into_iter().enumerate() {
        if i > 0 && (issued.len() == PORTION || started.elapsed() >= BUDGET) {
            left.push(id);
            continue;
        }
        match read(host, sys, id, &date)? {
            Err(why) => skipped.push(json!({ "id": id, "why": why })),
            Ok(w) => {
                let number = next_number(sys, &room, &prefix, &date)?;
                let invoice = write(host, sys, &room, id, &w, &number, &date)?;
                issued.push(json!({ "id": id, "invoice": invoice, "number": number }));
            }
        }
    }
    Ok(json!({ "issued": issued, "skipped": skipped, "left": left }))
}

/// The invoice an entry waits for, or what is in the way.
fn read(
    host: &dyn Host,
    sys: &dyn Host,
    id: &str,
    date: &str,
) -> Result<Result<Waiting, Vec<&'static str>>, String> {
    let no = |why: &'static str| Ok(Err(vec![why]));
    let Ok(view) = host.get(id) else {
        return no("unreadable");
    };
    let Some(entry) = part(&view, ENTRY) else {
        return no("unreadable");
    };
    if text(entry, "status") != Some("draft") || text(entry, "invoiceState") != Some("pending") {
        return no("notWaiting");
    }
    // not the whole object: a task or another module's part at it is none of the caller's rights here
    if !host.may(id, &format!("write@{ENTRY}"))? {
        return no("notAllowed");
    }
    // the caller may not see the task; finalizing would fail and take the whole call with it
    let Ok(seen) = sys.get(id) else {
        return no("unreadable");
    };
    if has(&seen, OPEN_TASK) {
        return no("openTask");
    }
    let customer = first_end(&view, "debtor");
    let buyer = buyer(sys, customer.as_deref())?;
    let mut missing = buyer.missing.clone();
    let subject = text(entry, "text");
    if subject.is_none() {
        missing.push("text");
    }
    let service = text(entry, "serviceStart").or(text(entry, "serviceEnd"));
    if service.is_none() {
        missing.push("serviceStart");
    }
    if let (Some(first), Some(last)) = (text(entry, "serviceStart"), text(entry, "serviceEnd"))
        && last < first
    {
        missing.push("servicePeriod");
    }
    let (mut claims, mut total, mut currency) = (0, 0, None);
    let mut lines = vec![];
    let mut positions: Vec<(i64, Map<String, Value>, String)> = vec![];
    let mut untaxed = vec![];
    let mut vats: BTreeMap<String, (Option<String>, i128)> = BTreeMap::new();
    // credit lines that are no revenue, per account: they have to be the VAT
    let mut others: BTreeMap<String, i128> = BTreeMap::new();
    for l in end_of(host, &view, id, "lines")? {
        let v = host.get(&l)?;
        let Ok(seen) = sys.get(&l) else {
            return no("unreadable");
        };
        if has(&seen, OPEN_TASK) {
            return no("openTask");
        }
        let (Some(p), Some(account)) = (part(&v, ENTRY_LINE), first_end(&v, "account")) else {
            return no("booking");
        };
        let Ok((amount, c)) = parse_money(&p["amount"]) else {
            return no("booking");
        };
        if currency.get_or_insert_with(|| c.clone()) != &c {
            return no("booking");
        }
        let av = sys.get(&account)?;
        let ledger = part(&av, ACCOUNT);
        if text(p, "side") == Some("debit") {
            claims += 1;
            total += amount;
            if ledger.is_none_or(|a| a.get("openItems") != Some(&json!(true))) {
                return no("booking");
            }
        } else if ledger.and_then(|a| text(a, "kind")) == Some("revenue") {
            let mut position = Map::new();
            position.insert("quantity".into(), json!("1"));
            position.insert("unitPrice".into(), json!(format_decimal(amount)));
            // what `accounting` would refuse, now or when the invoice is sent
            let own = text(p, "taxCategory");
            let rate = p.get("taxRate").filter(|v| !v.is_null());
            if own.is_none() && rate.is_some()
                || rate.is_some_and(|r| parse_value(r).is_ok_and(|r| r > 10_000 * CENT))
            {
                return no("booking");
            }
            let a = ledger.filter(|a| own.is_some() && text(a, "vatCategory") == own);
            if own.is_some_and(|c| c != "S" && c != "Z")
                && text(p, "exemptionReason").is_none()
                && a.and_then(|a| text(a, "exemptionReason")).is_none()
            {
                return no("exemptionReason");
            }
            if own.is_none() {
                untaxed.push((l.clone(), v["_version"].clone(), account.clone()));
            }
            for k in ["taxCategory", "taxRate", "exemptionReason"] {
                if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
                    position.insert(k.into(), v.clone());
                }
            }
            // the invoice knows the VAT of a position by its account
            let (category, rate) = match own {
                Some(c) => (Some(c), rate),
                None => (
                    ledger.and_then(|a| text(a, "vatCategory")),
                    ledger.and_then(|a| a.get("vatRate")),
                ),
            };
            let rate = rate.and_then(|r| parse_value(r).ok()).unwrap_or(0);
            let vat = (category.map(String::from), rate);
            if *vats.entry(account.clone()).or_insert_with(|| vat.clone()) != vat {
                return no("booking");
            }
            lines.push((amount, account.clone()));
            positions.push((lines.len() as i64, position, account));
        } else {
            *others.entry(account).or_default() += amount;
        }
    }
    // the invoice says the VAT that is booked; worked out from the net it may differ by a cent per rate
    let mut found = match sums(sys, &positions) {
        Ok(s) if claims == 1 && !lines.is_empty() => s,
        _ => return no("booking"),
    };
    missing.extend(buyer.lacks(&found));
    // rates may share an account: what is expected there, and by how much it may differ
    let mut expected: BTreeMap<String, (i128, i128)> = BTreeMap::new();
    for (rate, tax) in &found.taxes {
        let Some(account) = tax_account(sys, *rate)? else {
            return no("booking");
        };
        let e = expected.entry(account).or_default();
        *e = (e.0 + tax, e.1 + CENT);
    }
    let booked: i128 = others.values().sum();
    let fits = others.keys().all(|a| expected.contains_key(a))
        && expected.iter().all(|(a, (tax, spare))| {
            (others.get(a).copied().unwrap_or_default() - tax).abs() <= *spare
        });
    if !fits || found.net + booked != total {
        return no("booking");
    }
    found.tax = booked;
    let (Some(customer), Some(subject), Some(first), true) =
        (customer, subject, service, missing.is_empty())
    else {
        missing.sort_unstable();
        return Ok(Err(missing));
    };
    let last = text(entry, "serviceEnd").unwrap_or(first);
    let due = dates::add(date, buyer.group.payment_days);
    Ok(Ok(Waiting {
        version: view["_version"].clone(),
        customer,
        buyer_text: buyer.address,
        subject: subject.to_string(),
        service: (first.to_string(), last.to_string()),
        // a later day the other module gave stays
        due: text(entry, "dueDate")
            .filter(|d| *d > due.as_str())
            .map_or(due.clone(), String::from),
        currency: currency.unwrap_or_default(),
        lines,
        sums: found,
        total,
        untaxed,
    }))
}

/// The invoice as the module's account, then number and finalizing of the entry as the caller; answers
/// the ID of the invoice. `accounting` then makes the open item, whose hook finds the invoice.
fn write(
    host: &dyn Host,
    sys: &dyn Host,
    room: &str,
    entry: &str,
    w: &Waiting,
    number: &str,
    date: &str,
) -> Result<Value, String> {
    let name = local("waiting", entry);
    let mut ops = vec![
        json!({ "op": "create", "ref": name, "room": room, "types": { INVOICE: {
            "kind": "invoice", "status": "issued", "number": number, "date": date, "dueDate": w.due,
            "serviceStart": w.service.0, "serviceEnd": w.service.1, "subject": w.subject,
            "currency": w.currency, "buyerText": w.buyer_text, "net": money(w.sums.net, &w.currency),
            "tax": money(w.sums.tax, &w.currency), "total": money(w.total, &w.currency) } } }),
        json!({ "op": "link", "reference": "invoicing:Invoice.customer", "from": name, "to": w.customer }),
        json!({ "op": "link", "reference": "invoicing:Invoice.entry", "from": name, "to": entry }),
        json!({ "op": "link", "reference": "invoicing:Invoice.issuedBy", "from": name, "to": host.me() }),
    ];
    for (i, (amount, account)) in w.lines.iter().enumerate() {
        let line = format!("{name}_{i}");
        ops.push(
            json!({ "op": "create", "ref": line, "room": room, "types": { LINE: {
            "position": i + 1, "description": w.subject, "quantity": "1",
            "unitPrice": format_decimal(*amount) } } }),
        );
        ops.push(json!({ "op": "link", "reference": "invoicing:Line.invoice", "from": line, "to": name }));
        ops.push(json!({ "op": "link", "reference": "invoicing:Line.account", "from": line, "to": account }));
    }
    ops.push(json!({ "op": "freeze", "id": name }));
    let done = sys.order(&Value::Array(ops))?;
    // the right to issue can be asked only at an invoice; refused here, nothing of the order stays
    if !host.may(done[&name].as_str().unwrap_or_default(), "freeze")? {
        return Err(not_allowed("issue invoices"));
    }
    // a finalized line cannot be changed, its account can: say the VAT at the line
    let (mut ops, mut versions) = (vec![], Map::new());
    for (line, version, account) in &w.untaxed {
        ops.push(
            json!({ "op": "update", "id": line, "types": { ENTRY_LINE: w.sums.vat[account] } }),
        );
        versions.insert(line.clone(), version.clone());
    }
    ops.push(json!({ "op": "update", "id": entry, "types": { ENTRY: {
        "documentNumber": number, "documentDate": date, "dueDate": w.due, "invoiceState": "issued",
        "status": "finalized" } } }));
    versions.insert(entry.into(), w.version.clone());
    host.order(&json!({ "ops": ops, "expectVersions": versions }))?;
    Ok(done[&name].clone())
}
