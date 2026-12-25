//! The billing at the open item: attached when the item is made, kept while letters go out.

use serde_json::{Value, json};

use crate::state::{State, write};
use crate::{
    BILLING, BLOCK, DISPATCHING, ENTRY_LINE, Host, INVOICE, OPEN_ITEM, OUTSIDE, REMINDER, SETTLE,
    clerk_only, dates, day, error, first_end, has, hook_only, needs, param, part, text,
};

/// The invoice an open item comes from, over its line and entry. `None` for any other item, also
/// for one that cannot be read: the order belongs to somebody else and must not fail here.
pub(crate) fn invoice_of(sys: &dyn Host, view: &Value) -> Option<String> {
    let line = sys.get(&first_end(view, "line")?).ok()?;
    part(&line, ENTRY_LINE)?;
    first_end(&sys.get(&first_end(&line, "entry")?).ok()?, "invoice")
}

/// Hand the item to the schedule `settle`, also when it could not be read earlier today.
fn settle_mark(view: &Value, item: &str, today: &str) -> Option<Value> {
    match part(view, SETTLE) {
        None => Some(
            json!({ "op": "attach", "id": item, "type": SETTLE, "values": { "settledOn": today } }),
        ),
        Some(s) if text(s, "checkedOn").is_some() => {
            Some(json!({ "op": "update", "id": item, "types": { SETTLE: { "checkedOn": null } } }))
        }
        Some(_) => None,
    }
}

/// Hook when an open item enters `@accounting:unpaid`: it was made, or a payment was taken back.
/// Runs in the order that books, so it only sets marks; the schedule `settle` works out what
/// follows for an item that is open again.
pub fn item_opened(host: &dyn Host, params: &Value) -> Result<Value, String> {
    hook_only(params)?;
    let Some(item) = param(params, "id") else {
        return Ok(json!({}));
    };
    let sys = host.system()?;
    let sys = sys.as_ref();
    let view = sys.get(item)?;
    let today = sys.today()?;
    let mut ops = vec![];
    if !has(&view, BILLING) {
        let Some(invoice) = invoice_of(sys, &view) else {
            return Ok(json!({}));
        };
        ops.push(json!({ "op": "attach", "id": item, "type": BILLING, "values": {} }));
        ops.push(json!({ "op": "link", "reference": "invoicing:Billing.billedInvoice", "from": item, "to": invoice }));
        ops.push(json!({ "op": "attach", "id": item, "type": DISPATCHING, "values": { "dispatchingSince": today } }));
    } else {
        ops.extend(settle_mark(&view, item, &today));
    }
    write(sys, ops)?;
    Ok(json!({}))
}

/// Hook when an open item leaves `@accounting:unpaid`: only take the next reminder away; the
/// schedule `settle` tidies up the rest.
pub fn item_settled(host: &dyn Host, params: &Value) -> Result<Value, String> {
    hook_only(params)?;
    let Some(item) = param(params, "id").filter(|_| params["deleted"] != true) else {
        return Ok(json!({}));
    };
    let sys = host.system()?;
    let sys = sys.as_ref();
    let view = sys.get(item)?;
    if !has(&view, BILLING) {
        return Ok(json!({}));
    }
    let mut ops = vec![];
    if has(&view, crate::NEXT) {
        ops.push(json!({ "op": "detach", "id": item, "type": crate::NEXT }));
    }
    ops.extend(settle_mark(&view, item, &sys.today()?));
    write(sys, ops)?;
    Ok(json!({}))
}

/// The open item an operation is about, given itself or one of its reminders, and which reminder.
fn letter(sys: &dyn Host, id: &str) -> Result<(State, Option<String>), String> {
    let view = sys.get(id)?;
    if part(&view, REMINDER).is_some() {
        let item = first_end(&view, "item").unwrap_or_default();
        return Ok((State::load_billed(sys, &item)?, Some(id.to_string())));
    }
    Ok((State::load_billed(sys, id)?, None))
}

fn wrong_state(id: &str, why: &str) -> String {
    error(
        "invoicing.wrong_state",
        409,
        why,
        "Look at the state of the letter first (operation dunningState).",
        json!({ "id": id }),
    )
}

/// The letter reached the post or the mail server: the invoice, or one of the reminders.
pub(crate) fn went_out(s: &mut State, reminder: Option<&str>, date: &str) -> Vec<Value> {
    match reminder {
        None => {
            s.sent = Some(date.into());
            vec![
                json!({ "op": "update", "id": s.item, "types": { BILLING: { "sentOn": date, "invoiceReturnedOn": null } } }),
            ]
        }
        Some(r) => {
            for l in s.reminders.iter_mut().filter(|l| l.id == r) {
                l.sent = Some(date.into());
            }
            vec![
                json!({ "op": "update", "id": r, "types": { REMINDER: { "sentOn": date, "returnedOn": null } } }),
            ]
        }
    }
}

/// The letter did not arrive; without the invoice no reminder may go out either.
pub(crate) fn came_back(s: &mut State, reminder: Option<&str>, date: &str) -> Vec<Value> {
    match reminder {
        None => {
            s.sent = None;
            let mut ops = vec![
                json!({ "op": "update", "id": s.item, "types": { BILLING: { "sentOn": null, "invoiceReturnedOn": date } } }),
            ];
            ops.extend(s.withdraw_pending("invoiceReturned"));
            ops
        }
        Some(r) => {
            for l in s.reminders.iter_mut().filter(|l| l.id == r) {
                l.sent = None;
            }
            vec![
                json!({ "op": "update", "id": r, "types": { REMINDER: { "sentOn": null, "returnedOn": date } } }),
            ]
        }
    }
}

/// Operation `markSent` (`{id, date?}`; an open item for its invoice, a reminder, or the note
/// `LetterMail` of a letter): a clerk says that the letter went out.
pub fn mark_sent(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    let date = day(params, "date", &today)?;
    let mut of = id.to_string();
    if has(&sys.get(id)?, crate::dispatch::MAIL) {
        match crate::dispatch::note_posted(sys, id)? {
            Some(about) => of = about,
            None => return Ok(json!({ "id": id, "sentOn": date })),
        }
    }
    let id = of.as_str();
    let (mut state, reminder) = letter(sys, id)?;
    let written = match (&reminder, &state.invoice) {
        (Some(r), _) => part(&sys.get(r)?, REMINDER)
            .and_then(|p| text(p, "createdOn"))
            .map(String::from),
        (None, Some(i)) => part(&sys.get(i)?, INVOICE)
            .and_then(|p| text(p, "date"))
            .map(String::from),
        _ => None,
    };
    if written.is_some_and(|w| date < w) {
        return Err(error(
            "invoicing.bad_date",
            422,
            "the letter cannot go out before it was written",
            "Give a day from the date of the letter on.",
            json!({ "parameter": "date", "value": date }),
        ));
    }
    let mut ops = vec![];
    match reminder {
        None => {
            if state.sent.is_some() {
                return Err(wrong_state(id, "the invoice went out already"));
            }
            if let Some(i) = &state.invoice {
                ops.extend(crate::dispatch::posted(sys, i)?);
            }
            ops.extend(went_out(&mut state, None, &date));
        }
        Some(r) => {
            let Some(l) = state.reminders.iter().find(|l| l.id == r) else {
                return Err(wrong_state(id, "the reminder cannot be read"));
            };
            if l.sent.is_some() || l.withdrawn {
                return Err(wrong_state(
                    id,
                    "the reminder went out already or was taken back",
                ));
            }
            ops.extend(crate::dispatch::posted(sys, &r)?);
            ops.extend(went_out(&mut state, Some(&r), &date));
        }
    }
    ops.extend(state.reconcile(&today));
    write(sys, ops)?;
    Ok(json!({ "id": id, "sentOn": date }))
}

/// Operation `markReturned` (`{id, date?}`; an open item for its invoice, or a reminder): the letter
/// did not arrive. Nothing is reminded until it went out again. For a paid item nothing happens.
pub fn mark_returned(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    let date = day(params, "date", &today)?;
    let (mut state, reminder) = letter(sys, id)?;
    if state.cleared || state.reversed {
        return Ok(json!({ "id": id, "changed": false }));
    }
    let mut ops = vec![];
    match reminder {
        None => {
            if state.sent.is_none() {
                return Err(wrong_state(id, "the invoice has not gone out"));
            }
            ops.extend(came_back(&mut state, None, &date));
        }
        Some(r) => {
            let mut all = state.reminders.iter();
            if !all.any(|l| l.id == r && l.sent.is_some() && !l.withdrawn) {
                return Err(wrong_state(id, "the reminder has not gone out"));
            }
            ops.extend(came_back(&mut state, Some(&r), &date));
        }
    }
    ops.extend(state.reconcile(&today));
    write(sys, ops)?;
    Ok(json!({ "id": id, "changed": true }))
}

/// Operation `withdrawReminder` (`{id, until, note?}`): take back a reminder that has not gone out.
/// The claim is blocked through the day `until`; after it the same stage is due again.
pub fn withdraw_reminder(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    let until = needs(params, "until")?;
    if dates::parse(until).is_none() || until < today.as_str() {
        return Err(error(
            "invoicing.bad_date",
            422,
            "the last day of the block is no day from today on",
            "Give a day as YYYY-MM-DD, today or later.",
            json!({ "parameter": "until", "value": until }),
        ));
    }
    let (mut state, reminder) = letter(sys, id)?;
    if reminder.is_none() || !state.pending().any(|l| l.id == id) {
        return Err(wrong_state(
            id,
            "there is no reminder here that has not gone out",
        ));
    }
    let mut ops = state.withdraw_pending("byHand");
    // a longer block stays
    if state.item_block.as_deref().is_none_or(|b| b < until) {
        let values = json!({ "blockReason": param(params, "note").unwrap_or("Reminder taken back"), "blockedUntil": until });
        ops.push(if state.item_block.is_some() {
            json!({ "op": "update", "id": state.item, "types": { BLOCK: values } })
        } else {
            json!({ "op": "attach", "id": state.item, "type": BLOCK, "values": values })
        });
    }
    ops.extend(state.reconcile(&today));
    write(sys, ops)?;
    Ok(json!({ "id": id }))
}

/// Operation `takeOver` (`{id, sentOn, number? | invoice?, stage?}`): look after a claim whose
/// invoice this module did not write, or whose item is new.
pub fn take_over(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let sent = needs(params, "sentOn")?;
    let view = host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    day(params, "sentOn", &today)?;
    let it = part(&view, OPEN_ITEM).ok_or_else(|| crate::state::not_an_item(id))?;
    // from `accounting` 0.11.0 on: what we owe ourselves is never reminded
    if text(it, "direction") == Some("payable") {
        return Err(wrong_state(
            id,
            "the open item is a debt of ours, not a claim",
        ));
    }
    if text(it, "status") == Some("cleared") || it.get("reversed") == Some(&json!(true)) {
        return Err(wrong_state(id, "the open item is settled or cancelled"));
    }
    if State::load(sys, id)?.billed {
        return Err(wrong_state(id, "the open item is looked after already"));
    }
    let (number, invoice) = (param(params, "number"), param(params, "invoice"));
    if number.is_some() == invoice.is_some() {
        return Err(error(
            "invoicing.missing_parameter",
            400,
            "the operation needs either `number` or `invoice`",
            "Give the number of the old invoice, or the ID of an invoice of this module.",
            json!({ "parameter": "number" }),
        ));
    }
    if let Some(i) = invoice {
        let v = host.get(i)?;
        if !part(&v, INVOICE).is_some_and(|p| {
            text(p, "status") == Some("issued") && text(p, "kind") == Some("invoice")
        }) {
            return Err(error(
                "invoicing.not_an_invoice",
                422,
                "the object is not an issued invoice",
                "Pass the ID of an issued invoicing:Invoice.",
                json!({ "id": i }),
            ));
        }
        // read as the module: the caller may not see the cancellation
        if first_end(&sys.get(i)?, "reversedBy").is_some() {
            return Err(wrong_state(i, "the invoice is cancelled"));
        }
    }
    let stage = params["stage"].as_i64().unwrap_or(0);
    if !(0..=99).contains(&stage) {
        return Err(error(
            "invoicing.bad_stage",
            422,
            "the reminder stage is not valid",
            "Give the stage already reached, 0 for none.",
            json!({ "stage": stage }),
        ));
    }
    let mut values = json!({ "sentOn": sent, "startStage": stage });
    if let Some(n) = number {
        values["externalNumber"] = json!(n);
    }
    let mut ops = vec![json!({ "op": "attach", "id": id, "type": BILLING, "values": values })];
    if let Some(i) = invoice {
        ops.push(json!({ "op": "link", "reference": "invoicing:Billing.billedInvoice", "from": id, "to": i }));
    }
    write(sys, ops)?;
    write(sys, State::load(sys, id)?.reconcile(&today))?;
    Ok(json!({ "id": id }))
}

/// Operation `resume` (`{id}`): remind again after a claim was pursued elsewhere.
pub fn resume(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let mut state = State::load_billed(sys, id)?;
    if !state.outside {
        return Err(wrong_state(id, "the claim is not pursued elsewhere"));
    }
    state.outside = false;
    let mut ops = vec![json!({ "op": "detach", "id": id, "type": OUTSIDE })];
    ops.extend(state.reconcile(&sys.today()?));
    write(sys, ops)?;
    Ok(json!({ "id": id }))
}
