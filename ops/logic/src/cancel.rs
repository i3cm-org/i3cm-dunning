//! Cancelling an issued invoice: a cancellation with a number of its own, the reversing entry in
//! `accounting` and the end of dunning, all in one order. Fees are reversed by a schedule.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

use crate::articles;
use crate::dunning::{BUDGET, PORTION};
use crate::money::{format_decimal, money, parse_money, parse_value, times};
use crate::state::{State, books, write, years_of};
use crate::{
    ENTRY, Host, INVOICE, LINE, REMINDER, end_of, error, find, first_end, int, local, module_only,
    module_room, needs, next_number, not_allowed, part, text,
};

/// Fees looked at in one run at most; those that have to wait must not hide the others.
const FEES: usize = 100;
/// An invoice of more positions is taken back by sums.
const COPIED: usize = 60;

/// The values of a position and its revenue account.
type Position = (Map<String, Value>, String);

fn refused(id: &str, why: &str, hint: &str) -> String {
    error(
        "invoicing.not_cancellable",
        409,
        &format!("the invoice cannot be cancelled: {why}"),
        hint,
        json!({ "id": id }),
    )
}

/// The positions of the cancellation: those of the invoice at negative quantities. Of a long invoice
/// one per revenue account and kind of price: the kernel's ten seconds do not suffice to write all of
/// them again. They are rounded one by one before, so both ways add up to the same amounts.
fn taken_back(
    id: &str,
    number: &str,
    lines: &[(i64, Map<String, Value>, String)],
) -> Result<Vec<Position>, String> {
    let unreadable = || refused(id, "a position cannot be read", "Report this.");
    let value = |p: &Map<String, Value>, k: &str| {
        parse_value(p.get(k).unwrap_or(&Value::Null)).map_err(|_| unreadable())
    };
    let mut out = vec![];
    if lines.len() <= COPIED {
        for (_, p, account) in lines {
            let mut values = p.clone();
            values.retain(|_, v| !v.is_null());
            values.insert(
                "quantity".into(),
                json!(format_decimal(-value(p, "quantity")?)),
            );
            out.push((values, account.clone()));
        }
        return Ok(out);
    }
    let mut sums: Vec<(&str, bool, i128)> = vec![];
    for (_, p, account) in lines {
        let amount = times(value(p, "quantity")?, value(p, "unitPrice")?).ok_or_else(unreadable)?;
        let gross = p.get("priceIncludesTax") == Some(&json!(true));
        match sums
            .iter_mut()
            .find(|(a, g, _)| *a == account.as_str() && *g == gross)
        {
            Some((_, _, sum)) => *sum += amount,
            None => sums.push((account, gross, amount)),
        }
    }
    for (i, (account, gross, sum)) in sums.into_iter().enumerate() {
        let values = json!({ "position": i + 1, "description": number, "quantity": "-1",
            "unitPrice": format_decimal(sum), "priceIncludesTax": gross });
        out.push((
            values.as_object().cloned().unwrap_or_default(),
            account.to_string(),
        ));
    }
    Ok(out)
}

/// Operation `cancel` (`{id, reason, fees?}`): take an issued invoice back in full. What was paid on it
/// stays with the customer as credit in `accounting`. Fees of its reminders are taken back as well
/// unless `fees` is false; those of reminders that never went out always are.
pub fn cancel(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let reason = needs(params, "reason")?.trim();
    if reason.is_empty() {
        return Err(needs(&json!({}), "reason").unwrap_err());
    }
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
    if !host.may(id, "freeze")? {
        return Err(not_allowed("cancel invoices"));
    }
    if text(inv, "status") != Some("issued") {
        return Err(refused(id, "it is a draft", "Delete the draft."));
    }
    if text(inv, "kind") != Some("invoice") {
        return Err(refused(
            id,
            "it is a cancellation itself",
            "Write a new invoice.",
        ));
    }
    let sys = host.system()?;
    let sys = sys.as_ref();
    // read as the module: a cancellation the caller may not see counts as well
    let whole = sys.get(id)?;
    if first_end(&whole, "reversedBy").is_some() {
        return Err(refused(id, "it is cancelled already", "Nothing to do."));
    }
    let (Some(entry), Some(customer), Some(number)) = (
        first_end(&whole, "entry"),
        first_end(&whole, "customer"),
        text(inv, "number"),
    ) else {
        return Err(refused(
            id,
            "its booking cannot be read",
            "Report this to the operator.",
        ));
    };
    // a claim taken over under this invoice is not settled by reversing its booking
    let items = end_of(sys, &whole, id, "billings")?;
    let mut foreign = false;
    for i in &items {
        foreign |= crate::billing::invoice_of(sys, &sys.get(i)?).as_deref() != Some(id);
    }
    if foreign {
        return Err(refused(
            id,
            "a claim under it comes from another booking, for instance a returned payment of a closed year",
            "Reverse that booking in accounting.",
        ));
    }

    let today = sys.today()?;
    let room = module_room(sys)?;
    let own = next_number(sys, &room, &books(sys)?.invoice_prefix, &today)?;
    let booked = sys.call(
        "accounting:reverse",
        &json!({ "id": entry, "postingDate": today, "documentNumber": own, "reason": format!("{number}: {reason}"),
            "issuedBy": host.me() }),
    )?;
    let reversal = booked["reversal"].as_str().unwrap_or_default().to_string();

    let mut values = Map::new();
    for k in [
        "serviceStart",
        "serviceEnd",
        "orderReference",
        "subject",
        "currency",
        "buyerText",
    ] {
        if let Some(v) = inv.get(k).filter(|v| !v.is_null()) {
            values.insert(k.into(), v.clone());
        }
    }
    for k in ["net", "tax", "total"] {
        let (v, currency) = parse_money(&inv[k])
            .map_err(|_| refused(id, "its amounts cannot be read", "Report this."))?;
        values.insert(k.into(), money(-v, &currency));
    }
    for (k, v) in [
        ("kind", "cancellation"),
        ("status", "issued"),
        ("number", &own),
        ("date", &today),
        ("cancelReason", reason),
    ] {
        values.insert(k.into(), json!(v));
    }
    let name = local("cancel", id);
    let mut ops = vec![
        json!({ "op": "create", "ref": name, "room": room, "types": { INVOICE: values } }),
        json!({ "op": "link", "reference": "invoicing:Invoice.customer", "from": name, "to": customer }),
        json!({ "op": "link", "reference": "invoicing:Invoice.reverses", "from": name, "to": id }),
        json!({ "op": "link", "reference": "invoicing:Invoice.entry", "from": name, "to": reversal }),
        json!({ "op": "link", "reference": "invoicing:Invoice.issuedBy", "from": name, "to": host.me() }),
    ];
    let mut lines = vec![];
    for l in end_of(sys, &whole, id, "lines")? {
        let v = sys.get(&l)?;
        let (Some(p), Some(a)) = (part(&v, LINE), first_end(&v, "account")) else {
            return Err(refused(id, "a position cannot be read", "Report this."));
        };
        lines.push((int(p, "position").unwrap_or(0), p.clone(), a));
    }
    lines.sort_by_key(|(n, _, _)| *n);
    for (i, (values, account)) in taken_back(id, number, &lines)?.into_iter().enumerate() {
        let line = format!("{name}_{i}");
        ops.push(json!({ "op": "create", "ref": line, "room": room, "types": { LINE: values } }));
        ops.push(json!({ "op": "link", "reference": "invoicing:Line.invoice", "from": line, "to": name }));
        ops.push(json!({ "op": "link", "reference": "invoicing:Line.account", "from": line, "to": account }));
    }
    ops.push(json!({ "op": "freeze", "id": name }));

    let mut sent = false;
    for i in &items {
        let mut state = State::load(sys, i)?;
        sent |= state.sent.is_some();
        // the hooks of `accounting` may still have to run
        (state.cleared, state.reversed) = (true, true);
        ops.extend(state.close(&today));
        if params["fees"] != json!(false) {
            for r in state
                .reminders
                .iter()
                .filter(|r| r.fee > 0 && r.sent.is_some() && !r.withdrawn)
            {
                ops.push(json!({ "op": "update", "id": r.id, "types": { REMINDER: { "feeToReverse": true } } }));
            }
        }
        ops.extend(state.reconcile(&today));
    }
    let done = sys.order(&Value::Array(ops))?;
    let mut out = json!({ "id": id, "cancellation": done[&name], "number": own, "date": today, "send": sent });
    if !articles::sold(&lines).is_empty() && articles::stock_active(sys)? {
        // as the caller; what was handed out already stays out until somebody books it back
        out["handOver"] = host.call("stock:cancelHandOver", &json!({ "concerns": id }))?;
    }
    Ok(out)
}

/// Was a claim of this entry settled with a discount that still counts? Then `accounting` reverses the
/// entry only after the payment.
fn discounted(sys: &dyn Host, view: &Value, entry: &str) -> Result<bool, String> {
    for line in end_of(sys, view, entry, "lines")? {
        let Some(item) = first_end(&sys.get(&line)?, "openItem") else {
            continue;
        };
        // what is settled by each line, and whether a discount is among it
        let mut by: BTreeMap<String, (i128, bool)> = BTreeMap::new();
        for c in end_of(sys, &sys.get(&item)?, &item, "clearings")? {
            let c = sys.get(&c)?;
            let Some(values) = part(&c, "accounting:Clearing") else {
                return Ok(true);
            };
            // lines that cannot be read count as one
            let settled = by
                .entry(first_end(&c, "by").unwrap_or_default())
                .or_default();
            settled.0 += parse_money(&values["amount"])?.0;
            settled.1 |= text(values, "kind") == Some("discount");
        }
        if by.values().any(|(sum, discount)| *discount && *sum > 0) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Schedule `reverseFees`: book back the fees of reminders that are no longer claimed.
pub fn reverse_fees(host: &dyn Host, _params: &Value) -> Result<Value, String> {
    let started = Instant::now();
    let sys = host.system()?;
    let sys = sys.as_ref();
    module_only(host, sys)?;
    let due = find(sys, REMINDER, Some("feeToReverse = true"), FEES)?;
    if due.is_empty() {
        return Ok(json!({ "reversed": 0 }));
    }
    let today = sys.today()?;
    // `accounting` wants exactly one
    if years_of(sys, &today)?.len() != 1 {
        return Ok(json!({ "skipped": "fiscalYear" }));
    }
    let (mut reversed, mut waiting) = (0, 0);
    for id in &due {
        if reversed == PORTION || started.elapsed() >= BUDGET {
            break;
        }
        // what cannot be read must not stop the others
        let Ok(view) = sys.get(id) else {
            waiting += 1;
            continue;
        };
        if let Some(entry) = first_end(&view, "feeEntry") {
            let Ok(ev) = sys.get(&entry) else {
                waiting += 1;
                continue;
            };
            match first_end(&ev, "reversedBy") {
                // `accounting` would refuse it, and with it the fees of all others
                None if discounted(sys, &ev, &entry).unwrap_or(true) => {
                    waiting += 1;
                    continue;
                }
                None => {
                    let r = part(&view, REMINDER);
                    let number = r.and_then(|r| text(r, "number")).unwrap_or_default();
                    sys.call(
                        "accounting:reverse",
                        &json!({ "id": entry, "postingDate": today, "documentNumber": number, "reason": number }),
                    )?;
                    reversed += 1;
                }
                // somebody reversed it in `accounting`, or has only drafted that
                Some(by) => {
                    let done = sys.get(&by).is_ok_and(|b| {
                        part(&b, ENTRY).is_some_and(|e| text(e, "status") == Some("finalized"))
                    });
                    if !done {
                        waiting += 1;
                        continue;
                    }
                }
            }
        }
        write(
            sys,
            vec![
                json!({ "op": "update", "id": id, "types": { REMINDER: { "feeToReverse": null } } }),
            ],
        )?;
    }
    Ok(json!({ "reversed": reversed, "waiting": waiting }))
}
