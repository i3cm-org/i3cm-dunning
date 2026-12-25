//! Instalments: an agreement on days and amounts that together make the open amount.

use serde_json::{Value, json};

use crate::money::{CENT, format_decimal, parse_value};
use crate::state::{Plan, State, write};
use crate::{
    DECISION, Host, INSTALMENT, OPEN_ITEM, PLAN, clerk_only, dates, error, has, local, module_room,
    needs,
};

fn bad_plan(why: &str, params: Value) -> String {
    error(
        "invoicing.bad_plan",
        422,
        &format!("the instalments cannot be agreed: {why}"),
        "Give the days in order, from today on, and amounts that add up to the open amount; or `count` and `first`.",
        params,
    )
}

/// `count` monthly instalments from `first`; cents left over go to the last one.
pub fn monthly(open: i128, count: i64, first: &str) -> Option<Vec<(String, i128)>> {
    if !(1..=120).contains(&count) {
        return None;
    }
    let each = open / CENT / count as i128 * CENT;
    if each <= 0 {
        return None;
    }
    (0..count)
        .map(|i| {
            let amount = if i == count - 1 {
                open - each * (count as i128 - 1)
            } else {
                each
            };
            Some((dates::add_months(first, i)?, amount))
        })
        .collect()
}

/// Operation `agreeInstalments` (`{id, count, first}` or `{id, instalments: [{due, amount}]}`).
/// While the plan runs, nothing is reminded; a reminder that has not gone out is taken back.
pub fn agree(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    if !has(&host.get(id)?, OPEN_ITEM) {
        return Err(crate::state::not_an_item(id));
    }
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    let mut state = State::load_billed(sys, id)?;
    if state.cleared || state.reversed || state.plan.is_some() || state.outside {
        return Err(error(
            "invoicing.wrong_state",
            409,
            "the claim is paid, cancelled, pursued elsewhere or has instalments already",
            "End the running plan first (operation endInstalments).",
            json!({ "id": id }),
        ));
    }
    let parts = match params["instalments"].as_array() {
        Some(list) => {
            let mut parts = vec![];
            for i in list {
                let due = i["due"].as_str().unwrap_or_default();
                let amount = parse_value(&i["amount"])
                    .map_err(|_| bad_plan("an amount is no number", i.clone()))?;
                parts.push((due.to_string(), amount));
            }
            parts
        }
        None => monthly(
            state.open,
            params["count"].as_i64().unwrap_or(0),
            needs(params, "first")?,
        )
        .ok_or_else(|| {
            bad_plan(
                "count or first day is not valid",
                json!({ "count": params["count"], "first": params["first"] }),
            )
        })?,
    };
    if parts.is_empty() || parts.len() > 120 {
        return Err(bad_plan(
            "there must be 1 to 120 of them",
            json!({ "count": parts.len() }),
        ));
    }
    if parts.iter().any(|(d, a)| {
        dates::parse(d).is_none() || d.as_str() < today.as_str() || *a <= 0 || a % CENT != 0
    }) {
        return Err(bad_plan(
            "a day lies in the past or an amount is not in whole cents above 0",
            json!({}),
        ));
    }
    if parts.windows(2).any(|w| w[0].0 >= w[1].0) {
        return Err(bad_plan("the days are not in order", json!({})));
    }
    let sum: i128 = parts.iter().map(|(_, a)| a).sum();
    if sum != state.open {
        return Err(bad_plan(
            "they do not add up to the open amount",
            json!({ "sum": format_decimal(sum), "openAmount": format_decimal(state.open) }),
        ));
    }
    let room = module_room(sys)?;
    let name = local("plan", id);
    let mut ops = vec![
        json!({ "op": "create", "ref": name, "room": room, "types": { PLAN: { "agreedOn": today, "agreedAmount": state.money(state.open) } } }),
        json!({ "op": "link", "reference": "invoicing:InstalmentPlan.planItem", "from": name, "to": id }),
    ];
    for (i, (due, amount)) in parts.iter().enumerate() {
        let part = format!("{name}_{i}");
        ops.push(json!({ "op": "create", "ref": part, "room": room, "types": { INSTALMENT: { "due": due, "amount": state.money(*amount) } } }));
        ops.push(json!({ "op": "link", "reference": "invoicing:Instalment.plan", "from": part, "to": name }));
    }
    if state.decision {
        state.decision = false;
        ops.push(json!({ "op": "detach", "id": id, "type": DECISION }));
    }
    ops.extend(state.withdraw_pending("instalments"));
    state.plan = Some(Plan {
        id: name.clone(),
        agreed: state.open,
        instalments: parts.clone(),
    });
    ops.extend(state.reconcile(&today));
    let done = sys.order(&Value::Array(ops))?;
    Ok(json!({ "id": done[&name], "instalments": parts.iter()
        .map(|(d, a)| json!({ "due": d, "amount": format_decimal(*a) })).collect::<Vec<_>>() }))
}

/// Operation `endInstalments` (`{id}`: the open item): dunning goes on where it stood.
pub fn end(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let today = sys.today()?;
    let mut state = State::load_billed(sys, id)?;
    if state.plan.is_none() {
        return Err(error(
            "invoicing.wrong_state",
            409,
            "the claim has no running instalments",
            "Nothing to do.",
            json!({ "id": id }),
        ));
    }
    let mut ops = state.end_plan(&today, "ended");
    ops.extend(state.reconcile(&today));
    write(sys, ops)?;
    Ok(json!({ "id": id }))
}
