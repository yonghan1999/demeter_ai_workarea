use reqwest::{Client, StatusCode, redirect::Policy};
use std::{env, time::Duration};

const FAILED: &str = "readiness probe failed";

pub async fn run() -> Result<(), &'static str> {
    let (addr, token) = crate::config::probe_target(&|key| env::var(key).ok()).ok_or(FAILED)?;
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(1))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| FAILED)?;
    for path in ["/ready", "/ready/ocr"] {
        let response = client
            .get(format!("http://{addr}{path}"))
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|_| FAILED)?;
        if response.status() != StatusCode::OK
            || !matches!(response.content_length(), Some(1..=256))
            || response
                .json::<serde_json::Value>()
                .await
                .map_err(|_| FAILED)?["status"]
                != "UP"
        {
            return Err(FAILED);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::probe_target;

    #[test]
    fn probes_require_private_credentials_and_a_distinct_loopback_port() {
        let target = |addr: &str, length| {
            probe_target(&|key| match key {
                "DEMETER_MANAGEMENT" => Some(addr.into()),
                "DEMETER_MANAGEMENT_TOKEN" => Some("p".repeat(length)),
                _ => None,
            })
        };
        assert!(target("127.0.0.1:3101", 32).is_some());
        assert!(target("[::1]:3101", 32).is_some());
        assert!(target("127.0.0.1:3101", 31).is_none());
        for addr in [
            "127.0.0.1:3100",
            "0.0.0.0:3101",
            "[::]:3101",
            "example.invalid:3101",
        ] {
            assert!(target(addr, 32).is_none());
        }
    }
}
