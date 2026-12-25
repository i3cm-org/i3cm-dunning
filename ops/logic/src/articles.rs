//! Articles of `catalog` on invoices, and goods of `stock` to be handed out. Both modules are
//! optional: without them positions are written by hand and nothing is handed out.

use serde_json::{Map, Value, json};

use crate::money::{format_decimal, parse_value, thousandths};
use crate::{
    ACCOUNT, Host, INVOICE, LINE, end_of, error, int, local, module_room, needs, part, text,
};

/// Most articles `stock` takes in one call.
const MAX_ARTICLES: usize = 200;

/// Is `stock` active in the tenant? Being installed is not enough: a call would fail then, and with
/// it the whole order.
pub fn stock_active(sys: &dyn Host) -> Result<bool, String> {
    let all = sys.modules()?;
    let mut all = all.as_array().into_iter().flatten();
    Ok(all.any(|m| m["name"] == "stock" && m["active"] == true))
}

/// What the positions sell of each article, in the order they name it, deductions taken off and
/// rounded once to the thousandths `stock` counts in.
pub fn sold(lines: &[(i64, Map<String, Value>, String)]) -> Vec<(String, i128)> {
    let mut out: Vec<(String, i128)> = vec![];
    for (_, l, _) in lines {
        let Some(article) = text(l, "article") else {
            continue;
        };
        let quantity = l
            .get("quantity")
            .and_then(|q| parse_value(q).ok())
            .unwrap_or(0);
        match out.iter_mut().find(|(a, _)| a == article) {
            Some((_, sum)) => *sum = sum.saturating_add(quantity),
            None => out.push((article.to_string(), quantity)),
        }
    }
    for (_, sum) in out.iter_mut() {
        *sum = thousandths(*sum);
    }
    out.retain(|(_, sum)| *sum > 0);
    out
}

/// The invoice cannot be issued because of its goods; `cause` is what `stock` said.
fn refused(invoice: &str, why: &str, sold: &[(String, i128)], cause: Value) -> String {
    let articles: Vec<&String> = sold.iter().map(|(a, _)| a).take(MAX_ARTICLES).collect();
    error(
        "invoicing.goods_refused",
        409,
        &format!("the goods of the invoice cannot be handed over to `stock`: {why}"),
        "Correct the articles of the positions, or how the goods are handed out, then issue it again.",
        json!({ "id": invoice, "articles": articles, "cause": cause }),
    )
}

/// Note at `stock` what is to be handed out for an issued invoice, or take it out at once when it
/// was handed out already. What is not there then stays open; the invoice is issued all the same.
pub fn hand_over(
    host: &dyn Host,
    invoice: &str,
    sold: &[(String, i128)],
    from: Option<&str>,
) -> Result<Value, String> {
    if sold.len() > MAX_ARTICLES {
        return Err(refused(
            invoice,
            "more than 200 different articles",
            sold,
            Value::Null,
        ));
    }
    let lines: Vec<Value> = sold
        .iter()
        .map(|(a, q)| json!({ "article": a, "quantity": format_decimal(*q) }))
        .collect();
    let mut p =
        json!({ "concerns": invoice, "lines": lines, "key": format!("invoicing:{invoice}") });
    if let Some(location) = from {
        p["now"] = json!(true);
        p["location"] = json!(location);
    }
    let out = host.call("stock:handOver", &p).map_err(|e| {
        let cause: Value = serde_json::from_str(&e).unwrap_or(json!(e));
        let why = cause["description"]
            .as_str()
            .unwrap_or("it refused them")
            .to_string();
        refused(invoice, &why, sold, cause)
    })?;
    // somebody used the key of this invoice before: its goods would be missing without a word
    if out["repeated"] == true {
        return Err(refused(
            invoice,
            "they were handed over before",
            sold,
            Value::Null,
        ));
    }
    Ok(out)
}

fn unfit(article: &str, reason: &str, hint: &str) -> String {
    error(
        "invoicing.article_unfit",
        409,
        &format!("the article cannot be put on the invoice: {reason}"),
        hint,
        json!({ "article": article }),
    )
}

/// Operation `addArticle` (`{id, article, quantity, account}`): a new position of a draft with text,
/// unit and today's price of an article of `catalog`. The values are copied: later changes to the
/// article do not touch the invoice.
pub fn add_article(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let article = needs(params, "article")?;
    let account = needs(params, "account")?;
    let quantity = parse_value(&params["quantity"])
        .ok()
        .filter(|q| *q > 0 && *q % 1_000_000 == 0)
        .ok_or_else(|| {
            error(
                "invoicing.bad_quantity",
                422,
                "the quantity is not a number above zero with at most six decimals",
                "Give it as text, such as \"2\" or \"0.5\".",
                json!({ "quantity": params["quantity"] }),
            )
        })?;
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
    let data = host.call("catalog:articleData", &json!({ "article": article }))?;
    if data["product"] != true || data["active"] != true {
        return Err(unfit(
            article,
            "it is not for sale",
            "Choose an active product.",
        ));
    }
    let today = host.today()?;
    let day = text(inv, "date").unwrap_or(&today);
    let price = host.call(
        "catalog:priceOf",
        &json!({ "article": article, "date": day }),
    )?;
    if price["items"].is_array() {
        return Err(unfit(
            article,
            "its parts are taxed differently",
            "Write a position per part, or give the set a tax class.",
        ));
    }
    if price["price"]["currency"] != text(inv, "currency").unwrap_or("EUR") {
        return Err(unfit(
            article,
            "its price is in another currency than the invoice",
            "Give the article a price in the currency of the invoice.",
        ));
    }
    let aview = host.get(account)?;
    let ledger = part(&aview, ACCOUNT);
    if ledger.and_then(|a| text(a, "kind")) != Some("revenue") {
        return Err(unfit(
            article,
            "the account is no revenue account",
            "Choose a revenue account.",
        ));
    }
    let taxed = ledger.and_then(|a| text(a, "vatCategory")) == Some("S");
    if price["taxClass"]
        .as_str()
        .is_some_and(|c| (c != "none") != taxed)
    {
        return Err(unfit(
            article,
            "the VAT of the revenue account does not fit its tax class",
            "Choose a revenue account with VAT for taxed articles, and one without for others.",
        ));
    }
    let mut last = 0;
    for l in end_of(host, &view, id, "lines")? {
        last = last.max(
            part(&host.get(&l)?, LINE)
                .and_then(|p| int(p, "position"))
                .unwrap_or(0),
        );
    }
    let name = local("article", &format!("{id}_{last}"));
    let mut values = json!({
        "position": last + 1, "description": data["name"], "quantity": format_decimal(quantity),
        "unitPrice": price["price"]["amount"], "priceIncludesTax": price["includesTax"] == true,
        "article": article,
    });
    if let Some(unit) = data["unit"].as_str() {
        values["unit"] = json!(unit);
    }
    let done = host.order(&json!([
        { "op": "create", "ref": name, "room": module_room(host)?, "types": { LINE: values } },
        { "op": "link", "reference": "invoicing:Line.invoice", "from": name, "to": id },
        { "op": "link", "reference": "invoicing:Line.account", "from": name, "to": account },
    ]))?;
    Ok(json!({ "id": done[&name], "position": last + 1 }))
}
