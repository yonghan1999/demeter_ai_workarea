use crate::error::{Error, Result};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Hash, PartialEq, Eq)]
pub enum Subject {
    Login(IpAddr),
    Anonymous(IpAddr),
    Upload(String, i64),
    Retry(String, i64),
    Assist(String, i64),
    Account(String, i64),
}

struct Bucket {
    credits: u64,
    updated: Instant,
}

#[derive(Default)]
pub struct Limits(Mutex<HashMap<Subject, Bucket>>);

impl Limits {
    pub fn check(&self, subject: Subject) -> Result<()> {
        self.check_at(subject, Instant::now())
    }

    fn check_at(&self, subject: Subject, now: Instant) -> Result<()> {
        let cost = match subject {
            Subject::Login(_) | Subject::Retry(..) | Subject::Assist(..) => 6000,
            Subject::Upload(..) => 3000,
            _ => 100,
        };
        let mut map = self.0.lock().map_err(|_| Error::Internal)?;
        if map.len() >= 10000 && !map.contains_key(&subject) {
            map.retain(|_, b| now.duration_since(b.updated) < Duration::from_secs(60));
            if map.len() >= 10000 {
                return Err(Error::Limited(60));
            }
        }
        // Milliseconds of refill time, capped at one minute's burst.
        let bucket = map.entry(subject).or_insert(Bucket {
            credits: 60000,
            updated: now,
        });
        let elapsed = now.duration_since(bucket.updated).as_millis() as u64;
        bucket.credits = (bucket.credits + elapsed).min(60000);
        bucket.updated += Duration::from_millis(elapsed);
        if bucket.credits < cost {
            return Err(Error::Limited((cost - bucket.credits).div_ceil(1000)));
        }
        bucket.credits -= cost;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_after_rounds_up() {
        let limits = Limits::default();
        let login = || Subject::Login([127, 0, 0, 1].into());
        let now = Instant::now();
        for _ in 0..10 {
            limits.check_at(login(), now).unwrap();
        }
        assert!(matches!(
            limits.check_at(login(), now + Duration::from_millis(5999)),
            Err(Error::Limited(1))
        ));
        limits
            .check_at(login(), now + Duration::from_secs(6))
            .unwrap();
    }
}
