use super::{App, RouteId, input, limit::Subject, output};
use crate::{
    error::{Error, Result},
    identity::Actor,
    ocr::{self, Upload},
};
use axum::{
    Extension, Json,
    extract::{FromRequest, Multipart, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::Value;
use std::collections::HashMap;

fn task_id(path: RouteId, method: &str) -> Result<String> {
    let id = path.map_err(|_| Error::Malformed)?.0;
    let pattern = "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";
    if id.len() != 36 || uuid::Uuid::parse_str(&id).is_err() {
        return Err(input::param(
            format!("{method}.id"),
            &format!("must match \"{pattern}\""),
        ));
    }
    Ok(id)
}

pub async fn create(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Response> {
    let key = input::key(req.headers(), "create")?;
    let content = input::header(req.headers(), "content-type").unwrap_or_default();
    if !content
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return Err(Error::MediaType(content.to_owned()));
    }
    let mut q = super::bills::params(req.uri());
    let mut hint = q.remove("recognitionHint");
    let mut image = None;
    let mut form = Multipart::from_request(req, &())
        .await
        .map_err(|_| Error::Malformed)?;
    while let Some(field) = form.next_field().await.map_err(|_| Error::Malformed)? {
        match field.name() {
            Some("image") if image.is_none() => {
                let name = field.file_name().unwrap_or_default().to_owned();
                let mime = field.content_type().unwrap_or_default().to_owned();
                let bytes = field.bytes().await.map_err(|_| Error::Malformed)?.to_vec();
                image = Some(Upload {
                    bytes,
                    name,
                    mime,
                    hint: String::new(),
                });
            }
            Some("recognitionHint") if hint.is_none() => {
                hint = Some(field.text().await.map_err(|_| Error::Malformed)?)
            }
            Some("image" | "recognitionHint") => return Err(Error::Invalid),
            _ if field.file_name().is_none() => continue,
            _ => return Err(Error::Invalid),
        }
    }
    let mut upload =
        image.ok_or_else(|| Error::Conversion("Required part 'image' is not present.".into()))?;
    upload.hint = hint.unwrap_or_default();
    if upload.hint.encode_utf16().count() > 500 {
        return Err(input::param(
            "create.recognitionHint".into(),
            "size must be between 0 and 500",
        ));
    }
    let task = ocr::enqueue(&app.pool, &app.storage, &actor, key, upload)
        .await?
        .response(false);
    let location = format!(
        "/api/v1/ocr/tasks/{}",
        task["id"].as_str().ok_or(Error::Internal)?
    );
    Ok((StatusCode::ACCEPTED, [("location", location)], Json(task)).into_response())
}

fn review(q: &mut HashMap<String, String>) -> Result<bool> {
    match q.remove("review").as_deref() {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(value) => Err(Error::conversion("review", value)),
    }
}

pub async fn get(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Json<Value>> {
    let review = review(&mut super::bills::params(req.uri()))?;
    let task = ocr::get(&app.pool, &actor, task_id(path, "get")?).await?;
    let mut values = ocr::review::responses(&app.pool, &actor, &[task], false, review).await?;
    Ok(Json(values.pop().ok_or(Error::Internal)?))
}

pub async fn original(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
) -> Result<Response> {
    let _permit = app.uploads.try_acquire().map_err(|_| Error::Limited(1))?;
    let (mime, bytes) =
        ocr::review::original(&app.pool, &app.storage, &actor, task_id(path, "get")?).await?;
    Ok(([("content-type", mime)], bytes).into_response())
}

pub async fn list(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Json<Value>> {
    let mut q = super::bills::params(req.uri());
    let review = review(&mut q)?;
    let page = input::pagination(&mut q, 20)?;
    let status = q
        .remove("status")
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s != s.to_ascii_uppercase() {
                return Err(Error::conversion("status", &s));
            }
            let status = s.to_ascii_lowercase();
            match status.as_str() {
                "pending" | "processing" | "retrying" | "succeeded" | "failed" => Ok(status),
                _ => Err(Error::conversion("status", &s)),
            }
        })
        .transpose()?;
    if !q.is_empty() {
        return Err(Error::rule("暂不支持该筛选条件"));
    }
    let (tasks, total) = ocr::list(&app.pool, &actor, page, status).await?;
    Ok(output::page(
        page,
        total,
        ocr::review::responses(&app.pool, &actor, &tasks, true, review).await?,
    ))
}

pub async fn assist(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Json<ocr::assist::Suggestion>> {
    app.limits
        .check(Subject::Assist(actor.user.tenant_id.clone(), actor.user.id))?;
    let id = task_id(path, "assist")?;
    let input = input::body(req).await?;
    let _permit = app
        .suggestions
        .try_acquire()
        .map_err(|_| Error::Limited(1))?;
    let provider = app
        .assistant
        .as_deref()
        .ok_or(Error::OcrAssist("OCR_ASSIST_UNAVAILABLE"))?;
    ocr::assist::suggest(&app.pool, &actor, id, input, provider)
        .await
        .map(Json)
}

pub async fn retry(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
    req: Request,
) -> Result<Json<Value>> {
    let id = task_id(path, "retry")?;
    let key = input::key(req.headers(), "retry")?;
    Ok(Json(
        ocr::retry(&app.pool, &app.storage, &actor, key, id)
            .await?
            .response(false),
    ))
}
