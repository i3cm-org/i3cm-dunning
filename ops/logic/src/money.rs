//! Exact amounts of money: decimal strings as fixed-point integers, never floating point.

use serde_json::Value;

/// Decimal places kept; amounts with more are refused.
pub const SCALE: u32 = 12;

/// Parse a decimal string (`"12.50"`, `"-3"`, `"0.125"`) into units of 10^-SCALE.
pub fn parse_decimal(s: &str) -> Result<i128, String> {
    let s = s.trim();
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if int.is_empty() && frac.is_empty() {
        return Err(format!("not a number: {s:?}"));
    }
    if !int.chars().all(|c| c.is_ascii_digit()) || !frac.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("not a number: {s:?}"));
    }
    if frac.len() > SCALE as usize {
        return Err(format!("more than {SCALE} decimal places: {s:?}"));
    }
    if int.len() > 24 {
        return Err(format!("too large: {s:?}"));
    }
    let int: i128 = if int.is_empty() {
        0
    } else {
        int.parse().map_err(|_| format!("not a number: {s:?}"))?
    };
    let mut f: i128 = if frac.is_empty() {
        0
    } else {
        frac.parse().map_err(|_| format!("not a number: {s:?}"))?
    };
    f *= 10i128.pow(SCALE - frac.len() as u32);
    let v = int * 10i128.pow(SCALE) + f;
    Ok(if neg { -v } else { v })
}

/// Format units of 10^-SCALE as a decimal string without trailing zeros (at least two places).
pub fn format_decimal(v: i128) -> String {
    let neg = v < 0;
    let a = v.unsigned_abs();
    let unit = 10u128.pow(SCALE);
    let mut frac = format!("{:0width$}", a % unit, width = SCALE as usize);
    while frac.len() > 2 && frac.ends_with('0') {
        frac.pop();
    }
    format!("{}{}.{}", if neg { "-" } else { "" }, a / unit, frac)
}

/// One cent in units of 10^-SCALE.
pub const CENT: i128 = 10i128.pow(SCALE - 2);

/// `n / d` rounded half away from zero (`d > 0`).
fn div_round(n: i128, d: i128) -> i128 {
    let (q, r) = (n / d, n % d);
    if r.abs() * 2 >= d { q + n.signum() } else { q }
}

/// Round units of 10^-SCALE to whole cents, half away from zero.
pub fn round_cents(v: i128) -> i128 {
    div_round(v, CENT) * CENT
}

/// Round units of 10^-SCALE to thousandths, half away from zero.
pub fn thousandths(v: i128) -> i128 {
    let unit = 10i128.pow(SCALE - 3);
    div_round(v, unit) * unit
}

/// VAT on `base` at `rate` percent (both in units of 10^-SCALE), rounded once from the exact product
/// to whole cents, half away from zero. `None` if the product does not fit.
pub fn vat(base: i128, rate: i128) -> Option<i128> {
    let exact = base.checked_mul(rate)?; // units of 10^-2·SCALE
    let per_cent = 10i128.pow(SCALE).checked_mul(100)?.checked_mul(CENT)?;
    Some(div_round(exact, per_cent) * CENT)
}

/// Money as the kernel writes it: `{"amount", "currency"}`.
pub fn money(v: i128, currency: &str) -> Value {
    serde_json::json!({ "amount": format_decimal(v), "currency": currency })
}

/// Amount and currency of a `Money` value.
pub fn parse_money(m: &Value) -> Result<(i128, String), String> {
    let currency = m["currency"]
        .as_str()
        .filter(|c| !c.is_empty())
        .ok_or("no currency")?
        .to_string();
    let value = match &m["amount"] {
        Value::String(s) => parse_decimal(s)?,
        Value::Number(n) => parse_decimal(&n.to_string())?,
        _ => return Err("no amount".into()),
    };
    Ok((value, currency))
}

/// A decimal attribute (string or number).
pub fn parse_value(v: &Value) -> Result<i128, String> {
    match v {
        Value::String(s) => parse_decimal(s),
        Value::Number(n) => parse_decimal(&n.to_string()),
        _ => Err("not a number".into()),
    }
}

/// `quantity * price` (units of 10^-SCALE) rounded to whole cents. `None` if it does not fit.
pub fn times(quantity: i128, price: i128) -> Option<i128> {
    let exact = quantity.checked_mul(price)?; // units of 10^-2·SCALE
    Some(div_round(exact, 10i128.pow(SCALE).checked_mul(CENT)?) * CENT)
}

/// VAT contained in `gross` at `rate` percent (both in units of 10^-SCALE), rounded once to whole
/// cents, half away from zero. `None` if it does not fit.
pub fn vat_within(gross: i128, rate: i128) -> Option<i128> {
    let whole = 10i128.pow(SCALE).checked_mul(100)?.checked_add(rate)?;
    Some(div_round(gross.checked_mul(rate)?, whole.checked_mul(CENT)?) * CENT)
}
