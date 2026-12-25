//! The letters: each issued invoice, cancellation and reminder gets one document, which the module
//! `tpl` makes from a template. Asked for by a schedule, not when the invoice is issued, so that a
//! template that fails keeps nobody from issuing.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

use crate::dunning::{BUDGET, PORTION};
use crate::issue::tax_account;
use crate::money::{CENT, format_decimal, parse_money, parse_value, times, vat_within};
use crate::state::{State, debtor_name, group_of};
use crate::{
    ACCOUNT, DEBTOR, ENTRY_LINE, Host, INVOICE, ISSUER, LINE, REMINDER, dates, end_of, error, find,
    first_end, has, int, local, module_only, module_room, part, text,
};

pub const TEMPLATE: &str = "tpl:Template";
pub const EDITION: &str = "tpl:Edition";
pub const PAPER: &str = "invoicing:Paper";
const NO_INVOICE_PAPER: &str = "status = 'issued' and papers.empty()";
const NO_REMINDER_PAPER: &str = "sentOn.empty() and withdrawnBecause.empty() and papers.empty()";
/// Looked at in one run at most; those that cannot be written must not hide the others.
const LOOKED_AT: usize = 100;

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

/// Bring the templates that are missing. One that is there stays, retired or changed by an author.
pub fn bring_templates(sys: &dyn Host) -> Result<usize, String> {
    let mut brought = 0;
    for (purpose, name, kind, for_type, title, file) in BROUGHT {
        if !find(
            sys,
            TEMPLATE,
            Some(&format!("purpose = '{purpose}'")),
            1,
        )?
        .is_empty()
        {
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
        let done = sys.order(&json!([
            { "op": "create", "ref": series, "room": room, "types": { TEMPLATE: { "name": name, "kind": kind, "purpose": purpose, "forType": for_type } } },
            { "op": "create", "ref": edition, "room": room, "types": { EDITION: technique } },
            { "op": "link", "reference": "tpl:Edition.template", "from": edition, "to": series },
            { "op": "content", "id": edition, "mediaType": "text/plain", "filename": "template.typ", "ticket": ticket },
        ]))?;
        sys.call("tpl:publish", &json!({ "template": done[&series] }))?;
        brought += 1;
    }
    Ok(brought)
}

/// The template in force for a purpose; none if the tenant retired it.
fn in_force(sys: &dyn Host, purpose: &str) -> Result<Option<String>, String> {
    for id in find(sys, TEMPLATE, Some(&format!("purpose = '{purpose}'")), 20)? {
        let v = sys.get(&id)?;
        if !has(&v, "tpl:Retired") && first_end(&v, "current").is_some() {
            return Ok(Some(id));
        }
    }
    Ok(None)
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
        .filter_map(|(from, to)| Some((to.to_string(), json!(text(p, from)?))))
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
            &[("iban", "iban"), ("bic", "bic"), ("accountName", "accountName")],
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
                text(p, "exemptionReason").or(text(a, "exemptionReason")
                    .filter(|_| text(a, "vatCategory") == Some(c))),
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
        let what = text(p, "description").unwrap_or("-");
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
    // the VAT as booked; rates that share an account cannot be told apart there
    let mut booked_on: BTreeMap<String, Vec<i128>> = BTreeMap::new();
    for (_, rate) in bases.keys().filter(|(c, _)| c == "S") {
        if let Some(a) = tax_account(sys, *rate)? {
            booked_on.entry(a).or_default().push(*rate);
        }
    }
    let mut taxes = vec![];
    let (mut net, mut tax) = (0, 0);
    for ((category, rate), base) in &bases {
        let own = booked_on
            .iter()
            .find(|(_, rs)| rs.as_slice() == [*rate])
            .and_then(|(a, _)| others.get(a));
        let amount = match (category.as_str(), own) {
            ("S", Some(a)) => *a,
            ("S", None) => crate::money::vat(*base, *rate).ok_or_else(|| unfit("too large"))?,
            _ => 0,
        };
        net += base;
        tax += amount;
        taxes.push(json!({ "category": category, "rate": format_decimal(*rate), "amount": format_decimal(amount) }));
    }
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
        out["cancels"] = json!({ "number": number, "date": day, "reason": text(inv, "cancelReason") });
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
    let on = text(r, "createdOn").unwrap_or_default();
    let days = group_of(sys, Some(&customer))?.payment_days;
    out["invoice"] = Value::Object(invoice);
    out["reminder"] = json!({ "number": text(r, "number"), "stage": r["stage"], "date": on,
        "payUntil": dates::add(on, days), "currency": currency, "openAmount": format_decimal(open),
        "fee": format_decimal(fee), "hasFee": fee >= CENT, "total": format_decimal(open + fee) });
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
    sys.call("tpl:request", &json!({ "template": template, "object": id, "room": room, "data": data,
        "documentDate": date, "mark": { "type": PAPER, "values": { "letterKind": kind }, "links": { link: id } } }))?;
    Ok(())
}

/// Schedule `letters`: ask for the documents still missing. Answers how many were `requested`, and
/// under `failed` which letters cannot be written and why.
pub fn letters(host: &dyn Host, _params: &Value) -> Result<Value, String> {
    let started = Instant::now();
    let sys = host.system()?;
    let sys = sys.as_ref();
    module_only(host, sys)?;
    let room = module_room(sys)?;
    let mut requested = 0;
    let mut failed = vec![];
    let mut templates: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut template = |purpose: String| -> Result<Option<String>, String> {
        if let Some(t) = templates.get(&purpose) {
            return Ok(t.clone());
        }
        let t = in_force(sys, &purpose)?;
        templates.insert(purpose, t.clone());
        Ok(t)
    };
    for (t, which) in [(INVOICE, NO_INVOICE_PAPER), (REMINDER, NO_REMINDER_PAPER)] {
        for id in find(sys, t, Some(which), LOOKED_AT)? {
            if requested >= PORTION || started.elapsed() >= BUDGET {
                return Ok(json!({ "requested": requested, "failed": failed }));
            }
            let view = sys.get(&id)?;
            let p = part(&view, t).cloned().unwrap_or_default();
            let kind = match t {
                REMINDER => "reminder",
                _ if text(&p, "kind") == Some("cancellation") => "cancellation",
                _ => "invoice",
            };
            // of a reminder the template of its stage, else of the stage before
            let mut found = None;
            if kind == "reminder" {
                for stage in (1..=int(&p, "stage").unwrap_or(1).clamp(1, 20)).rev() {
                    found = template(format!("invoicing:reminder.{stage}"))?;
                    if found.is_some() {
                        break;
                    }
                }
            } else {
                found = template(format!("invoicing:{kind}"))?;
            }
            let Some(found) = found else { continue };
            let data = match kind {
                "reminder" => reminder_data(sys, &view),
                _ => invoice_data(sys, &id, &view),
            };
            let date = text(&p, if t == REMINDER { "createdOn" } else { "date" })
                .map_or(sys.today()?, String::from);
            match data {
                Ok(data) => {
                    request(sys, &room, &found, &id, kind, data, &date)?;
                    requested += 1;
                }
                Err(e) => failed.push(json!({ "id": id, "error": e })),
            }
        }
    }
    Ok(json!({ "requested": requested, "failed": failed }))
}
