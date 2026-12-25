//! Writing reminders that are due, tidying up what was paid, and deciding how to go on.

use serde_json::{Value, json};
use std::time::{Duration, Instant};

use crate::issue::{Booking, EntryData, entry_ops};
use crate::state::{Books, Stage, State, books, debtor_name, makes_items, write, year_of};
use crate::{
    BLOCK, DECISION, Host, NEXT, OUTSIDE, PAYMENTS, REMINDER, SETTLE, clerk_only, dates, day,
    error, find, hook_only, local, module_only, module_room, needs, next_number, param, part, text,
};

/// Items looked at in one run of a schedule at most.
pub const PORTION: usize = 8;
/// After this time a run starts no further item; the next run takes them. The kernel ends an order
/// after ten seconds and throws all of it away. A reminder with a fee takes from a third of a second
/// to a whole one, depending on the machine, and a good third of a run's time comes after this code.
pub(crate) const BUDGET: Duration = Duration::from_secs(3);
/// Reminders are written only while the payments were booked at most so many days ago.
const FRESH_DAYS: i64 = 3;

/// The latest day up to which somebody confirmed that all payments are booked.
fn booked_through(sys: &dyn Host, today: &str) -> Result<Option<String>, String> {
    let recent = dates::add(today, -FRESH_DAYS);
    let mut latest = None;
    for id in find(
        sys,
        PAYMENTS,
        Some(&format!("bookedThrough >= '{recent}'")),
        500,
    )? {
        let v = sys.get(&id)?;
        latest = latest.max(
            part(&v, PAYMENTS)
                .and_then(|p| text(p, "bookedThrough"))
                .map(String::from),
        );
    }
    Ok(latest)
}

/// Items whose day has come and that were not looked at today.
const DUE: &str = "remindOn <= today() and (checkedOn.empty() or checkedOn < today())";
/// Once the payments are booked up to today, also those that only waited for that. None of them can
/// be held for it again today, so each is looked at once more at most.
const DUE_BOOKED: &str = "remindOn <= today() and (checkedOn.empty() or checkedOn < today() or heldBecause = 'paymentsNotBooked')";

/// Schedule `remind`: the next portion of the items that are due.
pub fn remind(host: &dyn Host, _params: &Value) -> Result<Value, String> {
    remind_within(host, BUDGET)
}

/// Goes on until the portion is done or the time is up; one item at least.
pub(crate) fn remind_within(host: &dyn Host, budget: Duration) -> Result<Value, String> {
    let started = Instant::now();
    let sys = host.system()?;
    let sys = sys.as_ref();
    module_only(host, sys)?;
    let set = books(sys)?;
    if !set.active {
        return Ok(json!({ "skipped": "off" }));
    }
    let today = sys.today()?;
    let Some(booked) = booked_through(sys, &today)? else {
        return Ok(json!({ "skipped": "paymentsNotBooked" }));
    };
    let which = if booked >= today { DUE_BOOKED } else { DUE };
    let due = find(sys, NEXT, Some(which), PORTION)?;
    let (mut written, mut held) = (0, 0);
    for item in &due {
        match step(sys, item, &set, &today, &booked)? {
            true => written += 1,
            false => held += 1,
        }
        if started.elapsed() >= budget {
            break;
        }
    }
    Ok(json!({ "written": written, "held": held }))
}

/// One item: write the reminder, ask for a decision, or say why not. Answers whether it went on.
fn step(
    sys: &dyn Host,
    item: &str,
    set: &Books,
    today: &str,
    booked: &str,
) -> Result<bool, String> {
    let mut ops = vec![];
    let hold = |mut ops: Vec<Value>, why: &str| {
        ops.push(json!({ "op": "update", "id": item, "types": { NEXT: { "checkedOn": today, "heldBecause": why } } }));
        write(sys, ops).map(|_| false)
    };
    // an item that cannot be read must not stop the others
    let Ok(mut state) = State::load(sys, item) else {
        return hold(ops, "error");
    };
    if let Some(until) = &state.item_block
        && until.as_str() < today
    {
        ops.push(json!({ "op": "detach", "id": item, "type": BLOCK }));
        state.item_block = None;
    }
    if state.blocked(today) {
        return hold(ops, "blocked");
    }
    if state.plan.is_some() {
        if !state.behind(today) {
            return hold(ops, "instalments");
        }
        // a plan is only behind for sure when the payments of the days of grace are booked
        let last_day = dates::add(today, -1);
        if booked < last_day.as_str() {
            return hold(ops, "paymentsNotBooked");
        }
        ops.extend(state.end_plan(today, "missed"));
    }
    let Some((on, stage)) = state.next_step() else {
        ops.extend(state.reconcile(today));
        return write(sys, ops).map(|_| false);
    };
    if on.as_str() > today {
        ops.extend(state.reconcile(today));
        return write(sys, ops).map(|_| false);
    }
    if state.open < set.smallest {
        return hold(ops, "smallAmount");
    }
    if booked < on.as_str() {
        return hold(ops, "paymentsNotBooked");
    }
    let Some(level) = state
        .group
        .stages
        .iter()
        .find(|s| s.level == stage)
        .cloned()
    else {
        state.decision = true;
        ops.push(json!({ "op": "attach", "id": item, "type": DECISION, "values": { "decisionSince": today } }));
        ops.extend(state.reconcile(today));
        return write(sys, ops).map(|_| true);
    };
    match write_reminder(sys, &mut state, &level, set, today)? {
        Some(more) => {
            ops.extend(more);
            ops.extend(state.reconcile(today));
            write(sys, ops).map(|_| true)
        }
        None => hold(ops, "setup"),
    }
}

/// The operations of a reminder and the booking of its fee, noted in `state`. `None` when the
/// settings do not let the fee be booked.
fn write_reminder(
    sys: &dyn Host,
    state: &mut State,
    level: &Stage,
    set: &Books,
    today: &str,
) -> Result<Option<Vec<Value>>, String> {
    let (stage, fee) = (level.level, level.fee);
    let mut accounts = None;
    if fee > 0 {
        // what cannot be read counts as missing, so that one item does not stop the others
        let year = year_of(sys, today).unwrap_or(None);
        let (Some(r), Some(f), Some(y)) = (&set.receivables, &set.fees, year) else {
            return Ok(None);
        };
        if !makes_items(sys, r).unwrap_or(false) || level.currency != state.currency {
            return Ok(None);
        }
        accounts = Some((r, f, y));
    }
    let room = module_room(sys)?;
    let number = next_number(sys, &room, &set.reminder_prefix, today)?;
    let name = local("reminder", &number);
    let mut ops = vec![
        json!({ "op": "create", "ref": name, "room": room, "types": { REMINDER: { "number": number, "stage": stage,
            "openAmount": state.money(state.open), "fee": state.money(fee), "createdOn": today } } }),
        json!({ "op": "link", "reference": "invoicing:Reminder.item", "from": name, "to": state.item }),
    ];
    if let Some((receivables, fees, year)) = &accounts {
        let label = state.number.clone().unwrap_or_default();
        let data = EntryData {
            number: &number,
            text: &label,
            date: today,
            due: &dates::add(today, state.group.payment_days),
            service: None,
            year,
            debtor: state.debtor.as_deref(),
            currency: &state.currency,
        };
        let (entry, more) = entry_ops(
            &data,
            &[
                Booking {
                    account: receivables,
                    debit: true,
                    amount: fee,
                },
                Booking {
                    account: fees,
                    debit: false,
                    amount: fee,
                },
            ],
        );
        ops.extend(more);
        ops.push(json!({ "op": "link", "reference": "invoicing:Reminder.feeEntry", "from": name, "to": entry }));
    }
    state.reminders.push(crate::state::Letter {
        id: name,
        number,
        stage,
        sent: None,
        withdrawn: false,
        fee,
    });
    Ok(Some(ops))
}

/// Schedule `settle`: end blocks, plans and open decisions at paid and cancelled items and take back reminders
/// that have not gone out. An item that is open again gets its next reminder back.
pub fn settle(host: &dyn Host, _params: &Value) -> Result<Value, String> {
    let started = Instant::now();
    let mut settled = 0;
    let sys = host.system()?;
    let sys = sys.as_ref();
    module_only(host, sys)?;
    let today = sys.today()?;
    let items = find(
        sys,
        SETTLE,
        Some("checkedOn.empty() or checkedOn < today()"),
        PORTION,
    )?;
    for item in &items {
        if settled > 0 && started.elapsed() >= BUDGET {
            break;
        }
        settled += 1;
        let Ok(mut state) = State::load(sys, item) else {
            write(
                sys,
                vec![
                    json!({ "op": "update", "id": item, "types": { SETTLE: { "checkedOn": today } } }),
                ],
            )?;
            continue;
        };
        let mut ops = vec![];
        if state.cleared || state.reversed {
            ops.extend(state.close(&today));
        }
        ops.extend(state.reconcile(&today));
        ops.push(json!({ "op": "detach", "id": item, "type": SETTLE }));
        write(sys, ops)?;
    }
    Ok(json!({ "settled": settled }))
}

/// Operation `decide` (`{id, answer, note?, until?}`): how to go on after the last reminder.
/// `remind` writes the last stage once more, `wait` blocks reminders until a day, `outside` leaves
/// the claim to others. The fourth answer, instalments, is the operation `agreeInstalments`.
pub fn decide(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let answer = needs(params, "answer")?;
    host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    let mut state = State::load_billed(sys, id)?;
    if !state.decision || state.cleared || state.reversed {
        return Err(error(
            "invoicing.wrong_state",
            409,
            "there is nothing to decide for this claim",
            "A decision is asked for after the last reminder.",
            json!({ "id": id }),
        ));
    }
    state.decision = false;
    let mut ops = vec![json!({ "op": "detach", "id": id, "type": DECISION })];
    match answer {
        "remind" => {
            let Some(last) = state.group.stages.last().cloned() else {
                return Err(error(
                    "invoicing.no_stages",
                    409,
                    "the customer group has no reminder stage",
                    "Add a stage to the group first.",
                    json!({ "id": id }),
                ));
            };
            let more = write_reminder(sys, &mut state, &last, &books(sys)?, &today)?;
            ops.extend(more.ok_or_else(|| {
                error("invoicing.incomplete", 422, "the fee cannot be booked: settings are missing",
                    "Set the accounts of receivables and fees, and open a fiscal year for today.",
                    json!({ "id": id, "missing": ["settings.receivables", "settings.feeAccount", "fiscalYear"] }))
            })?);
        }
        "wait" => {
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
            let values = json!({ "blockReason": needs(params, "note")?, "blockedUntil": until });
            ops.push(if state.item_block.is_some() {
                json!({ "op": "update", "id": id, "types": { BLOCK: values } })
            } else {
                json!({ "op": "attach", "id": id, "type": BLOCK, "values": values })
            });
        }
        "outside" => {
            state.outside = true;
            let mut values = json!({ "outsideSince": today });
            if let Some(n) = param(params, "note") {
                values["outsideNote"] = json!(n);
            }
            ops.push(json!({ "op": "attach", "id": id, "type": OUTSIDE, "values": values }));
        }
        other => {
            return Err(error(
                "invoicing.bad_answer",
                422,
                "the answer is not known",
                "Answer remind, wait or outside, or agree instalments.",
                json!({ "answer": other }),
            ));
        }
    }
    ops.extend(state.reconcile(&today));
    write(sys, ops)?;
    Ok(json!({ "id": id, "answer": answer }))
}

/// Operation `confirmPayments` (`{date?}`): all payments up to that day are booked.
pub fn confirm_payments(host: &dyn Host, params: &Value) -> Result<Value, String> {
    clerk_only(host)?;
    let date = day(params, "date", &host.today()?)?;
    let name = local("payments", &date);
    let done = host.order(
        &json!([{ "op": "create", "ref": name, "room": module_room(host)?,
        "types": { PAYMENTS: { "bookedThrough": date } } }]),
    )?;
    Ok(json!({ "id": done[&name], "bookedThrough": date }))
}

/// Hook `before` on creating a `PaymentsMark`: nobody confirms days to come.
pub fn guard_mark(host: &dyn Host, params: &Value) -> Result<Value, String> {
    hook_only(params)?;
    day(
        &params["op"]["types"][PAYMENTS],
        "bookedThrough",
        &host.today()?,
    )?;
    Ok(json!({}))
}

/// Hook `before` on deleting a `Reminder` or a `Counter`: both are kept, a reminder like the invoice it
/// belongs to, a counter because deleted objects do not come back and its series would be lost.
/// Neither is frozen, as the module goes on writing them; only this hook keeps them.
pub fn guard_kept(host: &dyn Host, params: &Value) -> Result<Value, String> {
    hook_only(params)?;
    if host.me() == host.system()?.me() {
        return Ok(json!({}));
    }
    Err(error(
        "invoicing.not_deletable",
        409,
        "reminders and the counters of their numbers and those of invoices cannot be deleted",
        "Withdraw a reminder with the operation `withdrawReminder`; leave counters alone.",
        json!({ "id": params["id"] }),
    ))
}

/// Data source `dunningState` (`{id}`): where a claim stands and why it is not reminded now.
pub fn dunning_state(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let view = host.get(id)?;
    if !crate::has(&view, crate::OPEN_ITEM) {
        return Err(crate::state::not_an_item(id));
    }
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    let s = State::load(sys, id)?;
    if !s.billed {
        return Ok(json!({ "id": id, "state": "notBilled", "why": "notBilled" }));
    }
    let (state, why) = if s.reversed {
        ("cancelled", Some("cancelled"))
    } else if s.cleared {
        ("paid", Some("paid"))
    } else if s.outside {
        ("outside", Some("outside"))
    } else if s.decision {
        ("decision", Some("decision"))
    } else if s.sent.is_none() || s.pending().next().is_some() {
        ("toSend", Some("letterOnItsWay"))
    } else if s.blocked(&today) {
        ("blocked", Some("blocked"))
    } else if s.plan.is_some() {
        ("instalments", Some("instalments"))
    } else {
        let why = if !books(sys)?.active {
            Some("off")
        } else if booked_through(sys, &today)?.is_none() {
            Some("paymentsNotBooked")
        } else {
            s.held
                .as_deref()
                .filter(|_| s.checked.as_deref() == Some(&today))
        };
        let state = if s.reached() > 0 {
            "reminded"
        } else if s.due < today {
            "overdue"
        } else {
            "sent"
        };
        (state, why)
    };
    let debtor = match &s.debtor {
        // only for who may read the person
        Some(d) => host.get(d).ok().and_then(|v| debtor_name(&v)),
        None => None,
    };
    Ok(json!({
        "id": id, "state": state, "stage": s.reached(), "number": s.number, "invoice": s.invoice, "debtor": debtor,
        "openAmount": s.money(s.open), "dueDate": s.due, "sentOn": s.sent,
        "next": s.next_step().map(|(on, stage)| json!({ "on": on, "stage": stage, "decision": stage > s.group.last_level() })),
        "why": why,
        "reminders": s.reminders.iter().map(|r| json!({ "id": r.id, "number": r.number, "stage": r.stage, "sentOn": r.sent, "withdrawn": r.withdrawn })).collect::<Vec<_>>(),
    }))
}
