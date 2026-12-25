use crate::{chain::BusinessChainExecutor, db, error::Result, identity::Actor};
use serde::Serialize;
use sqlx::PgPool;
use unicode_normalization::UnicodeNormalization;

fn normalized(value: &str) -> String {
    let text: String = value
        .nfkc()
        .collect::<String>()
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !"·•,，.。()（）-".contains(*c))
        .collect();
    for suffix in ["有限责任公司", "股份有限公司", "有限公司", "公司"] {
        if let Some(short) = text.strip_suffix(suffix) {
            return short.to_owned();
        }
    }
    text
}

pub async fn resolve(pool: &PgPool, actor: &Actor, name: String) -> Result<(String, bool)> {
    BusinessChainExecutor::start(name)
        .run(async |name| {
            let key = normalized(&name);
            // Include V1 and imported rows. Resolve against the most recently used spelling.
            let names: Vec<String> = sqlx::query_scalar(
                "SELECT shipper FROM bills
                WHERE tenant_id=$1 AND deleted_at IS NULL
                GROUP BY shipper ORDER BY max(updated_at) DESC,max(id) DESC",
            )
            .bind(&actor.user.tenant_id)
            .fetch_all(pool)
            .await?;
            Ok((name, names.into_iter().find(|s| normalized(s) == key)))
        })
        .await?
        .finish(|(name, existing)| {
            Ok(match existing {
                Some(found) => (found, true),
                None => (name, false),
            })
        })
}

#[derive(Serialize)]
pub struct Shipper {
    id: String,
    value: String,
    label: String,
    meta: String,
}

#[derive(Serialize)]
pub struct Suggestion {
    r#type: &'static str,
    text: String,
}

fn shipper_id(name: &str) -> String {
    // Java String.hashCode operates on UTF-16 code units, including surrogate pairs.
    let hash = name
        .encode_utf16()
        .fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(u32::from(c)));
    format!("shipper-{hash}")
}

async fn names(
    conn: &mut sqlx::PgConnection,
    tenant: &str,
    keyword: &str,
    limit: i64,
) -> Result<Vec<(String, i64)>> {
    // Unlike bill filters, the legacy suggestion endpoints accept LIKE wildcards.
    Ok(sqlx::query_as(
        r#"SELECT shipper,count(*) FROM bills
        WHERE tenant_id=$1 AND deleted_at IS NULL AND
            shipper COLLATE pg_catalog."und-x-icu" ILIKE '%'||$2||'%' ESCAPE ''
        GROUP BY shipper ORDER BY shipper COLLATE "C" LIMIT $3"#,
    )
    .bind(tenant)
    .bind(keyword)
    .bind(limit)
    .fetch_all(conn)
    .await?)
}

pub async fn shippers(
    pool: &PgPool,
    actor: &Actor,
    keyword: String,
    limit: i64,
) -> Result<Vec<Shipper>> {
    let mut conn = pool.acquire().await?;
    BusinessChainExecutor::start(keyword)
        .run(async |word| names(&mut conn, &actor.user.tenant_id, &word, limit).await)
        .await?
        .finish(|rows| {
            Ok(rows
                .into_iter()
                .map(|(value, n)| Shipper {
                    id: shipper_id(&value),
                    label: value.clone(),
                    value,
                    meta: format!("最近使用 · {n}笔账单"),
                })
                .collect())
        })
}

pub async fn suggestions(
    pool: &PgPool,
    actor: &Actor,
    keyword: String,
    limit: i64,
) -> Result<Vec<Suggestion>> {
    let mut tx = db::read(pool).await?;
    let tenant = &actor.user.tenant_id;
    let results = BusinessChainExecutor::start(limit)
        .run(async |n| names(&mut tx, tenant, &keyword, n).await)
        .await?
        .run(async |rows| {
            let mut list: Vec<_> = rows
                .into_iter()
                .map(|(text, _)| Suggestion {
                    r#type: "托运人",
                    text,
                })
                .collect();
            let remaining = limit - list.len() as i64;
            if remaining > 0 {
                let routes: Vec<String> = sqlx::query_scalar(
                    r#"SELECT DISTINCT (origin||' → '||destination) COLLATE "C" AS route
                    FROM bills WHERE tenant_id=$1 AND deleted_at IS NULL AND (
                        origin COLLATE pg_catalog."und-x-icu" ILIKE '%'||$2||'%' ESCAPE '' OR
                        destination COLLATE pg_catalog."und-x-icu" ILIKE '%'||$2||'%' ESCAPE '' OR
                        shipper COLLATE pg_catalog."und-x-icu" ILIKE '%'||$2||'%' ESCAPE '')
                    ORDER BY route LIMIT $3"#,
                )
                .bind(tenant)
                .bind(&keyword)
                .bind(remaining)
                .fetch_all(&mut *tx)
                .await?;
                list.extend(routes.into_iter().map(|text| Suggestion {
                    r#type: "路线",
                    text,
                }));
            }
            Ok(list)
        })
        .await?;
    tx.commit().await?;
    results.finish(Ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_normalization() {
        assert_eq!(
            normalized(" ＡＢＣ ·（华东）-物流股份有限公司 "),
            "abc华东物流"
        );
        assert_eq!(normalized("ABC.华东 物流公司"), "abc华东物流");
        assert_eq!(
            shipper_id("🚛"),
            format!("shipper-{}", 0xd83d * 31 + 0xde9b)
        );
    }
}
