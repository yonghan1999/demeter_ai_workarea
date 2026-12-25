use super::{App, RouteId, input, parse_id, save};
use crate::{
    billing::{Command, Deletion, Filters, search},
    error::{Error, Result},
    identity::{self, Actor},
};
use axum::{
    Extension, Json,
    extract::{Request, State},
    http::Uri,
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

type Params = HashMap<String, String>;
pub(super) fn params(uri: &Uri) -> Params {
    // Spring binds the first value to a typed scalar, but converts repeated
    // String parameters to comma-separated text in their original order.
    let mut params = Params::new();
    for (name, raw) in form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        let name = name.into_owned();
        match name.as_str() {
            "page" | "size" | "limit" => {
                params
                    .entry(name)
                    .or_insert_with(|| raw.trim_ascii().to_owned());
            }
            "status" | "startDate" | "endDate" => {
                params.entry(name).or_insert_with(|| raw.into_owned());
            }
            _ => {
                params
                    .entry(name)
                    .and_modify(|s| {
                        s.push(',');
                        s.push_str(&raw);
                    })
                    .or_insert_with(|| raw.into_owned());
            }
        }
    }
    params
}

fn short(q: &mut Params, name: &str, max: usize, method: &str) -> Result<Option<String>> {
    let raw = q.remove(name);
    if raw.as_ref().is_some_and(|s| s.encode_utf16().count() > max) {
        return Err(input::param(
            format!("{method}.{name}"),
            &format!("size must be between 0 and {max}"),
        ));
    }
    input::text(raw, max)
}

pub(super) fn filters(q: &mut Params) -> Result<Filters> {
    let mut date = |key: &str| {
        q.remove(key)
            .filter(|s| !s.is_empty())
            .map(|s| input::iso_date(&s).ok_or_else(|| Error::conversion(key, &s)))
            .transpose()
    };
    let start = date("startDate")?;
    let end = date("endDate")?;
    if matches!((start,end),(Some(a),Some(b)) if a>b) {
        return Err(Error::rule("开始日期不能晚于结束日期"));
    }
    // Java String.trim only strips characters through U+0020. In particular,
    // an ideographic space must not silently turn into an unfiltered query.
    let status = if let Some(raw) = q.remove("status") {
        let value = raw.trim_matches(|c| c <= ' ').to_ascii_lowercase();
        match value.as_str() {
            "" => None,
            "paid" | "unpaid" | "partially_paid" => Some(value),
            _ => return Err(Error::conversion("status", &raw)),
        }
    } else {
        None
    };
    Ok(Filters {
        keyword: short(q, "keyword", 120, "list")?,
        code: short(q, "code", 64, "list")?,
        shipper: short(q, "shipper", 120, "list")?,
        tag: short(q, "tag", 40, "list")?,
        start,
        end,
        status,
    })
}

fn suggestion_query(uri: &Uri, search: bool) -> Result<(String, i64)> {
    let mut q = params(uri);
    let method = if search {
        "suggestSearch"
    } else {
        "suggestShippers"
    };
    let word = q.remove("keyword");
    if search && word.is_none() {
        return Err(Error::MissingKeyword);
    }
    let word = word.unwrap_or_default();
    if (search && word.is_empty()) || word.encode_utf16().count() > 120 {
        return Err(input::param(
            format!("{method}.keyword"),
            &format!("size must be between {} and 120", u8::from(search)),
        ));
    }
    let limit = match q.remove("limit") {
        Some(s) if !s.is_empty() => s
            .parse::<i32>()
            .map_err(|_| Error::conversion("limit", &s))?,
        _ if search => 6,
        _ => 3,
    };
    if !(1..=20).contains(&limit) {
        return Err(input::param(
            format!("{method}.limit"),
            if limit < 1 {
                "must be greater than or equal to 1"
            } else {
                "must be less than or equal to 20"
            },
        ));
    }
    if search && word.trim().is_empty() {
        return Err(Error::rule("搜索关键词不能为空"));
    }
    if word.contains('\0') {
        return Err(Error::Malformed);
    }
    Ok((word.trim().to_owned(), i64::from(limit)))
}

pub async fn nickname(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Json<identity::User>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Nickname {
        display_name: Option<String>,
    }
    let name = input::body::<Nickname>(req)
        .await?
        .display_name
        .ok_or(Error::Invalid)?;
    identity::nickname(&app.pool, actor, name).await.map(Json)
}

pub async fn shippers(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Json<Vec<search::Shipper>>> {
    let (word, n) = suggestion_query(req.uri(), false)?;
    search::shippers(&app.pool, &actor, word, n).await.map(Json)
}

pub async fn suggestions(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Json<Vec<search::Suggestion>>> {
    let (word, n) = suggestion_query(req.uri(), true)?;
    search::suggestions(&app.pool, &actor, word, n)
        .await
        .map(Json)
}

pub async fn resolve(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Json<Value>> {
    #[derive(Deserialize)]
    struct Name {
        name: Option<String>,
    }
    let name = input::required(input::body::<Name>(req).await?.name, 120)?;
    let (value, exists) = search::resolve(&app.pool, &actor, name).await?;
    Ok(Json(json!({"value":value,"exists":exists})))
}

pub async fn delete(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Response> {
    let id = parse_id(path, "delete.id")?;
    let key = input::key(req.headers(), "delete")?;
    let reason = short(&mut params(req.uri()), "reason", 240, "delete")?;
    save(
        app,
        actor,
        key,
        Command::Delete(Deletion::new(vec![id], false, reason)?),
    )
    .await
}

pub async fn batch(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Response> {
    #[derive(Deserialize)]
    struct Batch {
        ids: Option<Vec<Option<i64>>>,
        reason: Option<String>,
    }
    let key = input::key(req.headers(), "deleteBatch")?;
    let data = input::body::<Batch>(req).await?;
    let ids = data
        .ids
        .unwrap_or_default()
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(Error::Invalid)?;
    save(
        app,
        actor,
        key,
        Command::Delete(Deletion::new(ids, true, input::text(data.reason, 240)?)?),
    )
    .await
}

pub async fn restore(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Response> {
    let bill = parse_id(path, "restore.id")?;
    let key = input::key(req.headers(), "restore")?;
    let reason = input::body::<input::Reversal>(req).await?.reason()?;
    save(app, actor, key, Command::Restore { bill, reason }).await
}
