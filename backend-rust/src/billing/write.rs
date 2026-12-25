use super::{Bill, Command, Fields, Payment, query};
use crate::{
    chain::BusinessChainExecutor,
    db,
    error::{Error, Result},
    identity::Actor,
};
use chrono::{Duration, Utc};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, types::Json};

pub enum Outcome {
    Saved(Box<Bill>, Option<Box<Payment>>),
    Deleted(Vec<i64>),
}
impl Outcome {
    fn saved(bill: Bill, payment: Option<Payment>) -> Self {
        Self::Saved(Box::new(bill), payment.map(Box::new))
    }
}

struct Request<'a> {
    actor: &'a Actor,
    key: &'a str,
    command: &'a Command,
    fingerprint: Vec<u8>,
}

pub async fn execute(pool: &PgPool, actor: &Actor, key: &str, command: Command) -> Result<Outcome> {
    let request = BusinessChainExecutor::start(actor)
        .handle(|actor| {
            command.validate()?;
            let canonical = serde_json::to_vec(&command).map_err(|_| Error::Internal)?;
            Ok(Request {
                actor,
                key,
                command: &command,
                fingerprint: Sha256::digest(canonical).to_vec(),
            })
        })?
        .into_inner();
    let mut tx = db::write(pool).await?;
    // A fast replay never consumes a sequence number. Recheck after locking.
    if !matches!(command, Command::Pay { .. } | Command::Reverse { .. })
        && let Some(result) = request.replay(&mut tx).await?
    {
        tx.commit().await?;
        return Ok(result);
    }
    let replay = BusinessChainExecutor::start(())
        .run(async |()| request.lock(&mut tx).await)
        .await?
        .run(async |()| actor.authorize_write(&mut tx).await)
        .await?
        .run(async |()| request.replay(&mut tx).await)
        .await?
        .into_inner();
    if let Some(result) = replay {
        tx.commit().await?;
        return Ok(result);
    }

    let saved = BusinessChainExecutor::start(())
        .run(async |()| request.check_rules(&mut tx).await)
        .await?
        .run(async |()| request.persist(&mut tx).await)
        .await?
        .run(async |result| {
            let inserted = request.record(&mut tx, &result).await?;
            Ok((result, inserted))
        })
        .await?
        .into_inner();
    let (result, inserted) = saved;
    if !inserted {
        // A concurrent command on a different bill can win the tenant-wide key.
        // Roll back *all* speculative changes before comparing the winner.
        tx.rollback().await?;
        let mut read = db::read(pool).await?;
        let winner = request.replay(&mut read).await?.ok_or(Error::Contention)?;
        read.commit().await?;
        return Ok(winner);
    }
    let response = BusinessChainExecutor::start(result)
        .run(async |result| {
            request.audit(&mut tx, &result).await?;
            Ok(result)
        })
        .await?;
    tx.commit().await?;
    response.finish(Ok)
}

impl Request<'_> {
    fn tenant(&self) -> &str {
        &self.actor.user.tenant_id
    }

    async fn lock(&self, conn: &mut PgConnection) -> Result<()> {
        if let Command::Delete(cmd) = self.command {
            return cmd.lock(conn, self.tenant()).await;
        }
        if let Some(id) = self.command.bill_id() {
            sqlx::query("SELECT id FROM bills WHERE tenant_id=$1 AND id=$2 AND ($3 OR deleted_at IS NULL) FOR UPDATE")
                .bind(self.tenant())
                .bind(id).bind(matches!(self.command,Command::Restore{..}))
                .fetch_optional(conn)
                .await?
                .ok_or_else(|| Error::bill(id))?;
        } else {
            sqlx::query("SELECT last_value FROM bill_sequences WHERE tenant_id=$1 FOR UPDATE")
                .bind(self.tenant())
                .fetch_one(conn)
                .await?;
        }
        Ok(())
    }

    async fn replay(&self, conn: &mut PgConnection) -> Result<Option<Outcome>> {
        #[derive(sqlx::FromRow)]
        struct Replay {
            fingerprint: Vec<u8>,
            bill_id: i64,
            payment_id: Option<i64>,
            edit_response: Option<Json<Bill>>,
        }
        let row: Option<Replay> = sqlx::query_as(
            "SELECT fingerprint,bill_id,payment_id,edit_response
            FROM commands WHERE tenant_id=$1 AND operation=$2 AND command_key=$3",
        )
        .bind(self.tenant())
        .bind(self.command.action())
        .bind(self.key)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(previous) = row else {
            return Ok(None);
        };
        if let Command::Reverse { bill, payment, .. } = self.command {
            // The key is tenant-wide. Check the requested parent before reporting
            // a key collision, including when a concurrent command won the key.
            let current = query::payment(conn, self.tenant(), *bill, *payment).await?;
            if current.reversed_at.is_none() {
                return Err(Error::DataConflict);
            }
            if previous.payment_id != Some(*payment)
                || previous.bill_id != *bill
                || previous.fingerprint != self.fingerprint
            {
                return Err(Error::Conflict("The payment has already been reversed"));
            }
            let parent = query::bill(conn, self.tenant(), *bill).await?;
            return Ok(Some(Outcome::saved(parent, Some(current))));
        }
        if previous.fingerprint != self.fingerprint {
            return Err(Error::Conflict(match self.command {
                Command::Create(_) => {
                    "The Idempotency-Key was already used for a different bill request"
                }
                _ => "The Idempotency-Key was already used for a different request",
            }));
        }
        if let Command::Delete(cmd) = self.command {
            return Ok(Some(Outcome::Deleted(cmd.ids())));
        }
        let bill = match previous.edit_response {
            Some(Json(snapshot)) => snapshot,
            None => match query::bill(conn, self.tenant(), previous.bill_id).await {
                Err(Error::NotFound(_)) if matches!(self.command, Command::Create(_)) => {
                    return Err(Error::Conflict(
                        "The bill created by this Idempotency-Key has been deleted",
                    ));
                }
                result => result?,
            },
        };
        let payment = match previous.payment_id {
            Some(id) => Some(query::payment(conn, self.tenant(), bill.id, id).await?),
            None => None,
        };
        Ok(Some(Outcome::saved(bill, payment)))
    }

    async fn check_rules(&self, conn: &mut PgConnection) -> Result<()> {
        match self.command {
            Command::Delete(cmd) => return cmd.check(conn, self.tenant()).await,
            Command::Restore { .. } => return Ok(()),
            _ => {}
        }
        let Some(id) = self.command.bill_id() else {
            return Ok(());
        };
        // A separate READ COMMITTED statement after FOR UPDATE sees the latest ledger.
        let bill = query::bill(conn, self.tenant(), id).await?;
        match self.command {
            Command::Update {
                version, fields, ..
            } => {
                if bill.version != *version {
                    return Err(Error::Conflict(
                        "The bill was changed by another request; reload and retry",
                    ));
                }
                fields.check(Some(&bill))
            }
            Command::Pay { receipt, .. } => bill.amount_cents.accept(bill.paid, receipt.amount),
            Command::Reverse { payment, .. } => {
                validate_reversal(conn, self.tenant(), id, *payment, bill.paid).await?;
                Ok(())
            }
            Command::Create(_) | Command::Restore { .. } | Command::Delete(_) => unreachable!(),
        }
    }

    async fn persist(&self, conn: &mut PgConnection) -> Result<Outcome> {
        let user = self.actor.user.id;
        let (bill_id, payment_id) = match self.command {
            Command::Delete(cmd) => {
                cmd.apply(conn, self.tenant(), Some(user)).await?;
                return Ok(Outcome::Deleted(cmd.ids()));
            }
            Command::Restore { bill, .. } => {
                super::lifecycle::restore(conn, self.tenant(), Some(user), *bill).await?;
                (*bill, None)
            }
            Command::Create(fields) => (self.save_bill(conn, None, fields).await?, None),
            Command::Update { bill, fields, .. } => {
                (self.save_bill(conn, Some(*bill), fields).await?, None)
            }
            Command::Pay { bill, receipt } => {
                let id = sqlx::query_scalar(
                    "INSERT INTO payments
                    (tenant_id,bill_id,amount_cents,method,paid_at,reference_no,note,created_by,source_key)
                    VALUES ($1,$2,$3,$4,COALESCE($5,statement_timestamp()),$6,$7,$8,$9) RETURNING id",
                )
                .bind(self.tenant())
                .bind(bill)
                .bind(receipt.amount)
                .bind(&receipt.method)
                .bind(receipt.paid_at)
                .bind(&receipt.reference_no)
                .bind(&receipt.note)
                .bind(user)
                .bind(self.key)
                .fetch_one(&mut *conn)
                .await?;
                (*bill, Some(id))
            }
            Command::Reverse {
                bill,
                payment,
                reason,
            } => {
                append_reversal(conn, self.tenant(), *bill, *payment, reason, Some(user)).await?;
                (*bill, Some(*payment))
            }
        };
        let payment = if let Some(id) = payment_id {
            sqlx::query(
                "UPDATE bills SET version=version+1,updated_at=statement_timestamp(),updated_by=$3
                WHERE tenant_id=$1 AND id=$2",
            )
            .bind(self.tenant())
            .bind(bill_id)
            .bind(user)
            .execute(&mut *conn)
            .await?;
            Some(query::payment(conn, self.tenant(), bill_id, id).await?)
        } else {
            None
        };
        let bill = query::bill(conn, self.tenant(), bill_id).await?;
        Ok(Outcome::saved(bill, payment))
    }

    async fn save_bill(
        &self,
        conn: &mut PgConnection,
        id: Option<i64>,
        fields: &Fields,
    ) -> Result<i64> {
        let sql = if id.is_some() {
            "UPDATE bills SET shipper=$2,vehicle_cargo=$3,transport_date=$4,origin=$5,destination=$6,
            amount_cents=$7,due_date=$8,tags=$9,updated_by=$10,updated_at=statement_timestamp(),version=version+1
            WHERE tenant_id=$1 AND id=$11 RETURNING id"
        } else {
            "INSERT INTO bills(tenant_id,shipper,vehicle_cargo,transport_date,origin,destination,
            amount_cents,due_date,tags,created_by,updated_by,code)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$10,$11) RETURNING id"
        };
        let query = sqlx::query_scalar(sql)
            .bind(self.tenant())
            .bind(&fields.shipper)
            .bind(&fields.vehicle_cargo)
            .bind(fields.date)
            .bind(&fields.from)
            .bind(&fields.to)
            .bind(fields.amount)
            .bind(fields.due_date)
            .bind(fields.tags.iter().cloned().collect::<Vec<_>>())
            .bind(self.actor.user.id);
        let query = if let Some(id) = id {
            query.bind(id)
        } else {
            let n: i64 = sqlx::query_scalar(
                "UPDATE bill_sequences SET last_value=last_value+1
                WHERE tenant_id=$1 RETURNING last_value",
            )
            .bind(self.tenant())
            .fetch_one(&mut *conn)
            .await?;
            let date = (Utc::now() + Duration::hours(8)).format("%Y%m%d");
            query.bind(format!("TR-{date}-{n:03}"))
        };
        Ok(query.fetch_one(conn).await?)
    }

    async fn record(&self, conn: &mut PgConnection, result: &Outcome) -> Result<bool> {
        let (bill_id, payment_id, snapshot) = match result {
            // The first sorted ID is the FK anchor. The complete ID set is
            // covered by the fingerprint and retained in the batch audit.
            Outcome::Deleted(ids) => (ids[0], None, None),
            Outcome::Saved(bill, payment) => (
                bill.id,
                payment.as_ref().map(|p| p.id),
                matches!(
                    self.command,
                    Command::Update { .. } | Command::Restore { .. }
                )
                .then_some(Json(bill)),
            ),
        };
        let inserted = sqlx::query(
            "INSERT INTO commands
            (tenant_id,operation,command_key,fingerprint,bill_id,payment_id,edit_response)
            VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (tenant_id,operation,command_key) DO NOTHING",
        )
        .bind(self.tenant())
        .bind(self.command.action())
        .bind(self.key)
        .bind(&self.fingerprint)
        .bind(bill_id)
        .bind(payment_id)
        .bind(snapshot)
        .execute(conn)
        .await?;
        Ok(inserted.rows_affected() == 1)
    }

    async fn audit(&self, conn: &mut PgConnection, result: &Outcome) -> Result<()> {
        let (id, details) = match (self.command, result) {
            (Command::Delete(cmd), Outcome::Deleted(ids)) => (
                ids[0],
                json!({"ids":ids,"reason":cmd.reason,"aggregateType":"BILL_BATCH",
                    "aggregateId":super::lifecycle::batch_id(ids)}),
            ),
            (Command::Restore { reason, .. }, Outcome::Saved(bill, _)) => {
                (bill.id, json!({"reason":reason,"version":bill.version}))
            }
            (_, Outcome::Saved(bill, Some(p))) => {
                let mut details = json!({"billId":bill.id,"amount":p.amount_cents.number(),
                    "method":p.method,"version":bill.version});
                if let Command::Reverse { reason, .. } = self.command {
                    details["reason"] = json!(reason);
                }
                (p.id, details)
            }
            (_, Outcome::Saved(bill, None)) => {
                (bill.id, json!({"code":bill.code,"version":bill.version}))
            }
            _ => return Err(Error::Internal),
        };
        db::audit(conn, self.actor, self.command.action(), id, details).await
    }
}

async fn validate_reversal(
    conn: &mut PgConnection,
    tenant: &str,
    bill: i64,
    payment: i64,
    paid: super::Money,
) -> Result<()> {
    let row = query::payment(conn, tenant, bill, payment).await?;
    if row.reversed_at.is_some() {
        return Err(Error::Conflict("The payment has already been reversed"));
    }
    paid.remaining(row.amount_cents)?;
    Ok(())
}
async fn append_reversal(
    conn: &mut PgConnection,
    tenant: &str,
    bill: i64,
    payment: i64,
    reason: &str,
    user: Option<i64>,
) -> Result<()> {
    sqlx::query("INSERT INTO reversals(tenant_id,bill_id,payment_id,reason,created_by) VALUES ($1,$2,$3,$4,$5)")
        .bind(tenant).bind(bill).bind(payment).bind(reason).bind(user).execute(conn).await?;
    Ok(())
}

// The administrator also locks the tenant bill first, including soft-deleted bills.
pub(crate) async fn reverse(
    conn: &mut PgConnection,
    tenant: &str,
    bill: i64,
    payment: i64,
    reason: &str,
) -> Result<()> {
    let (paid, amount): (super::Money, super::Money) = sqlx::query_as(
        "SELECT paid_cents,amount_cents FROM bill_balances WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(bill)
    .fetch_one(&mut *conn)
    .await?;
    amount.remaining(paid)?;
    validate_reversal(conn, tenant, bill, payment, paid).await?;
    append_reversal(conn, tenant, bill, payment, reason, None).await?;
    sqlx::query("UPDATE bills SET version=version+1,updated_by=NULL,updated_at=statement_timestamp() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant).bind(bill).execute(conn).await?;
    Ok(())
}
