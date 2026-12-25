use axum::{
    extract::Request,
    http::{HeaderMap, Uri},
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use std::collections::{BTreeSet, HashMap};

use crate::{
    billing::{Fields, Money, Page, Receipt, Sort},
    error::{Error, Result, Violation},
};

pub fn header<'a>(headers: &'a HeaderMap, name: &'static str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

pub fn key(headers: &HeaderMap, method: &str) -> Result<String> {
    let raw = header(headers, "idempotency-key").ok_or(Error::Missing("Idempotency-Key"))?;
    if headers.get_all("idempotency-key").iter().count() != 1 {
        return Err(Error::Malformed);
    }
    let create = method == "createBill";
    let method = if create { "create" } else { method };
    if raw.len() > 128 {
        return Err(param(
            format!("{method}.idempotencyKey"),
            "size must be between 0 and 128",
        ));
    }
    let key = raw.trim();
    if key.is_empty() {
        if !create {
            return Err(param(
                format!("{method}.idempotencyKey"),
                "must not be blank",
            ));
        }
        return Err(Error::rule("Idempotency-Key 请求头不能为空"));
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._~:-".contains(&b))
    {
        return Err(Error::rule(
            "Idempotency-Key 只能包含字母、数字及 . _ ~ : - 字符，长度不能超过 128 个字符",
        ));
    }
    Ok(key.to_owned())
}

pub fn version(headers: &HeaderMap) -> Result<i64> {
    if headers.get_all("if-match").iter().count() > 1 {
        return Err(Error::rule("If-Match 必须是有效的资源版本"));
    }
    let value = header(headers, "if-match")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(Error::Precondition)?;
    let value = value.strip_prefix("W/").unwrap_or(value).trim();
    let value = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value);
    value
        .parse::<i64>()
        .ok()
        .filter(|n| *n >= 0)
        .ok_or_else(|| Error::rule("If-Match 必须是有效的资源版本"))
}

pub(super) fn param(field: String, message: &str) -> Error {
    Error::Parameters(vec![Violation {
        field,
        message: message.to_owned(),
    }])
}

pub fn id(raw: &str, name: &str) -> Result<i64> {
    let id = raw
        .parse::<i64>()
        .map_err(|_| Error::conversion(name, raw))?;
    if id <= 0 {
        return Err(param(name.to_owned(), "must be greater than 0"));
    }
    Ok(id)
}

pub fn page(uri: &Uri, payments: bool) -> Result<(Page, Sort, crate::billing::Filters)> {
    let mut q = super::bills::params(uri);
    let page = pagination(&mut q, if payments { 20 } else { 50 })?;
    let sort = if payments { None } else { q.remove("sort") };
    let filters = if payments {
        Default::default()
    } else {
        super::bills::filters(&mut q)?
    };
    if !q.is_empty() {
        return Err(Error::rule("暂不支持该筛选条件"));
    }
    Ok((
        page,
        Sort::parse(
            sort.as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or("date,desc"),
        )?,
        filters,
    ))
}

pub async fn body<T: DeserializeOwned>(req: Request) -> Result<T> {
    let mime = header(req.headers(), "content-type")
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime != "application/json" && !(mime.starts_with("application/") && mime.ends_with("+json"))
    {
        let supplied = header(req.headers(), "content-type").unwrap_or("application/octet-stream");
        let kind = if supplied.to_ascii_lowercase().contains("charset=") {
            supplied.to_owned()
        } else {
            format!("{supplied};charset=UTF-8")
        };
        return Err(Error::MediaType(kind));
    }
    let bytes = axum::body::to_bytes(req.into_body(), super::MAX_BODY)
        .await
        .map_err(|_| Error::BodyLimit)?;
    serde_json::from_slice(&bytes).map_err(|_| Error::Malformed)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
    pub code: Option<String>,
    pub display_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bill {
    shipper: Option<String>,
    vehicle_cargo: Option<String>,
    #[serde(default, deserialize_with = "optional_date")]
    date: Option<NaiveDate>,
    from: Option<String>,
    to: Option<String>,
    amount: Option<Box<RawValue>>,
    status: Option<String>,
    #[serde(default, deserialize_with = "optional_date")]
    due_date: Option<NaiveDate>,
    tags: Option<BTreeSet<Option<String>>>,
}

pub(super) fn iso_date(raw: &str) -> Option<NaiveDate> {
    // Chrono also accepts unpadded or space-separated components.
    let date = raw.parse::<NaiveDate>().ok()?;
    (raw.len() == 10 && date.to_string() == raw).then_some(date)
}

fn optional_date<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<NaiveDate>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|raw| iso_date(&raw).ok_or_else(|| serde::de::Error::custom("expected YYYY-MM-DD")))
        .transpose()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pay {
    amount: Option<Box<RawValue>>,
    method: Option<String>,
    paid_at: Option<DateTime<Utc>>,
    reference_no: Option<String>,
    note: Option<String>,
}

#[derive(Deserialize)]
pub struct Reversal {
    reason: Option<String>,
}

pub(super) fn text(value: Option<String>, max: usize) -> Result<Option<String>> {
    if value
        .as_ref()
        .is_some_and(|s| s.encode_utf16().count() > max || s.contains('\0'))
    {
        return Err(Error::Invalid);
    }
    Ok(value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()))
}

pub(super) fn required(value: Option<String>, max: usize) -> Result<String> {
    text(value, max)?.ok_or(Error::Invalid)
}

fn amount(raw: Option<Box<RawValue>>) -> Result<Money> {
    let raw = raw.ok_or(Error::Invalid)?;
    if raw.get().starts_with('"') {
        let text = serde_json::from_str::<String>(raw.get()).map_err(|_| Error::Malformed)?;
        if text.trim().is_empty() {
            return Err(Error::Invalid);
        }
        return Money::yuan(&text);
    }
    Money::yuan(raw.get())
}

fn choice(raw: Option<String>, allowed: &[&str]) -> Result<String> {
    let value = raw.ok_or(Error::Invalid)?.trim().to_ascii_lowercase();
    if !allowed.contains(&value.as_str()) {
        return Err(Error::Malformed);
    }
    Ok(value)
}

impl Bill {
    pub fn normalize(self) -> Result<Fields> {
        // Validate the submitted set before trimming, then canonicalize for replay.
        let submitted = self.tags.unwrap_or_default();
        if submitted.len() > 10 {
            return Err(Error::Invalid);
        }
        let tags = submitted
            .into_iter()
            .map(|t| required(t, 40))
            .collect::<Result<_>>()?;
        Ok(Fields {
            shipper: required(self.shipper, 120)?,
            vehicle_cargo: text(self.vehicle_cargo, 120)?,
            date: self.date.ok_or(Error::Invalid)?,
            from: required(self.from, 64)?,
            to: required(self.to, 64)?,
            amount: amount(self.amount)?,
            status: choice(self.status, &["paid", "partially_paid", "unpaid"])?,
            due_date: self.due_date,
            tags,
        })
    }
}

impl Pay {
    pub fn normalize(self) -> Result<Receipt> {
        Ok(Receipt {
            amount: amount(self.amount)?,
            method: choice(
                self.method,
                &["cash", "bank_transfer", "wechat", "alipay", "other"],
            )?,
            reference_no: text(self.reference_no, 120)?,
            note: text(self.note, 240)?,
            paid_at: self.paid_at,
        })
    }
}

impl Reversal {
    pub fn reason(self) -> Result<String> {
        required(self.reason, 240)
    }
}

pub fn pagination(q: &mut HashMap<String, String>, default_size: i32) -> Result<Page> {
    let mut int = |name: &str, default: i32| match q.remove(name) {
        Some(v) if !v.is_empty() => v.parse().map_err(|_| Error::conversion(name, &v)),
        _ => Ok(default),
    };
    let index = int("page", 0)?;
    let size = int("size", default_size)?;
    let mut errors = Vec::new();
    for (field, n, min, max) in [("list.page", index, 0, 10000), ("list.size", size, 1, 100)] {
        let message = if n < min {
            format!("must be greater than or equal to {min}")
        } else if n > max {
            format!("must be less than or equal to {max}")
        } else {
            continue;
        };
        errors.push(Violation {
            field: field.into(),
            message,
        });
    }
    if !errors.is_empty() {
        return Err(Error::Parameters(errors));
    }
    Ok(Page { index, size })
}
