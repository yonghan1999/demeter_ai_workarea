use super::{App, Params, missing, param};
use crate::{
    db,
    error::{Error, Result},
};
use askama::Template;
use serde_json::Value;
use sqlx::{Postgres, QueryBuilder};

mod data;

#[derive(Template)]
#[template(path = "login.html")]
pub(super) struct Login {
    pub csrf: String,
    pub error: bool,
}

struct Row {
    id: String,
    cells: Vec<String>,
    link: String,
    actions: Vec<Action>,
    select: bool,
    bill: String,
}
struct Action {
    title: &'static str,
    url: String,
    key: String,
}
struct Filter {
    name: &'static str,
    label: &'static str,
    value: String,
}
#[derive(Template)]
#[template(path = "admin.html")]
pub(super) struct Page {
    title: &'static str,
    url: String,
    csrf: String,
    scope: String,
    columns: Vec<&'static str>,
    rows: Vec<Row>,
    filters: Vec<Filter>,
    previous: String,
    next: String,
    total: i64,
    page: i64,
    batch: bool,
    key: String,
    related: Vec<Section>,
    cards: Vec<(&'static str, i64)>,
    operate: bool,
}
struct Section {
    title: &'static str,
    columns: Vec<&'static str>,
    rows: Vec<Row>,
}

type Labels = &'static [(&'static str, &'static str)];
struct View {
    title: &'static str,
    source: &'static str,
    columns: Labels,
    filters: Labels,
}

const BILLS:&str="SELECT id,tenant_id,code,shipper,origin,destination,vehicle_cargo,transport_date,version,tags,
    amount_cents::numeric/100 AS amount,paid_cents::numeric/100 AS paid,outstanding_cents::numeric/100 AS outstanding,status,
    CASE WHEN deleted_at IS NULL THEN 'ACTIVE' ELSE 'DELETED' END AS deletion,delete_reason,deleted_at,deleted_by,created_at,updated_at,due_date,
    concat_ws(' ',code,shipper) AS keyword FROM bill_balances";
const AUDIT: &str = "SELECT e.id,e.tenant_id,e.action,e.resource_id,e.request_id,e.created_at,
    CASE WHEN r.reason IS NOT NULL AND NOT (e.details ? 'reason')
         THEN e.details || jsonb_build_object('reason',r.reason) ELSE e.details END AS details,
    CASE WHEN e.details->>'actor'='worker' THEN 'worker'
         WHEN e.user_id IS NOT NULL THEN concat('user #',e.user_id) ELSE e.actor_kind END AS actor,
    CASE WHEN e.action IN ('BILL_DELETED','BILLS_BATCH_DELETED','ADMIN_BILLS_BATCH_DELETED') THEN 'BILL_BATCH'
         WHEN e.action LIKE '%PAYMENT%' THEN 'PAYMENT' WHEN e.action LIKE '%OCR%' THEN 'OCR_TASK'
         WHEN e.action LIKE '%BILL%' THEN 'BILL' WHEN e.action LIKE '%TENANT%' THEN 'TENANT' ELSE 'USER' END AS aggregate_type,
    coalesce(e.details->>'aggregateId',e.details->>'task',task.public_id,
        CASE WHEN e.action IN ('BILL_DELETED','BILLS_BATCH_DELETED','ADMIN_BILLS_BATCH_DELETED')
              THEN 'batch:legacy-'||e.id::text
             WHEN e.action LIKE '%TENANT%' THEN e.tenant_id ELSE e.resource_id::text END) AS aggregate_id
    FROM audit_events e LEFT JOIN ocr_tasks task ON e.action LIKE '%OCR%'
        AND task.tenant_id=e.tenant_id AND task.id=e.resource_id
    LEFT JOIN reversals r ON e.tenant_id=r.tenant_id AND e.resource_id=r.payment_id
        AND e.action IN ('PAYMENT_REVERSED','ADMIN_PAYMENT_REVERSED')";
const LEDGER:&str="SELECT p.id,p.tenant_id,p.bill_id,p.amount_cents::numeric/100 AS amount,p.method,p.paid_at,
    CASE WHEN r.payment_id IS NULL THEN 'ACTIVE' ELSE 'REVERSED' END AS status,r.reason,r.reversed_at
    FROM payments p LEFT JOIN reversals r ON (p.tenant_id,p.bill_id,p.id)=(r.tenant_id,r.bill_id,r.payment_id)";

const TENANTS: &str = "SELECT tenant_id AS id,tenant_id,name,concat_ws(' ',tenant_id,name) AS
    keyword,created_at, CASE WHEN active THEN 'ACTIVE' ELSE 'SUSPENDED' END AS
    status FROM tenants";
const USERS: &str = "SELECT id,tenant_id,display_name,masked,lookup,
    concat_ws(' ',id,display_name,masked) AS keyword,created_at, CASE WHEN active THEN
    'ACTIVE' ELSE 'DISABLED' END AS status FROM admin_directory";
const ANOMALIES: &str = "SELECT id,tenant_id,code,amount_cents,paid_cents,outstanding_cents FROM
    bill_balances WHERE paid_cents<0 OR outstanding_cents<0";
const TASKS: &str = "SELECT public_id AS id,tenant_id,upper(status) AS
    status,attempt_count,max_attempts,error_code,error_message,
    CASE WHEN status IN ('pending','retrying') THEN next_attempt_at END AS next_attempt_at,
    updated_at,created_at,cleanup_started_at,
    CASE WHEN cleanup_started_at IS NOT NULL THEN '已开始清理'
         WHEN completed_at<=statement_timestamp()-interval '30 days' THEN '已过保留期'
         ELSE '保留中' END AS retention,
    CASE WHEN status IN ('pending','retrying') THEN
         greatest(0,floor(extract(epoch FROM statement_timestamp()-next_attempt_at)/60)) END AS waiting,
    (cleanup_started_at IS NULL AND completed_at>statement_timestamp()-interval '30 days') AS retained
    FROM ocr_tasks";
const RUNS: &str = "SELECT id,job,status,started_at,finished_at,round(extract(epoch FROM finished_at - started_at),2) AS seconds,counts,alert FROM maintenance_runs";

fn view(path: &str) -> Result<View> {
    let v = match path {
        "/admin/tenants" => View {
            title: "租户",
            source: TENANTS,
            columns: &[
                ("id", "租户标识"),
                ("name", "名称"),
                ("status", "状态"),
                ("created_at", "创建时间"),
            ],
            filters: &[("keyword", "租户标识或名称"), ("status", "状态")],
        },
        "/admin/users" => View {
            title: "用户",
            source: USERS,
            columns: &[
                ("id", "用户"),
                ("display_name", "昵称"),
                ("masked", "微信标识"),
                ("tenant_id", "租户"),
                ("status", "状态"),
                ("created_at", "注册时间"),
            ],
            filters: &[
                ("id", "用户编号"),
                ("tenantId", "租户"),
                ("keyword", "昵称、编号或微信标识"),
                ("status", "状态"),
            ],
        },
        "/admin/bills" => View {
            title: "账单",
            source: BILLS,
            columns: &[
                ("code", "账单编号"),
                ("tenant_id", "租户"),
                ("shipper", "托运人"),
                ("transport_date", "日期"),
                ("amount", "金额 / 元"),
                ("paid", "已收"),
                ("status", "状态"),
                ("deletion", "删除状态"),
            ],
            filters: &[
                ("tenantId", "租户"),
                ("keyword", "编号或托运人"),
                ("status", "收款状态"),
                ("deletion", "删除状态"),
            ],
        },
        "/admin/bill" => View {
            title: "账单明细",
            source: BILLS,
            columns: &[
                ("id", "ID"),
                ("code", "编号"),
                ("version", "版本"),
                ("tenant_id", "租户"),
                ("shipper", "托运人"),
                ("transport_date", "运输日期"),
                ("origin", "出发地"),
                ("destination", "目的地"),
                ("vehicle_cargo", "车型货物"),
                ("amount", "金额 / 元"),
                ("paid", "已收"),
                ("outstanding", "待收"),
                ("due_date", "到期日"),
                ("tags", "标签"),
                ("status", "状态"),
                ("deletion", "删除状态"),
                ("deleted_at", "删除时间"),
                ("deleted_by", "删除人 ID"),
                ("delete_reason", "删除原因"),
                ("updated_at", "更新时间"),
            ],
            filters: &[],
        },
        "/admin/payments" => View {
            title: "收款流水",
            source: LEDGER,
            columns: &[
                ("id", "流水编号"),
                ("tenant_id", "租户"),
                ("bill_id", "账单"),
                ("amount", "金额 / 元"),
                ("method", "方式"),
                ("paid_at", "收款时间"),
                ("status", "状态"),
                ("reversed_at", "冲正时间"),
                ("reason", "冲正原因"),
            ],
            filters: &[
                ("id", "流水编号"),
                ("billId", "账单编号"),
                ("tenantId", "租户"),
                ("status", "状态"),
            ],
        },
        "/admin/payment-reconciliation" => View {
            title: "对账异常",
            source: ANOMALIES,
            columns: &[
                ("code", "账单"),
                ("tenant_id", "租户"),
                ("amount_cents", "金额 / 分"),
                ("paid_cents", "已收 / 分"),
                ("outstanding_cents", "差额 / 分"),
            ],
            filters: &[],
        },
        "/admin/ocr" => View {
            title: "识别任务",
            source: TASKS,
            columns: &[
                ("id", "任务标识"),
                ("tenant_id", "租户"),
                ("status", "状态"),
                ("attempt_count", "尝试"),
                ("max_attempts", "上限"),
                ("error_code", "错误分类"),
                ("error_message", "错误摘要"),
                ("retention", "原图保留状态"),
                ("waiting", "到期后等待分钟"),
                ("next_attempt_at", "下次尝试"),
                ("updated_at", "更新时间"),
            ],
            filters: &[
                ("tenantId", "租户"),
                ("taskId", "任务标识"),
                ("status", "状态"),
                ("errorCode", "错误分类"),
            ],
        },
        "/admin/audit" | "/admin/event" | "/admin" => View {
            title: match path {
                "/admin" => "运营概览",
                "/admin/event" => "审计详情",
                _ => "操作审计",
            },
            source: AUDIT,
            columns: if path == "/admin/event" {
                &[
                    ("id", "事件"),
                    ("tenant_id", "租户"),
                    ("actor", "操作者"),
                    ("action", "动作"),
                    ("aggregate_type", "对象"),
                    ("aggregate_id", "对象标识"),
                    ("request_id", "请求"),
                    ("details", "内容"),
                    ("created_at", "时间"),
                ]
            } else {
                &[
                    ("id", "事件"),
                    ("created_at", "时间"),
                    ("tenant_id", "租户"),
                    ("actor", "操作者"),
                    ("action", "动作"),
                    ("aggregate_type", "对象"),
                    ("aggregate_id", "对象标识"),
                ]
            },
            filters: if path == "/admin/audit" {
                &[
                    ("tenantId", "租户"),
                    ("action", "动作"),
                    ("aggregateType", "对象类型"),
                    ("aggregateId", "对象标识"),
                ]
            } else {
                &[]
            },
        },
        "/admin/maintenance" => View {
            title: "维护运行",
            source: RUNS,
            columns: &[
                ("id", "运行编号"),
                ("job", "作业"),
                ("started_at", "开始时间"),
                ("finished_at", "结束时间"),
                ("seconds", "耗时 / 秒"),
                ("status", "状态"),
                ("counts", "处理统计"),
                ("alert", "告警"),
            ],
            filters: &[],
        },
        _ => return Err(missing()),
    };
    Ok(v)
}
fn value(row: &Value, key: &str) -> String {
    match &row[key] {
        Value::Null => "".into(),
        Value::String(s) => s.clone(),
        n => n.to_string(),
    }
}
fn money(v: &Value) -> String {
    let text = v.to_string();
    if let Some((a, b)) = text.split_once('.') {
        format!("{a}.{:.2}", format!("{b}00"))
    } else {
        format!("{text}.00")
    }
}
fn row(path: &str, v: Value, spec: &View, operate: bool) -> Row {
    let id = value(&v, "id");
    let safe: String = form_urlencoded::byte_serialize(id.as_bytes()).collect();
    let mut actions = vec![];
    let mut action = |op: &str, title| {
        if operate {
            actions.push(Action {
                title,
                url: format!("{path}/{safe}/{op}"),
                key: uuid::Uuid::new_v4().to_string(),
            })
        }
    };
    let active = v["status"] == "ACTIVE";
    let mut link = String::new();
    let mut select = false;
    match path {
        "/admin/tenants" => {
            if active {
                action("suspend", "暂停")
            } else {
                action("activate", "启用")
            }
            action("revoke-sessions", "撤销会话")
        }
        "/admin/users" => {
            if active {
                action("disable", "禁用")
            } else {
                action("enable", "启用")
            }
            action("revoke-sessions", "撤销会话")
        }
        "/admin/bills" => {
            link = format!("/admin/bills/{safe}");
            if v["deletion"] == "ACTIVE" {
                action("delete", "删除");
                select = operate
            } else {
                action("restore", "恢复")
            }
        }
        "/admin/bill" => link = format!("/admin/payments?billId={safe}"),
        "/admin/payment-reconciliation" => link = format!("/admin/bills/{safe}"),
        "/admin/payments" if active => action("reverse", "冲正"),
        "/admin/ocr" if v["status"] == "FAILED" && v["retained"] == true => action("retry", "重试"),
        "/admin" | "/admin/audit" => link = format!("/admin/audit/{safe}"),
        _ => {}
    }
    let cells = spec
        .columns
        .iter()
        .map(|(k, _)| {
            if matches!(*k, "amount" | "paid" | "outstanding") {
                money(&v[k])
            } else {
                value(&v, k)
            }
        })
        .collect();
    Row {
        id,
        cells,
        link,
        select,
        actions,
        bill: value(&v, "bill_id"),
    }
}
fn apply<'a>(q: &mut QueryBuilder<'a, Postgres>, filter: &'a Filter, users: bool) {
    if filter.value.is_empty() {
        return;
    }
    let v = &filter.value;
    let column = match filter.name {
        "tenantId" => "tenant_id",
        "billId" => "bill_id",
        "errorCode" => "error_code",
        "aggregateType" => "aggregate_type",
        "aggregateId" => "aggregate_id",
        "status" | "deletion" if v.eq_ignore_ascii_case("ALL") => return,
        "status" | "deletion" => {
            q.push(" AND ")
                .push(filter.name)
                .push("=")
                .push_bind(v.to_ascii_uppercase());
            return;
        }
        "keyword" => {
            q.push(" AND (");
            db::push_literal_match(q, "keyword", v);
            if users {
                q.push(" OR lookup=sha256(convert_to(")
                    .push_bind(v)
                    .push(",'UTF8'))");
            }
            q.push(")");
            return;
        }
        "taskId" => {
            q.push(" AND strpos(lower(id),lower(")
                .push_bind(v)
                .push("))>0");
            return;
        }
        name => name,
    };
    // Column identifiers come exclusively from the static view definitions.
    if matches!(
        column,
        "action" | "error_code" | "aggregate_type" | "aggregate_id"
    ) {
        q.push(" AND ");
        db::push_literal_match(q, column, v);
    } else {
        q.push(" AND ").push(column).push("::text=").push_bind(v);
    }
}
fn href(path: &str, params: &Params, n: i64) -> String {
    let mut q = form_urlencoded::Serializer::new(String::new());
    for (key, value) in params {
        if key != "page" && !value.is_empty() {
            q.append_pair(key, value);
        }
    }
    q.append_pair("page", &n.to_string());
    format!("{path}?{}", q.finish())
}
pub(super) async fn page(app: &App, path: &str, params: &Params, csrf: String) -> Result<Page> {
    let (kind, detail) = if let Some(id) = path.strip_prefix("/admin/bills/") {
        ("/admin/bill", Some(id))
    } else if let Some(id) = path.strip_prefix("/admin/audit/") {
        ("/admin/event", Some(id))
    } else if matches!(path, "/admin/bill" | "/admin/event") {
        return Err(missing());
    } else {
        (path, None)
    };
    let spec = view(kind)?;
    let page = match param(params, "page") {
        "" => 0,
        s => s.parse::<i64>().map_err(|_| Error::Invalid)?.clamp(0, 9999),
    };
    let page = if detail.is_some() { 0 } else { page };
    let scope = &app.grant.scope;
    let filters: Vec<_> = spec
        .filters
        .iter()
        .map(|(name, label)| Filter {
            name,
            label,
            value: param(params, name).into(),
        })
        .collect();
    let page_size = 30;
    let selection = data::Selection {
        kind,
        source: spec.source,
        scope: scope.as_deref(),
        filters: &filters,
        detail: detail
            .map(|v| v.parse::<i64>().map_err(|_| missing()))
            .transpose()?,
    };
    let mut tx = db::read(&app.pool).await?;
    let (records, total) = selection.load(&mut tx, page, page_size).await?;
    let related = if kind == "/admin/bill" {
        data::bill_context(&mut tx, records.first().ok_or_else(missing)?).await?
    } else {
        vec![]
    };
    let cards = if kind == "/admin" {
        data::dashboard(&mut tx, scope.as_deref()).await?
    } else {
        vec![]
    };
    tx.commit().await?;
    let operate = app.grant.operate;
    let rows = records
        .into_iter()
        .map(|v| row(kind, v, &spec, operate))
        .collect();
    Ok(Page {
        title: spec.title,
        url: path.into(),
        scope: scope.clone().unwrap_or_else(|| "全部租户".into()),
        columns: spec.columns.iter().map(|(_, label)| *label).collect(),
        csrf,
        rows,
        filters,
        previous: if page > 0 {
            href(path, params, page - 1)
        } else {
            String::new()
        },
        next: if (page + 1) * page_size < total {
            href(path, params, page + 1)
        } else {
            String::new()
        },
        total,
        page: page + 1,
        batch: path == "/admin/bills" && operate,
        key: uuid::Uuid::new_v4().to_string(),
        cards,
        related,
        operate,
    })
}
