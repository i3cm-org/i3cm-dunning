//! Articles of `catalog` on invoices, and goods of `stock` to be handed out. Both modules are
//! optional: without them positions are written by hand and nothing is handed out.

use serde_json::{Map, Value, json};

use crate::money::{format_decimal, parse_value, thousandths};
use crate::{
    ACCOUNT, Host, INVOICE, LINE, end_of, error, int, local, module_room, needs, part, text,
};

/// Type that exists in a tenant only while `stock` is active there.
const HAND_OVER: &str = "stock:HandOver";

/// Is `stock` active in the tenant? A type of a module that is not active cannot be listed; a read
/// that fails does not harm the order.
pub fn stock_active(sys: &dyn Host) -> bool {
    sys.query(HAND_OVER, &json!({ "limit": 1 })).is_ok()
}

/// What the positions sell of each article, in the order they name it. Deductions hand nothing out;
/// stock counts in thousandths.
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
        let quantity = thousandths(quantity);
        if quantity <= 0 {
            continue;
        }
        match out.iter_mut().find(|(a, _)| a == article) {
            Some((_, sum)) => *sum = sum.saturating_add(quantity),
            None => out.push((article.to_string(), quantity)),
        }
    }
    out
}

/// Note at `stock` what is to be handed out for an issued invoice, or take it out at once when it
/// was handed out already. What is not there then stays open; the invoice is issued all the same.
pub fn hand_over(
    host: &dyn Host,
    invoice: &str,
    sold: &[(String, i128)],
    from: Option<&str>,
) -> Result<Value, String> {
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
    host.call("stock:handOver", &p)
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
    let quantity = needs(params, "quantity")?;
    if parse_value(&params["quantity"]).is_err() {
        return Err(error(
            "invoicing.bad_quantity",
            422,
            "the quantity is not a number",
            "Give it as text, such as \"2\" or \"0.5\".",
            json!({ "quantity": quantity }),
        ));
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
    let taxed = part(&aview, ACCOUNT).and_then(|a| text(a, "vatCategory")) == Some("S");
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
        "position": last + 1, "description": data["name"], "quantity": quantity,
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
