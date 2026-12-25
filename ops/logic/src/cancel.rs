//! Cancelling an issued invoice: a cancellation with a number of its own, the reversing entry in
//! `accounting` and the end of dunning, all in one order. Fees are reversed by a schedule.

use serde_json::{Value, json};
use std::time::Instant;

use crate::articles;
use crate::dunning::BUDGET;
use crate::money::{format_decimal, money, parse_money, parse_value};
use crate::state::{State, books, write, year_of};
use crate::{
    ENTRY, Host, INVOICE, LINE, REMINDER, end_of, error, find, first_end, int, local, module_only,
    module_room, needs, next_number, not_allowed, part, text,
};

/// Fees looked at in one run at most; those that have to wait must not hide the others.
const FEES: usize = 100;

fn refused(id: &str, why: &str, hint: &str) -> String {
    error(
        "invoicing.not_cancellable",
        409,
        &format!("the invoice cannot be cancelled: {why}"),
        hint,
        json!({ "id": id }),
    )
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
    let item = first_end(&whole, "billings");
    if let Some(i) = &item
        && crate::billing::invoice_of(sys, &sys.get(i)?).as_deref() != Some(id)
    {
        return Err(refused(
            id,
            "its claim comes from another booking, for instance a returned payment of a closed year",
            "Reverse that booking in accounting.",
        ));
    }

    let today = sys.today()?;
    let room = module_room(sys)?;
    let own = next_number(sys, &room, &books(sys)?.invoice_prefix, &today)?;
    let booked = sys.call(
        "accounting:reverse",
        &json!({ "id": entry, "postingDate": today, "documentNumber": own, "reason": format!("{number}: {reason}") }),
    )?;
    let reversal = booked["reversal"].as_str().unwrap_or_default().to_string();

    let mut values = serde_json::Map::new();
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
        let Some(p) = part(&v, LINE) else { continue };
        let mut values = p.clone();
        let quantity = parse_value(&p["quantity"])
            .map_err(|_| refused(id, "a quantity cannot be read", "Report this."))?;
        values.insert("quantity".into(), json!(format_decimal(-quantity)));
        values.retain(|_, v| !v.is_null());
        let line = local("cancel", &l);
        ops.push(json!({ "op": "create", "ref": line, "room": room, "types": { LINE: values } }));
        ops.push(json!({ "op": "link", "reference": "invoicing:Line.invoice", "from": line, "to": name }));
        if let Some(a) = first_end(&v, "account") {
            ops.push(json!({ "op": "link", "reference": "invoicing:Line.account", "from": line, "to": a }));
            lines.push((int(p, "position").unwrap_or(0), p.clone(), a));
        }
    }
    ops.push(json!({ "op": "freeze", "id": name }));

    let mut sent = false;
    if let Some(i) = &item {
        let mut state = State::load(sys, i)?;
        sent = state.sent.is_some();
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
    if year_of(sys, &today)?.is_none() {
        return Ok(json!({ "skipped": "fiscalYear" }));
    }
    let (mut reversed, mut waiting) = (0, 0);
    for id in &due {
        if started.elapsed() >= BUDGET {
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
                None => {
                    let r = part(&view, REMINDER);
                    let number = r.and_then(|r| text(r, "number")).unwrap_or_default();
                    sys.call(
                        "accounting:reverse",
                        &json!({ "id": entry, "postingDate": today, "documentNumber": number, "reason": format!("{number}: fee taken back") }),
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
