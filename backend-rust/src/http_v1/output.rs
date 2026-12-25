use crate::{
    billing::{Bill, Outcome, Page, Payment},
    error::Result,
};
use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

fn omit_null(mut value: Value) -> Value {
    if let Some(map) = value.as_object_mut() {
        map.retain(|_, v| !v.is_null());
    }
    value
}

pub fn bill(b: &Bill) -> Result<Value> {
    let (status, text) = b.status();
    Ok(omit_null(json!({
        "id":b.id,"currency":"CNY","code":b.code,"shipper":b.shipper,"vehicleCargo":b.vehicle_cargo,
        "date":b.transport_date,"from":b.origin,"to":b.destination,"amount":b.amount_cents.number(),
        "paidAmount":b.paid.number(),"outstandingAmount":b.outstanding()?.number(),"status":status,
        "statusText":text,"amountLabel":"账单金额","dueDate":b.due_date,"tags":b.tags,
        "version":b.version,"createdAt":b.created_at,"updatedAt":b.updated_at
    })))
}

pub fn payment(p: &Payment, b: &Bill) -> Result<Value> {
    Ok(omit_null(json!({
        "id":p.id,"billId":p.bill_id,"currency":"CNY","amount":p.amount_cents.number(),
        "method":p.method,"paidAt":p.paid_at,"referenceNo":p.reference_no,"note":p.note,
        "status":if p.reversed_at.is_some() {"reversed"} else {"active"},
        "reversedAt":p.reversed_at,"reversalReason":p.reason,"createdAt":p.created_at,
        "billPaidAmount":b.paid.number(),"billOutstandingAmount":b.outstanding()?.number(),"billStatus":b.status().0
    })))
}

pub fn page(page: Page, total: i64, content: Vec<Value>) -> Json<Value> {
    let size = i64::from(page.size);
    let pages = (total + size - 1) / size;
    Json(
        json!({"page":page.index,"size":size,"totalElements":total,"totalPages":pages,
        "first":page.index==0,"last":i64::from(page.index)+1>=pages,"content":content}),
    )
}

pub fn detail(b: &Bill) -> Result<Response> {
    let mut res = Json(bill(b)?).into_response();
    res.headers_mut()
        .insert(header::ETAG, format!("\"{}\"", b.version).parse().unwrap());
    Ok(res)
}

pub fn outcome(result: Outcome, created: bool) -> Result<Response> {
    let (b, p) = match &result {
        Outcome::Deleted(ids) => {
            return Ok(Json(json!({"ok":true,"count":ids.len(),"ids":ids})).into_response());
        }
        Outcome::Saved(b, p) => (b, p),
    };
    let (mut response, location) = match p {
        Some(p) => (
            Json(payment(p, b)?).into_response(),
            format!("/api/v1/bills/{}/payments/{}", b.id, p.id),
        ),
        None => (detail(b)?, format!("/api/v1/bills/{}", b.id)),
    };
    if created {
        *response.status_mut() = StatusCode::CREATED;
        response
            .headers_mut()
            .insert(header::LOCATION, location.parse().unwrap());
    }
    Ok(response)
}
