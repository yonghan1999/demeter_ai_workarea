use super::{App, RouteId, input, output};
use crate::{
    error::{Error, Result},
    identity::Actor,
    ocr::{self, Upload},
};
use axum::{
    Extension, Json,
    extract::{FromRequest, Multipart, Query, Request, State},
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
    if !content.starts_with("multipart/form-data") {
        return Err(Error::MediaType(content.to_owned()));
    }
    let Query(mut q) =
        Query::<HashMap<String, String>>::try_from_uri(req.uri()).map_err(|_| Error::Malformed)?;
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

pub async fn get(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    path: RouteId,
) -> Result<Json<Value>> {
    Ok(Json(
        ocr::get(&app.pool, &actor, task_id(path, "get")?)
            .await?
            .response(false),
    ))
}

pub async fn list(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result<Json<Value>> {
    let Query(mut q) =
        Query::<HashMap<String, String>>::try_from_uri(req.uri()).map_err(|_| Error::Malformed)?;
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
        tasks.iter().map(|task| task.response(true)).collect(),
    ))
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
