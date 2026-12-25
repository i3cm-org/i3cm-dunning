//! The state of one open item in dunning, and what follows from it.

use serde_json::{Value, json};

use crate::money::{self, money, parse_money};
use crate::{
    ACCOUNT, BILLING, BLOCK, CONFIG, CUSTOMER, DEBTOR, DECISION, DISPATCHING, GROUP, Host,
    INSTALMENT, NEXT, OPEN_ITEM, OUTSIDE, PLAN, REMINDER, SETTLE, STAGE, config, dates, end_of,
    error, find, first_end, has, int, part, text,
};

#[derive(Debug, Clone)]
pub struct Stage {
    pub level: i64,
    pub after: i64,
    pub fee: i128,
    /// Currency of the fee.
    pub currency: String,
}

/// Payment period and reminder stages that apply to a customer.
#[derive(Debug, Clone)]
pub struct Group {
    pub payment_days: i64,
    pub decide_after: i64,
    pub grace: i64,
    pub way: String,
    pub stages: Vec<Stage>,
}

impl Default for Group {
    /// What the module sets up on activation, also when no group is chosen.
    fn default() -> Group {
        let stage = |level| Stage {
            level,
            after: 14,
            fee: 0,
            currency: "EUR".into(),
        };
        Group {
            payment_days: 14,
            decide_after: 14,
            grace: 3,
            way: "mail".into(),
            stages: vec![stage(1), stage(2)],
        }
    }
}

impl Group {
    pub fn last_level(&self) -> i64 {
        self.stages.last().map_or(0, |s| s.level)
    }
}

/// The group of a debtor: their own, else the default of the configuration, else the built-in one.
pub fn group_of(sys: &dyn Host, debtor: Option<&Value>) -> Result<Group, String> {
    let own = debtor.and_then(|d| first_end(d, "customerGroup"));
    let id = match own {
        Some(id) => Some(id),
        None => config(sys)?.and_then(|c| first_end(&c, "defaultGroup")),
    };
    let mut group = Group::default();
    if let Some(id) = id {
        let view = sys.get(&id)?;
        if let Some(g) = part(&view, GROUP) {
            group.payment_days = int(g, "paymentDays").unwrap_or(14).max(0);
            group.decide_after = int(g, "decideAfterDays").unwrap_or(14).max(0);
            group.grace = int(g, "instalmentGraceDays").unwrap_or(3).max(0);
            group.way = text(g, "way").unwrap_or("mail").to_string();
        }
        group.stages.clear();
        for s in end_of(sys, &view, &id, "stages")? {
            let v = sys.get(&s)?;
            let Some(p) = part(&v, STAGE) else { continue };
            let (fee, currency) = parse_money(&p["fee"]).unwrap_or((0, "EUR".into()));
            let level = int(p, "level").unwrap_or(0);
            let after = int(p, "afterDays").unwrap_or(14).max(0);
            group.stages.push(Stage {
                level,
                after,
                fee: fee.max(0),
                currency,
            });
        }
        // the order of the levels counts, not their numbers: 1, 2, 3 without gaps
        group.stages.sort_by_key(|s| s.level);
        for (i, s) in group.stages.iter_mut().enumerate() {
            s.level = i as i64 + 1;
        }
    }
    if let Some(w) = debtor.and_then(|d| text(part(d, CUSTOMER)?, "way").map(String::from)) {
        group.way = w;
    }
    Ok(group)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Letter {
    pub id: String,
    pub number: String,
    pub stage: i64,
    pub sent: Option<String>,
    pub withdrawn: bool,
    pub fee: i128,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub id: String,
    pub agreed: i128,
    /// Day and amount, in the order of the days.
    pub instalments: Vec<(String, i128)>,
}

#[derive(Debug, Clone)]
pub struct State {
    pub item: String,
    pub open: i128,
    pub currency: String,
    pub cleared: bool,
    /// The booking behind it was taken back; `cleared` does not mean paid then.
    pub reversed: bool,
    pub due: String,
    pub debtor: Option<String>,
    /// Attached at all: other items are none of this module's business.
    pub billed: bool,
    pub sent: Option<String>,
    pub start_stage: i64,
    pub invoice: Option<String>,
    pub number: Option<String>,
    pub reminders: Vec<Letter>,
    /// `NextReminder` as it is attached now: day and stage.
    pub next: Option<(String, i64)>,
    pub checked: Option<String>,
    pub held: Option<String>,
    pub dispatching: bool,
    pub settle: bool,
    pub decision: bool,
    pub outside: bool,
    /// Last day of the block at the item, and of the one at the person.
    pub item_block: Option<String>,
    pub person_block: Option<String>,
    pub plan: Option<Plan>,
    /// The day a plan ended because an instalment was missed.
    pub missed: Option<String>,
    pub group: Group,
}

fn bad_amount(id: &str, reason: String) -> String {
    error(
        "invoicing.bad_amount",
        422,
        "an amount cannot be read",
        "Report this to the operator.",
        json!({ "id": id, "reason": reason }),
    )
}

pub fn not_an_item(id: &str) -> String {
    error(
        "invoicing.not_an_item",
        404,
        "the object is not an open item",
        "Pass the ID of an accounting:OpenItem.",
        json!({ "id": id }),
    )
}

/// The first reminder comes so many days after the due date at the earliest.
const MARGIN_DAYS: i64 = 2;

impl State {
    /// Read as the module's account.
    pub fn load(sys: &dyn Host, item: &str) -> Result<State, String> {
        let view = sys.get(item)?;
        let it = part(&view, OPEN_ITEM).ok_or_else(|| not_an_item(item))?;
        let (open, currency) = parse_money(&it["openAmount"]).map_err(|e| bad_amount(item, e))?;
        let day = |t: &str, k: &str| part(&view, t).and_then(|p| text(p, k)).map(String::from);
        let debtor = first_end(&view, "debtor");
        let dview = match &debtor {
            Some(d) => Some(sys.get(d)?),
            None => None,
        };
        let invoice = first_end(&view, "billedInvoice");
        let billing = part(&view, BILLING);
        let mut number = billing
            .and_then(|b| text(b, "externalNumber"))
            .map(String::from);
        if number.is_none()
            && let Some(i) = &invoice
        {
            let iv = sys.get(i)?;
            number = part(&iv, crate::INVOICE)
                .and_then(|p| text(p, "number"))
                .map(String::from);
        }
        let mut reminders = vec![];
        for id in end_of(sys, &view, item, "reminders")? {
            let v = sys.get(&id)?;
            let Some(r) = part(&v, REMINDER) else {
                continue;
            };
            reminders.push(Letter {
                number: text(r, "number").unwrap_or_default().to_string(),
                stage: int(r, "stage").unwrap_or(0),
                sent: text(r, "sentOn").map(String::from),
                withdrawn: text(r, "withdrawnBecause").is_some(),
                fee: parse_money(&r["fee"]).map_or(0, |(f, _)| f),
                id,
            });
        }
        let (mut plan, mut missed) = (None, None);
        for id in end_of(sys, &view, item, "instalmentPlans")? {
            let v = sys.get(&id)?;
            let Some(p) = part(&v, PLAN) else { continue };
            if let Some(ended) = text(p, "endedOn") {
                if text(p, "endReason") == Some("missed") && missed.as_deref() < Some(ended) {
                    missed = Some(ended.to_string());
                }
                continue;
            }
            let mut instalments = vec![];
            for i in end_of(sys, &v, &id, "instalments")? {
                let iv = sys.get(&i)?;
                let Some(ip) = part(&iv, INSTALMENT) else {
                    continue;
                };
                let (a, _) = parse_money(&ip["amount"]).map_err(|e| bad_amount(&i, e))?;
                instalments.push((text(ip, "due").unwrap_or_default().to_string(), a));
            }
            instalments.sort();
            let (agreed, _) = parse_money(&p["agreedAmount"]).map_err(|e| bad_amount(&id, e))?;
            plan = Some(Plan {
                id,
                agreed,
                instalments,
            });
        }
        Ok(State {
            item: item.to_string(),
            open,
            currency,
            cleared: text(it, "status") == Some("cleared"),
            reversed: it.get("reversed") == Some(&json!(true)),
            due: text(it, "dueDate").unwrap_or_default().to_string(),
            billed: billing.is_some(),
            sent: day(BILLING, "sentOn"),
            start_stage: billing.and_then(|b| int(b, "startStage")).unwrap_or(0),
            invoice,
            number,
            reminders,
            next: part(&view, NEXT).map(|n| {
                (
                    text(n, "remindOn").unwrap_or_default().to_string(),
                    int(n, "nextStage").unwrap_or(1),
                )
            }),
            checked: day(NEXT, "checkedOn"),
            held: day(NEXT, "heldBecause"),
            dispatching: has(&view, DISPATCHING),
            settle: has(&view, SETTLE),
            decision: has(&view, DECISION),
            outside: has(&view, OUTSIDE),
            item_block: day(BLOCK, "blockedUntil"),
            person_block: dview
                .as_ref()
                .and_then(|d| text(part(d, BLOCK)?, "blockedUntil").map(String::from)),
            plan,
            missed,
            group: group_of(sys, dview.as_ref())?,
            debtor,
        })
    }

    /// An item of this module, or an error for the caller.
    pub fn load_billed(sys: &dyn Host, item: &str) -> Result<State, String> {
        let s = State::load(sys, item)?;
        if s.billed {
            return Ok(s);
        }
        Err(error(
            "invoicing.not_billed",
            409,
            "the open item has no billing of this module",
            "Take the claim over first (operation takeOver).",
            json!({ "id": item }),
        ))
    }

    pub fn pending(&self) -> impl Iterator<Item = &Letter> {
        self.reminders
            .iter()
            .filter(|r| r.sent.is_none() && !r.withdrawn)
    }

    /// The highest stage that reached the customer.
    pub fn reached(&self) -> i64 {
        let sent = self
            .reminders
            .iter()
            .filter(|r| r.sent.is_some() && !r.withdrawn);
        sent.map(|r| r.stage)
            .max()
            .unwrap_or(0)
            .max(self.start_stage)
    }

    pub fn blocked(&self, today: &str) -> bool {
        [&self.item_block, &self.person_block]
            .into_iter()
            .flatten()
            .any(|until| until.as_str() >= today)
    }

    /// Day and stage of the next step; a stage beyond the last one is the decision how to go on.
    /// `None` while a letter is on its way, or when nothing more is to be done.
    pub fn next_step(&self) -> Option<(String, i64)> {
        if self.cleared
            || self.reversed
            || self.decision
            || self.outside
            || self.pending().next().is_some()
        {
            return None;
        }
        let invoice_sent = self.sent.as_ref()?;
        let last = self
            .reminders
            .iter()
            .filter(|r| !r.withdrawn)
            .filter_map(|r| r.sent.as_ref())
            .max();
        let stage = (self.reached() + 1).min(self.group.last_level() + 1);
        let days = match self.group.stages.iter().find(|s| s.level == stage) {
            Some(s) => s.after,
            None => self.group.decide_after,
        };
        let base = match last {
            // an invoice sent again starts the days anew
            Some(sent) => sent.max(invoice_sent),
            None if self.start_stage > 0 => invoice_sent,
            None => invoice_sent.max(&self.due),
        };
        let mut on = dates::add(base, days);
        // payments of the day an invoice is due are booked for sure two days later
        if last.is_none() && self.start_stage == 0 {
            on = on.max(dates::add(&self.due, MARGIN_DAYS));
        }
        // a missed instalment makes the rest due for the next stage at once, but only for one:
        // after a reminder that went out since, the days count as usual
        if let Some(m) = &self.missed
            && last.is_none_or(|l| l < m)
            && *m < on
        {
            on = m.clone();
        }
        // a running plan is looked at every day, from the day it was agreed
        if self.plan.is_some() {
            on = on.min(invoice_sent.clone());
        }
        Some((on, stage))
    }

    /// The operations that bring the work marks at the item in line with its state.
    pub fn reconcile(&self, today: &str) -> Vec<Value> {
        let mut ops = vec![];
        let item = &self.item;
        let waiting = self.billed
            && !self.reversed
            && (self.sent.is_none() || self.pending().next().is_some());
        if waiting && !self.dispatching {
            ops.push(json!({ "op": "attach", "id": item, "type": DISPATCHING, "values": { "dispatchingSince": today } }));
        }
        if !waiting && self.dispatching {
            ops.push(json!({ "op": "detach", "id": item, "type": DISPATCHING }));
        }
        let next = if self.billed { self.next_step() } else { None };
        match (&self.next, next) {
            (None, Some((on, stage))) => ops.push(json!({ "op": "attach", "id": item, "type": NEXT,
                "values": { "remindOn": on, "nextStage": stage } })),
            (Some(_), None) => ops.push(json!({ "op": "detach", "id": item, "type": NEXT })),
            (Some(old), Some(new)) if *old != new => ops.push(json!({ "op": "update", "id": item,
                "types": { NEXT: { "remindOn": new.0, "nextStage": new.1, "checkedOn": null, "heldBecause": null } } })),
            _ => {}
        }
        ops
    }

    /// Take back the reminders that have not gone out. A fee already booked is no longer claimed;
    /// its booking is marked to be reversed.
    pub fn withdraw_pending(&mut self, because: &str) -> Vec<Value> {
        let mut ops = vec![];
        for r in self
            .reminders
            .iter_mut()
            .filter(|r| r.sent.is_none() && !r.withdrawn)
        {
            r.withdrawn = true;
            let mut values = json!({ "withdrawnBecause": because });
            if r.fee > 0 {
                values["feeToReverse"] = json!(true);
            }
            ops.push(json!({ "op": "update", "id": r.id, "types": { REMINDER: values } }));
        }
        ops
    }

    /// The claim is paid or cancelled: end its block, plan and open decision, and take back the
    /// reminders that have not gone out.
    pub fn close(&mut self, today: &str) -> Vec<Value> {
        let why = if self.reversed { "cancelled" } else { "paid" };
        let mut ops = vec![];
        for (on, t) in [
            (self.item_block.is_some(), BLOCK),
            (self.decision, DECISION),
            (self.outside, OUTSIDE),
        ] {
            if on {
                ops.push(json!({ "op": "detach", "id": self.item, "type": t }));
            }
        }
        (self.item_block, self.decision, self.outside) = (None, false, false);
        ops.extend(self.end_plan(today, why));
        ops.extend(self.withdraw_pending(why));
        ops
    }

    /// End the running plan.
    pub fn end_plan(&mut self, today: &str, reason: &str) -> Vec<Value> {
        let Some(p) = self.plan.take() else {
            return vec![];
        };
        if reason == "missed" {
            self.missed = Some(today.to_string());
        }
        vec![
            json!({ "op": "update", "id": p.id, "types": { PLAN: { "endedOn": today, "endReason": reason } } }),
        ]
    }

    /// Was less paid than the instalments due by now, days of grace included?
    pub fn behind(&self, today: &str) -> bool {
        let Some(p) = &self.plan else { return false };
        let due: i128 = p
            .instalments
            .iter()
            .filter(|(d, _)| dates::add(d, self.group.grace).as_str() < today)
            .map(|(_, a)| a)
            .sum();
        p.agreed - self.open < due
    }

    pub fn money(&self, v: i128) -> Value {
        money(v, &self.currency)
    }
}

/// Write operations as the module's account, if there are any.
pub fn write(sys: &dyn Host, ops: Vec<Value>) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }
    sys.order(&Value::Array(ops)).map(|_| ())
}

/// The settings needed to book: the account of receivables, and the one of fees.
pub struct Books {
    pub receivables: Option<String>,
    pub fees: Option<String>,
    pub invoice_prefix: String,
    pub reminder_prefix: String,
    pub smallest: i128,
    pub active: bool,
}

pub fn books(sys: &dyn Host) -> Result<Books, String> {
    let view = config(sys)?.unwrap_or(Value::Null);
    let c = part(&view, CONFIG);
    let prefix = |k: &str, d: &str| c.and_then(|c| text(c, k)).unwrap_or(d).to_string();
    Ok(Books {
        receivables: first_end(&view, "receivables"),
        fees: first_end(&view, "feeAccount"),
        invoice_prefix: prefix("invoicePrefix", "R"),
        reminder_prefix: prefix("reminderPrefix", "M"),
        smallest: c
            .and_then(|c| parse_money(&c["smallestAmount"]).ok())
            .map_or(100 * money::CENT, |(v, _)| v),
        active: c.is_some_and(|c| c.get("dunningActive") == Some(&json!(true))),
    })
}

/// Name of a debtor on letters: the billing name, else the name of the company, else first and last
/// name of the person.
pub fn debtor_name(view: &Value) -> Option<String> {
    if let Some(n) = part(view, DEBTOR).and_then(|d| text(d, "name")) {
        return Some(n.to_string());
    }
    if let Some(n) = part(view, crate::COMPANY).and_then(|c| text(c, "name")) {
        return Some(n.to_string());
    }
    let p = part(view, crate::PERSON)?;
    let names: Vec<&str> = ["firstName", "lastName"]
        .iter()
        .filter_map(|k| text(p, k))
        .collect();
    (!names.is_empty()).then(|| names.join(" "))
}

/// The open fiscal year a day lies in.
pub fn year_of(sys: &dyn Host, day: &str) -> Result<Option<String>, String> {
    Ok(years_of(sys, day)?.into_iter().next())
}

/// All open fiscal years a day lies in; there should be one.
pub fn years_of(sys: &dyn Host, day: &str) -> Result<Vec<String>, String> {
    let mut out = vec![];
    for id in find(sys, crate::YEAR, Some("status = 'open'"), 500)? {
        let v = sys.get(&id)?;
        let Some(y) = part(&v, crate::YEAR) else {
            continue;
        };
        if text(y, "startDate").is_some_and(|s| s <= day)
            && text(y, "endDate").is_some_and(|e| day <= e)
        {
            out.push(id);
        }
    }
    Ok(out)
}

/// Does the account make open items of its debit lines?
pub fn makes_items(sys: &dyn Host, account: &str) -> Result<bool, String> {
    let v = sys.get(account)?;
    Ok(part(&v, ACCOUNT).is_some_and(|a| a.get("openItems") == Some(&json!(true))))
}
