use super::{Failure, MODEL, Recognition};
use crate::billing::Money;
use serde_json::{Number, Value, json};

fn text(v: &Value, max: usize) -> Result<Option<&str>, Failure> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or(Failure::Invalid)?.trim();
    if s.contains('\0') || s.encode_utf16().count() > max {
        return Err(Failure::Invalid);
    }
    Ok((!s.is_empty()).then_some(s))
}

// Validate the entire lexeme before removing a currency prefix, thousands
// separators or insignificant zeroes. Never guess how to repair a price.
fn amount(v: &Value) -> Option<Number> {
    let literal;
    let raw = match v {
        Value::String(s) => s
            .trim()
            .strip_prefix(['¥', '￥'])
            .unwrap_or(s.trim())
            .trim_start(),
        Value::Number(n) => {
            literal = n.to_string();
            &literal
        }
        _ => return None,
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let (whole, fraction) = match raw.split_once('.') {
        Some((whole, fraction)) if digits(fraction) => (whole, fraction.trim_end_matches('0')),
        Some(_) => return None,
        None => (raw, ""),
    };
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if !digits(first)
        || (whole.contains(',') && first.len() > 3)
        || !groups.all(|s| s.len() == 3 && digits(s))
        || fraction.len() > 2
    {
        return None;
    }
    let mut decimal = whole.replace(',', "");
    if !fraction.is_empty() {
        decimal.push('.');
        decimal.push_str(fraction);
    }
    Money::yuan(&decimal).ok().map(Money::number)
}

fn confidence(v: &Value) -> Option<Number> {
    let n = match v {
        Value::Number(n) => n.clone(),
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    n.as_f64().filter(|s| (0.0..=1.0).contains(s)).map(|_| n)
}

pub(super) fn response(response: Value, id: &str) -> Recognition {
    let choice = &response["choices"][0];
    let content = choice["message"]["content"]
        .as_str()
        .ok_or(Failure::Invalid)?
        .trim();
    let raw = if let Some(body) = content.strip_prefix("```") {
        let (header, rest) = body.split_once('\n').ok_or(Failure::Invalid)?;
        if !header.trim().is_empty() && !header.trim().eq_ignore_ascii_case("json") {
            return Err(Failure::Invalid);
        }
        rest.strip_suffix("```").ok_or(Failure::Invalid)?
    } else {
        content
    };
    let obj: Value = serde_json::from_str(raw).map_err(|_| Failure::Invalid)?;
    let rows = obj["bills"].as_array().ok_or(Failure::Invalid)?;
    if rows.len() > 100 {
        return Err(Failure::Invalid);
    }
    let incomplete = match &choice["finish_reason"] {
        Value::Null => false,
        reason if reason == "stop" => false,
        reason if reason == "length" => true,
        _ => return Err(Failure::Invalid),
    };
    let bills = rows
        .iter()
        .enumerate()
        .map(|(i, v)| candidate(v, id, i + 1, incomplete))
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = json!({"provider":MODEL,"bills":bills});
    if incomplete {
        result["incomplete"] = json!(true)
    }
    // A written page total is a cross-check, never another bill or an
    // instruction to fill missing prices. Leave it absent when ambiguous.
    if let Some(n) = amount(&obj["paperTotal"]) {
        result["paperTotal"] = Value::Number(n);
    }
    if let Some(count @ 1..=9999) = obj["paperCount"].as_u64() {
        result["paperCount"] = json!(count);
    }
    if let Some(request) = text(&response["id"], 160)? {
        result["providerRequestId"] = json!(request)
    }
    if result.to_string().len() > 1_048_576 {
        return Err(Failure::Invalid);
    }
    Ok(result)
}

fn candidate(v: &Value, id: &str, index: usize, incomplete: bool) -> Recognition {
    if !v.is_object() {
        return Err(Failure::Invalid);
    }
    // A handwritten freight amount cannot authorize a receipt. Retain the
    // original slot even when a field is unreadable, for deterministic replay.
    let external = text(&v["externalId"], 160)
        .ok()
        .flatten()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{id}-{index}"));
    let mut row = json!({"status":"unpaid","externalId":external,"fieldConfidences":{}});
    for (name, max) in [
        ("code", 64),
        ("shipper", 120),
        ("vehicleCargo", 120),
        ("from", 64),
        ("to", 64),
    ] {
        if let Ok(Some(s)) = text(&v[name], max) {
            row[name] = json!(s)
        }
    }
    if let Some(s) = v["date"].as_str().map(str::trim)
        && let Ok(date) = s.parse::<chrono::NaiveDate>()
        && s.len() == 10
        && date.to_string() == s
        && !s.starts_with("0000")
    {
        row["date"] = json!(date);
    }
    if let Some(n) = amount(&v["amount"]) {
        row["amount"] = Value::Number(n)
    }
    let fields = &v["fieldConfidences"];
    if !fields.is_null() && !fields.as_object().is_some_and(|f| f.len() <= 50) {
        return Err(Failure::Invalid);
    }
    let mut score = confidence(&v["confidence"]);
    let mut uncertain = incomplete || score.is_none();
    for name in ["shipper", "vehicleCargo", "date", "from", "to", "amount"] {
        uncertain |= row[name].is_null();
        if let Some(n) = confidence(&fields[name]) {
            if score.as_ref().is_none_or(|s| s.as_f64() > n.as_f64()) {
                score = Some(n.clone());
            }
            row["fieldConfidences"][name] = Value::Number(n)
        } else {
            uncertain = true;
        }
    }
    if uncertain && score.as_ref().is_none_or(|s| s.as_f64() > Some(0.60)) {
        score = Number::from_f64(0.60)
    }
    if let Some(n) = score {
        row["confidence"] = Value::Number(n)
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prices_are_validated_before_normalization() {
        for (raw, expected) in [
            ("¥1,234.500", "1234.50"),
            ("0.01", "0.01"),
            ("￥ 99,999,999.99", "99999999.99"),
        ] {
            assert_eq!(amount(&json!(raw)).unwrap().to_string(), expected)
        }
        for bad in [
            "30..00",
            "1,2",
            "1,23,456",
            "1.005",
            "-30",
            "0",
            "30.",
            "1¥2",
            "1e2",
            "100000000",
            "3,600.0,1",
        ] {
            assert!(amount(&json!(bad)).is_none(), "{bad}");
        }
        assert_eq!(Failure::http(429), Failure::Quota);
        assert_eq!(Failure::http(503), Failure::Retry);
        assert_eq!(Failure::http(415), Failure::Input);
    }
    #[test]
    fn written_totals_are_only_advisory() {
        let reply = |total: Value, count: Value| {
            let page = json!({"paperTotal":total,"paperCount":count,"bills":[{"shipper":"A"}]});
            response(
                json!({"choices":[{"message":{"content":page.to_string()}}]}),
                "task",
            )
            .unwrap()
        };
        let page = reply(json!("￥1,234.50"), json!(3));
        assert_eq!(page["paperCount"], 3);
        assert_eq!(page["paperTotal"].to_string(), "1234.50");
        assert_eq!(page["bills"].as_array().unwrap().len(), 1);
        assert!(page["bills"][0]["amount"].is_null());
        let other = reply(json!("1,2"), json!(-1));
        assert!(other.get("paperTotal").is_none() && other.get("paperCount").is_none());
    }

    fn parse(bills: Value, reason: &str) -> Recognition {
        let content = format!("```JSON\n{}\n```", json!({"bills":bills}));
        response(
            json!({"choices":[{"finish_reason":reason,"message":{"content":content}}]}),
            "id",
        )
    }
    #[test]
    fn damaged_fields_keep_their_slot_and_cannot_authorize_payment() {
        let result=parse(json!([
            {"date":"2026-02-29","amount":"30..00","confidence":0.99,"status":"PAID"},
            {"date":"2025-1-2","amount":"¥1,234.50","confidence":0.97,"fieldConfidences":{"amount":0.12},"status":"partially_paid"},
            {"date":"2024-02-29","confidence":"","amount":0.29}]),"stop").unwrap();
        let rows = &result["bills"];
        assert_eq!(rows[0]["status"], "unpaid");
        assert!(rows[0]["date"].is_null() && rows[0]["amount"].is_null());
        assert_eq!(rows[0]["confidence"], 0.6);
        assert_eq!(rows[1]["externalId"], "id-2");
        assert!(rows[1]["date"].is_null());
        assert_eq!(rows[1]["amount"].to_string(), "1234.50");
        assert_eq!(rows[1]["confidence"], 0.12);
        assert_eq!(rows[1]["status"], "unpaid");
        assert_eq!(rows[2]["amount"].to_string(), "0.29");
        assert_eq!(rows[2]["date"], "2024-02-29");
        assert!(parse(json!([null]), "stop").is_err());
    }
    #[test]
    fn incomplete_page_or_missing_scores_prevent_preselection() {
        let mut example: Value =
            serde_json::from_str(include_str!("../../../tests/candidates.json")).unwrap();
        let bills = &mut example["bills"];
        let cut = parse(bills.clone(), "length").unwrap();
        assert_eq!(cut["incomplete"], true);
        assert_eq!(cut["bills"][0]["confidence"], 0.60);
        bills[0]["fieldConfidences"] = json!({});
        let result = parse(bills.clone(), "stop").unwrap();
        assert_eq!(result["bills"][0]["confidence"], 0.60);
        assert_eq!(result["bills"][1]["confidence"], 0.92);
    }
}
