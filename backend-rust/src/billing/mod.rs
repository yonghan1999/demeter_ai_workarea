pub(crate) mod lifecycle;
mod money;
mod query;
pub mod search;
pub use lifecycle::Deletion;
mod write;

use crate::error::{Error, Result};
use chrono::{DateTime, NaiveDate, Utc};
pub use money::Money;
pub use query::{Filters, get, list_bills, list_payments};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
pub(crate) use write::reverse;
pub use write::{Outcome, execute};

#[derive(Serialize)]
pub struct Fields {
    pub shipper: String,
    pub vehicle_cargo: Option<String>,
    pub date: NaiveDate,
    pub from: String,
    pub to: String,
    pub amount: Money,
    pub status: String,
    pub due_date: Option<NaiveDate>,
    pub tags: BTreeSet<String>,
}

impl Fields {
    fn check(&self, bill: Option<&Bill>) -> Result<()> {
        if self.from == self.to {
            return Err(Error::rule("始发地与目的地不能相同"));
        }
        if self.due_date.is_some_and(|due| due < self.date) {
            return Err(Error::rule("应收日期不能早于运输日期"));
        }
        if let Some(bill) = bill {
            if self.amount < bill.paid {
                return Err(Error::rule("账单金额不能小于已收金额"));
            }
            if self.status != bill.status().0 {
                return Err(Error::rule("账单状态必须通过收款接口修改"));
            }
        } else if self.status != "unpaid" {
            return Err(Error::rule("请先创建账单，再通过收款接口登记收款"));
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Receipt {
    pub amount: Money,
    pub method: String,
    pub paid_at: Option<DateTime<Utc>>,
    pub reference_no: Option<String>,
    pub note: Option<String>,
}

// The complete normalized command is hashed. Server-generated dates and IDs
// and wire formatting never participate in the fingerprint.
#[derive(Serialize)]
pub enum Command {
    Create(Fields),
    Delete(Deletion),
    Restore {
        bill: i64,
        reason: String,
    },
    Update {
        bill: i64,
        version: i64,
        fields: Fields,
    },
    Pay {
        bill: i64,
        receipt: Receipt,
    },
    Reverse {
        bill: i64,
        payment: i64,
        reason: String,
    },
}

impl Command {
    fn action(&self) -> &'static str {
        match self {
            Self::Create(_) => "BILL_CREATED",
            Self::Delete(cmd) => cmd.action(),
            Self::Restore { .. } => "BILL_RESTORED",
            Self::Update { .. } => "BILL_UPDATED",
            Self::Pay { .. } => "PAYMENT_RECORDED",
            Self::Reverse { .. } => "PAYMENT_REVERSED",
        }
    }

    fn bill_id(&self) -> Option<i64> {
        match self {
            Self::Create(_) | Self::Delete(_) => None,
            Self::Restore { bill, .. } => Some(*bill),
            Self::Update { bill, .. } | Self::Pay { bill, .. } | Self::Reverse { bill, .. } => {
                Some(*bill)
            }
        }
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Create(fields) => fields.check(None),
            Self::Pay { receipt, .. }
                if receipt
                    .paid_at
                    .is_some_and(|t| t > Utc::now() + chrono::Duration::minutes(5)) =>
            {
                Err(Error::rule("收款时间不能晚于当前时间"))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize, sqlx::FromRow)]
pub struct Bill {
    pub id: i64,
    pub code: String,
    pub shipper: String,
    pub vehicle_cargo: Option<String>,
    pub transport_date: NaiveDate,
    pub origin: String,
    pub destination: String,
    pub amount_cents: Money,
    pub paid: Money,
    pub due_date: Option<NaiveDate>,
    pub tags: Vec<String>,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Bill {
    pub fn status(&self) -> (&'static str, &'static str) {
        if self.paid == Money::ZERO {
            ("unpaid", "未收款")
        } else if self.paid < self.amount_cents {
            ("partially_paid", "部分收款")
        } else {
            ("paid", "已收款")
        }
    }
    pub fn outstanding(&self) -> Result<Money> {
        self.amount_cents.remaining(self.paid)
    }
}

#[derive(sqlx::FromRow)]
pub struct Payment {
    pub id: i64,
    pub bill_id: i64,
    pub amount_cents: Money,
    pub method: String,
    pub paid_at: DateTime<Utc>,
    pub reference_no: Option<String>,
    pub note: Option<String>,
    pub reversed_at: Option<DateTime<Utc>>,
    pub reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Copy)]
pub struct Page {
    pub index: i32,
    pub size: i32,
}

impl Page {
    pub fn offset(self) -> Result<i64> {
        if !(0..=10000).contains(&self.index) || !(1..=100).contains(&self.size) {
            return Err(Error::rule("分页位置超出允许范围"));
        }
        Ok(i64::from(self.index) * i64::from(self.size))
    }
}

pub struct Sort {
    column: &'static str,
    descending: bool,
}

impl Sort {
    pub fn parse(value: &str) -> Result<Self> {
        let (name, order) = value.split_once(',').unwrap_or((value, "asc"));
        let column = match name {
            "date" => "transport_date",
            "createdAt" => "created_at",
            "updatedAt" => "updated_at",
            "amount" => "amount_cents",
            "shipper" => "shipper",
            "code" => "code",
            _ => return Err(Error::rule(format!("Unsupported sort property: {name}"))),
        };
        let descending = match order.to_ascii_lowercase().as_str() {
            "desc" => true,
            "asc" => false,
            _ => return Err(Error::rule(format!("Unsupported sort direction: {order}"))),
        };
        Ok(Self { column, descending })
    }
}
