//! Entering invoices: a draft with its positions in one go, and its sums before it is issued.

use serde_json::{Map, Value, json};

use crate::issue::sums;
use crate::money::{format_decimal, parse_value, times};
use crate::{
    Host, INVOICE, LINE, dates, end_of, error, first_end, int, local, module_room, needs, part,
    text,
};

fn bad_line(position: usize, reason: &str) -> String {
    error(
        "invoicing.bad_line",
        422,
        &format!("a position cannot be invoiced: {reason}"),
        "Correct the position.",
        json!({ "position": position, "reason": reason }),
    )
}

/// The positions as given: the values of a line, its account and its id if it exists already.
#[allow(clippy::type_complexity)]
fn given(params: &Value) -> Result<Vec<(Option<String>, Map<String, Value>, String)>, String> {
    let list = params["lines"].as_array().ok_or_else(|| {
        error(
            "invoicing.missing_parameter",
            422,
            "the parameter `lines` is missing",
            "Give the positions as a list.",
            json!({ "parameter": "lines" }),
        )
    })?;
    if list.len() > 200 {
        return Err(bad_line(201, "an invoice has at most 200 positions"));
    }
    let mut out = vec![];
    for (i, l) in list.iter().enumerate() {
        let pos = i + 1;
        let word = |k: &str| {
            l[k].as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let number = |k: &str| {
            parse_value(&l[k])
                .ok()
                .filter(|v| v % 1_000_000 == 0) // six decimals are stored
                .map(format_decimal)
                .ok_or_else(|| bad_line(pos, &format!("no valid {k}")))
        };
        let account = word("account").ok_or_else(|| bad_line(pos, "no account"))?;
        let mut v = Map::new();
        v.insert("position".into(), json!(pos));
        v.insert("description".into(), json!(word("description")));
        v.insert("quantity".into(), json!(number("quantity")?));
        v.insert("unit".into(), json!(word("unit")));
        v.insert("unitPrice".into(), json!(number("unitPrice")?));
        v.insert(
            "priceIncludesTax".into(),
            json!(l["priceIncludesTax"] == true),
        );
        out.push((word("id"), v, account));
    }
    Ok(out)
}

/// Operation `preview` (`{lines}`): what these positions add up to. Writes nothing.
pub fn preview(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let lines = given(params)?;
    let mut amounts = vec![];
    for (i, (_, l, _)) in lines.iter().enumerate() {
        let number = |k: &str| parse_value(&l[k]).map_err(|_| bad_line(i + 1, k));
        let amount = times(number("quantity")?, number("unitPrice")?)
            .ok_or_else(|| bad_line(i + 1, "the amount is too large"))?;
        amounts.push(format_decimal(amount));
    }
    let lines: Vec<_> = (1i64..)
        .zip(lines)
        .map(|(pos, (_, l, account))| (pos, l, account))
        .collect();
    let s = sums(host, &lines)?;
    Ok(json!({
        "amounts": amounts, "net": format_decimal(s.net), "tax": format_decimal(s.tax),
        "total": format_decimal(s.net + s.tax),
        "taxes": s.taxes.iter().map(|(r, t)| json!({ "rate": format_decimal(*r), "tax": format_decimal(*t) })).collect::<Vec<_>>(),
    }))
}

/// Operation `writeDraft` (`{id?, version?, customer, …, lines}`): write a new draft, or change one,
/// with all its positions in one order. A field not named stays as it is, an empty one is cleared;
/// `lines` is the whole list: a position with its `id` is changed, one without is new, and those
/// left out are deleted.
pub fn write_draft(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let lines = given(params)?;
    for (i, (_, l, _)) in lines.iter().enumerate() {
        if l["description"].is_null() {
            return Err(bad_line(i + 1, "no description"));
        }
    }
    let mut values = Map::new();
    for k in [
        "date",
        "dueDate",
        "serviceStart",
        "serviceEnd",
        "orderReference",
        "subject",
        "intro",
        "closing",
    ] {
        let Some(v) = params.get(k) else { continue };
        // a text may also come as `{"format", "content"}`
        if v.is_object() && (k == "intro" || k == "closing") {
            values.insert(k.into(), v.clone());
            continue;
        }
        if !v.is_string() && !v.is_null() {
            return Err(error(
                "invoicing.bad_text",
                422,
                &format!("`{k}` is no text"),
                "Give it as text; an empty text clears it.",
                json!({ "parameter": k }),
            ));
        }
        let word = v.as_str().map(str::trim).filter(|s| !s.is_empty());
        if let Some(d) = word.filter(|_| k.starts_with("service") || k.ends_with("ate"))
            && dates::parse(d).is_none()
        {
            return Err(error(
                "invoicing.bad_date",
                422,
                &format!("`{k}` is not a day"),
                "Give a day as YYYY-MM-DD.",
                json!({ "parameter": k, "value": d }),
            ));
        }
        values.insert(k.into(), json!(word));
    }
    let room = module_room(host)?;
    let mut ops = vec![];
    let mut old: Vec<String> = vec![];
    let mut expect = Map::new();
    let invoice = match params["id"].as_str().filter(|s| !s.is_empty()) {
        None => {
            let name = local("draft", "new");
            values.retain(|_, v| !v.is_null());
            values.insert("kind".into(), json!("invoice"));
            values.insert("status".into(), json!("draft"));
            ops.push(
                json!({ "op": "create", "ref": name, "room": room, "types": { INVOICE: values } }),
            );
            ops.push(json!({ "op": "link", "reference": "invoicing:Invoice.customer", "from": name, "to": needs(params, "customer")? }));
            name
        }
        Some(id) => {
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
            if text(inv, "status") != Some("draft") {
                return Err(error(
                    "invoicing.already_issued",
                    409,
                    "the invoice is already issued",
                    "Copy it as a new draft.",
                    json!({ "id": id }),
                ));
            }
            // what the person saw, else what was read here
            let seen = params.get("version").filter(|v| v.is_i64() || v.is_u64());
            expect.insert(id.into(), seen.unwrap_or(&view["_version"]).clone());
            if !values.is_empty() {
                ops.push(json!({ "op": "update", "id": id, "types": { INVOICE: values } }));
            }
            let customer = params["customer"].as_str().filter(|c| !c.is_empty());
            let was = first_end(&view, "customer");
            if let Some(c) = customer.filter(|c| was.as_deref() != Some(c)) {
                if was.is_some() {
                    ops.push(json!({ "op": "unlink", "id": id, "end": "customer" }));
                }
                ops.push(json!({ "op": "link", "reference": "invoicing:Invoice.customer", "from": id, "to": c }));
            }
            old = end_of(host, &view, id, "lines")?;
            id.to_string()
        }
    };
    let kept: Vec<&String> = lines.iter().filter_map(|(id, _, _)| id.as_ref()).collect();
    for l in old.iter().filter(|l| !kept.contains(l)) {
        ops.push(json!({ "op": "delete", "id": l }));
    }
    for (i, (id, mut l, account)) in lines.clone().into_iter().enumerate() {
        let Some(id) = id else {
            l.retain(|_, v| !v.is_null());
            let name = local("line", &(i + 1).to_string());
            ops.push(json!({ "op": "create", "ref": name, "room": room, "types": { LINE: l } }));
            ops.push(json!({ "op": "link", "reference": "invoicing:Line.invoice", "from": name, "to": invoice }));
            ops.push(json!({ "op": "link", "reference": "invoicing:Line.account", "from": name, "to": account }));
            continue;
        };
        if !old.contains(&id) || lines[..i].iter().any(|(o, _, _)| o.as_ref() == Some(&id)) {
            return Err(bad_line(i + 1, "it is not a position of this draft"));
        }
        let view = host.get(&id)?;
        let was = part(&view, LINE);
        let same = was.is_some_and(|w| {
            l.iter().all(|(k, v)| match k.as_str() {
                "position" => int(w, k) == v.as_i64(),
                "quantity" | "unitPrice" => {
                    w.get(k).and_then(|x| parse_value(x).ok()) == parse_value(v).ok()
                }
                "priceIncludesTax" => (w.get(k) == Some(&json!(true))) == (*v == true),
                _ => w.get(k).unwrap_or(&Value::Null) == v,
            })
        });
        if !same {
            ops.push(json!({ "op": "update", "id": id, "types": { LINE: l } }));
        }
        if first_end(&view, "account").as_deref() != Some(account.as_str()) {
            ops.push(json!({ "op": "unlink", "id": id, "end": "account" }));
            ops.push(json!({ "op": "link", "reference": "invoicing:Line.account", "from": id, "to": account }));
        }
    }
    let done = if ops.is_empty() {
        json!({})
    } else {
        host.order(&json!({ "ops": ops, "expectVersions": expect }))?
    };
    let id = done[&invoice].as_str().unwrap_or(&invoice);
    Ok(json!({ "id": id }))
}
