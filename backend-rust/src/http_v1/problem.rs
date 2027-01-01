use crate::error::Error;
use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

// The outer layer attaches the URI and request id, including to middleware failures.
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut response = StatusCode::INTERNAL_SERVER_ERROR.into_response();
        response.extensions_mut().insert(self);
        response
    }
}

pub fn problem(error: Error, path: &str, id: &str) -> Response {
    use Error::*;
    let (status, code, detail): (u16, &str, String) = match &error {
        // Spring MVC handles these before ApiExceptionHandler. Its RFC 9457
        // response omits extension fields, but X-Request-Id is still required.
        Invalid => (400, "", "Invalid request content.".into()),
        Conversion(detail) => (400, "", detail.clone()),
        Malformed => (400, "", "Failed to read request".into()),
        MissingKeyword => (
            400,
            "",
            "Required parameter 'keyword' is not present.".into(),
        ),
        Missing(name) => (400, "", format!("Required header '{name}' is not present.")),
        Method(method) => (405, "", format!("Method '{method}' is not supported.")),
        MediaType(mime) => (415, "", format!("Content-Type '{mime}' is not supported.")),
        NotAcceptable => (
            406,
            "",
            "Acceptable representations: [application/json, application/*+json, application/yaml]."
                .into(),
        ),
        Parameters(_) => (
            400,
            "VALIDATION_FAILED",
            "One or more request parameters are invalid".into(),
        ),
        BodyLimit => (
            413,
            "PAYLOAD_TOO_LARGE",
            "The request body exceeds the configured size limit".into(),
        ),
        Precondition => (
            428,
            "PRECONDITION_REQUIRED",
            "If-Match 请求头不能为空".into(),
        ),
        Rule(s) => (400, "BUSINESS_RULE_VIOLATION", s.clone()),
        Unauthorized(s) => (401, "UNAUTHORIZED", s.to_string()),
        WechatRejected(n) => (
            401,
            "WECHAT_LOGIN_REJECTED",
            format!("WeChat rejected the login code ({n})"),
        ),
        Wechat(code, detail) => (502, *code, detail.to_string()),
        OcrAssist(code) => (503, *code, "OCR review assistance is unavailable".into()),
        NotFound(s) => (404, "RESOURCE_NOT_FOUND", s.clone()),
        Conflict(s) => (409, "RESOURCE_CONFLICT", s.to_string()),
        Contention => (
            409,
            "CONCURRENT_OPERATION",
            "Another operation is changing the same data; retry with the same Idempotency-Key"
                .into(),
        ),
        DataConflict => (
            409,
            "DATA_CONFLICT",
            "The request conflicts with existing data".into(),
        ),
        UploadTimeout => (408, "UPLOAD_TIMEOUT", "图片上传超时，请重试".into()),
        OcrStorage => (
            503,
            "OCR_STORAGE_UNAVAILABLE",
            "OCR document storage is unavailable".into(),
        ),
        Timeout => (
            503,
            "DATABASE_TIMEOUT",
            "The database operation timed out; retry later".into(),
        ),
        Limited(_) => (
            429,
            "RATE_LIMIT_EXCEEDED",
            "Too many requests; retry later".into(),
        ),
        Internal => (
            500,
            "INTERNAL_ERROR",
            "The server could not complete the request".into(),
        ),
    };
    let status = StatusCode::from_u16(status).unwrap();
    let title = match status.as_u16() {
        413 => "Payload Too Large",
        _ => status.canonical_reason().unwrap_or("Error"),
    };
    let mut value = json!({"type":"about:blank","title":title,"status":status.as_u16(),
        "detail":detail,"instance":path});
    if !code.is_empty() {
        value["type"] = json!(format!(
            "urn:demeter:error:{}",
            code.to_lowercase().replace('_', "-")
        ));
        value["code"] = json!(code);
        value["requestId"] = json!(id);
    }
    if let Parameters(errors) = &error {
        value["errors"] = json!(errors);
    }
    let mut response = (status, Json(value)).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/problem+json".parse().unwrap(),
    );
    if let Limited(seconds) = error {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds.into());
    }
    response
}
