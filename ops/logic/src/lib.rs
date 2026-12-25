//! Operations and hooks of the invoicing module, written against a small `Host` trait so that they
//! can be tested without the kernel. The component (`invoicing-ops`) implements `Host` on the
//! kernel's connection.
//!
//! Issuing an invoice gives it a number, books it in `accounting` and freezes it, all in one order
//! (`issue`). `accounting` then makes the open item, and a hook attaches its billing (`billing`).
//! What has to happen next at an open item is worked out in one place, `state::State::reconcile`;
//! schedules write the reminders that are due and tidy up what was paid (`dunning`).

pub mod articles;
pub mod billing;
pub mod cancel;
pub mod dates;
pub mod dunning;
pub mod entry;
pub mod issue;
pub mod money;
pub mod plan;
pub mod setup;
pub mod state;

use serde_json::{Map, Value, json};

pub const INVOICE: &str = "invoicing:Invoice";
pub const LINE: &str = "invoicing:Line";
pub const BILLING: &str = "invoicing:Billing";
pub const NEXT: &str = "invoicing:NextReminder";
pub const DISPATCHING: &str = "invoicing:Dispatching";
pub const SETTLE: &str = "invoicing:Settle";
pub const DECISION: &str = "invoicing:DecisionDue";
pub const OUTSIDE: &str = "invoicing:Outside";
pub const BLOCK: &str = "invoicing:DunningBlock";
pub const CUSTOMER: &str = "invoicing:Customer";
pub const REMINDER: &str = "invoicing:Reminder";
pub const PLAN: &str = "invoicing:InstalmentPlan";
pub const INSTALMENT: &str = "invoicing:Instalment";
pub const GROUP: &str = "invoicing:CustomerGroup";
pub const STAGE: &str = "invoicing:Stage";
pub const COUNTER: &str = "invoicing:Counter";
pub const TAX_ACCOUNT: &str = "invoicing:TaxAccount";
pub const PAYMENTS: &str = "invoicing:PaymentsMark";
pub const CONFIG: &str = "invoicing:Config";
pub const ENTRY: &str = "accounting:JournalEntry";
pub const ENTRY_LINE: &str = "accounting:JournalLine";
pub const YEAR: &str = "accounting:FiscalYear";
pub const ACCOUNT: &str = "accounting:Account";
pub const OPEN_ITEM: &str = "accounting:OpenItem";
pub const DEBTOR: &str = "accounting:Debtor";
pub const ISSUER: &str = "accounting:Issuer";
pub const PERSON: &str = "base:Person";
pub const COMPANY: &str = "base:Company";

/// The module's room; entries are booked in the room of `accounting`.
pub const ROOM: &str = "invoicing";

/// What the code needs from the kernel. Every call is checked against the rights of the handle's
/// identity.
pub trait Host {
    /// One object as the kernel's object view: `parts` with attributes per type, `references`
    /// (`{end: [id, …]}`, at most 100 per end), `referencesTruncated` and `_version`.
    fn get(&self, id: &str) -> Result<Value, String>;
    /// IDs at a reference end, from `offset`, at most `limit`.
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String>;
    /// Apply operations in the open order (`[ops]` or `{"ops", "expectVersions"}`).
    fn order(&self, ops: &Value) -> Result<Value, String>;
    /// May the identity do `art` on the object, or in the room, now?
    fn may(&self, id: &str, art: &str) -> Result<bool, String>;
    /// `{"where"?, "after"?, "limit"?}` on a type; answers `{"items": [...], "next": id | null}`.
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String>;
    /// Run an operation of another module (`ns:op`) in the same order, as the same identity.
    fn call(&self, op: &str, params: &Value) -> Result<Value, String>;
    /// The modules of the instance: `[{"name", "active", …}]`, `active` for this tenant.
    fn modules(&self) -> Result<Value, String>;
    /// The rooms of this module in the tenant as `{name: id}`.
    fn rooms(&self) -> Result<Value, String>;
    /// The account the handle acts as.
    fn me(&self) -> String;
    /// Today in the tenant's time zone, `YYYY-MM-DD`.
    fn today(&self) -> Result<String, String>;
    /// A handle on the open order acting as the module's own account.
    fn system(&self) -> Result<Box<dyn Host + '_>, String>;
}

/// A module error as the kernel expects it.
pub fn error(id: &str, status: u16, description: &str, hint: &str, params: Value) -> String {
    json!({ "error_id": id, "status": status, "description": description, "hint": hint, "params": params }).to_string()
}

pub(crate) fn part<'a>(view: &'a Value, t: &str) -> Option<&'a Map<String, Value>> {
    view["parts"].as_array()?.iter().find(|p| p["type"] == t)?["attributes"].as_object()
}

pub(crate) fn has(view: &Value, t: &str) -> bool {
    view["parts"]
        .as_array()
        .is_some_and(|a| a.iter().any(|p| p["type"] == t))
}

/// A non-empty text attribute.
pub(crate) fn text<'a>(p: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    p.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn int(p: &Map<String, Value>, k: &str) -> Option<i64> {
    p.get(k).and_then(Value::as_i64)
}

pub(crate) fn first_end(view: &Value, end: &str) -> Option<String> {
    view["references"][end]
        .as_array()?
        .first()?
        .as_str()
        .map(String::from)
}

/// All readable IDs at an end, beyond the 100 of the object view.
pub(crate) fn end_of(
    host: &dyn Host,
    view: &Value,
    id: &str,
    end: &str,
) -> Result<Vec<String>, String> {
    let truncated = view["referencesTruncated"]
        .as_array()
        .is_some_and(|a| a.iter().any(|e| e == end));
    if !truncated {
        return Ok(view["references"][end]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(String::from))
            .collect());
    }
    let mut out = vec![];
    loop {
        let page = host.ends(id, end, out.len() as u32, 500)?;
        let n = page.len();
        out.extend(page);
        if n < 500 {
            return Ok(out);
        }
    }
}

/// The IDs a query finds, at most `limit` (500 at the most).
pub(crate) fn find(
    host: &dyn Host,
    t: &str,
    filter: Option<&str>,
    limit: usize,
) -> Result<Vec<String>, String> {
    let mut q = json!({ "limit": limit });
    if let Some(w) = filter {
        q["where"] = json!(w);
    }
    let page = host.query(t, &q)?;
    Ok(page["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x["id"].as_str().map(String::from))
        .collect())
}

pub(crate) fn param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params[key].as_str().filter(|s| !s.is_empty())
}

pub(crate) fn needs<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    param(params, key).ok_or_else(|| {
        error(
            "invoicing.missing_parameter",
            400,
            &format!("the operation needs `{key}`"),
            "Pass the missing parameter.",
            json!({ "parameter": key }),
        )
    })
}

/// A day given as a parameter, or `default`; never in the future.
pub(crate) fn day(params: &Value, key: &str, today: &str) -> Result<String, String> {
    let given = param(params, key).unwrap_or(today);
    if dates::parse(given).is_none() || given > today {
        return Err(error(
            "invoicing.bad_date",
            422,
            "the day is no calendar day up to today",
            "Give a day as YYYY-MM-DD, today or earlier.",
            json!({ "parameter": key, "value": given }),
        ));
    }
    Ok(given.to_string())
}

pub(crate) fn module_room(host: &dyn Host) -> Result<String, String> {
    host.rooms()?[ROOM]
        .as_str()
        .map(String::from)
        .ok_or_else(|| {
            error(
                "invoicing.no_room",
                409,
                "the module's room is missing",
                "Ask the operator to sync the module.",
                json!({}),
            )
        })
}

pub(crate) fn not_allowed(what: &str) -> String {
    error(
        "invoicing.not_allowed",
        422,
        &format!("you may not {what}"),
        "Ask someone whose profile allows it.",
        json!({}),
    )
}

/// The operations of dunning are for whoever may confirm payments (profile `clerk`).
pub(crate) fn clerk_only(host: &dyn Host) -> Result<(), String> {
    if host.may(&module_room(host)?, &format!("create@{PAYMENTS}"))? {
        return Ok(());
    }
    Err(not_allowed("look after dunning"))
}

/// Schedules are also operations; only the module's own account runs them.
pub(crate) fn module_only(host: &dyn Host, sys: &dyn Host) -> Result<(), String> {
    if host.me() == sys.me() {
        return Ok(());
    }
    Err(not_allowed("run the schedules of the module"))
}

/// Hooks are also operations; called without the kernel's `phase`, they refuse.
pub(crate) fn hook_only(params: &Value) -> Result<(), String> {
    if params["phase"].is_string() {
        return Ok(());
    }
    Err(error(
        "invoicing.hook_only",
        400,
        "this operation runs only as a hook of the module",
        "Use the module's other operations.",
        json!({}),
    ))
}

/// Operations that wait for a function of another module.
pub fn not_available(what: &str, waits_for: &str) -> Result<Value, String> {
    Err(error(
        "invoicing.not_available",
        409,
        &format!("{what} is not available yet"),
        "Wait for a later version of the module.",
        json!({ "waitsFor": waits_for }),
    ))
}

/// The next number of a series and year: `R-2027-0001`. Two orders at once would give the same one;
/// numbers are unique, so the kernel refuses the second, which can be tried again.
pub(crate) fn next_number(
    sys: &dyn Host,
    room: &str,
    prefix: &str,
    day: &str,
) -> Result<String, String> {
    let series = format!("{prefix}-{}", &day[..4]);
    let mut counter = None;
    let found = sys.query(COUNTER, &json!({ "equals": { "series": series } }))?;
    if let Some(id) = found.as_array().and_then(|a| a.first()?["id"].as_str()) {
        counter = Some((id.to_string(), sys.get(id)?));
    }
    let last = counter
        .as_ref()
        .and_then(|(_, v)| int(part(v, COUNTER)?, "last"))
        .unwrap_or(0)
        + 1;
    let op = match &counter {
        Some((id, _)) => {
            json!({ "op": "update", "id": id, "types": { COUNTER: { "last": last } } })
        }
        None => json!({ "op": "create", "ref": local("counter", &series), "room": room,
            "types": { COUNTER: { "series": series, "last": last } } }),
    };
    sys.order(&json!([op]))?;
    Ok(format!("{series}-{last:04}"))
}

/// A local name for an order: names are shared by all calls of an order.
pub(crate) fn local(kind: &str, key: &str) -> String {
    let key: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("inv_{kind}_{key}")
}

/// The configuration of the module in the tenant.
pub(crate) fn config(sys: &dyn Host) -> Result<Option<Value>, String> {
    match find(sys, CONFIG, None, 1)?.first() {
        Some(id) => Ok(Some(sys.get(id)?)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests;
