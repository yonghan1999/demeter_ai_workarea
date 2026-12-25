use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Number;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, sqlx::Type,
)]
#[sqlx(transparent)]
pub struct Money(i64);

impl Money {
    pub const ZERO: Self = Self(0);
    const MAX: i64 = 9_999_999_999;

    // Parse the original decimal lexeme, including exponent notation, without f64.
    pub fn yuan(raw: &str) -> Result<Self> {
        let value = raw.trim();
        let (base, exponent) = match value.split_once(['e', 'E']) {
            Some((base, exp)) => (base, exp.parse::<i32>().map_err(|_| Error::Malformed)?),
            None => (value, 0),
        };
        let negative = base.starts_with('-');
        let base = base.strip_prefix(['+', '-']).unwrap_or(base);
        let (whole, fraction) = base.split_once('.').unwrap_or((base, ""));
        if whole.is_empty() && fraction.is_empty()
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(Error::Malformed);
        }
        if negative {
            return Err(Error::Invalid);
        }
        let scale = fraction.len() as i64 - i64::from(exponent);
        if scale > 2 {
            return Err(Error::Invalid);
        }
        let mut cents = 0i64;
        for b in whole.bytes().chain(fraction.bytes()) {
            cents = cents
                .checked_mul(10)
                .and_then(|n| n.checked_add(i64::from(b - b'0')))
                .ok_or(Error::Invalid)?;
        }
        if cents == 0 {
            return Err(Error::Invalid);
        }
        let factor = 10i64
            .checked_pow((2 - scale) as u32)
            .ok_or(Error::Invalid)?;
        let cents = cents
            .checked_mul(factor)
            .filter(|n| *n <= Self::MAX)
            .ok_or(Error::Invalid)?;
        Ok(Self(cents))
    }

    pub fn number(self) -> Number {
        format!("{}.{:02}", self.0 / 100, self.0 % 100)
            .parse()
            .expect("non-negative cents")
    }

    pub fn remaining(self, paid: Self) -> Result<Self> {
        self.0
            .checked_sub(paid.0)
            .filter(|v| *v >= 0)
            .map(Self)
            .ok_or(Error::Conflict(
                "The bill payment ledger is inconsistent; contact support before retrying",
            ))
    }

    pub fn accept(self, paid: Self, addition: Self) -> Result<()> {
        if paid.0.checked_add(addition.0).is_none_or(|v| v > self.0) {
            return Err(Error::rule("收款金额不能超过账单待收金额"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_input_and_limits() {
        for (raw, n) in [
            ("1e-2", 1),
            ("0.29", 29),
            ("30.0", 3000),
            ("30.01", 3001),
            ("99999999.99", Money::MAX),
        ] {
            let m = Money::yuan(raw).unwrap();
            assert_eq!(m, Money(n));
            assert_eq!(Money::yuan(&m.number().to_string()).unwrap(), m);
        }
        for bad in [
            "0",
            "-1",
            "100000000",
            "1.000",
            "30.001",
            "1e-99",
            "1e2147483647",
            "1e-2147483648",
            "NaN",
            "9999999999999999999999",
        ] {
            assert!(Money::yuan(bad).is_err());
        }
        assert!(Money(i64::MAX).accept(Money(i64::MAX), Money(1)).is_err());
        assert!(Money(1).remaining(Money(2)).is_err());
    }
}
