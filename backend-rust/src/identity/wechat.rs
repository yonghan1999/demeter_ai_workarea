use crate::error::{Error, Result};
use std::time::Duration;

pub enum Exchange {
    Wechat {
        client: reqwest::Client,
        app_id: String,
        secret: String,
    },
    Local,
}

impl Exchange {
    pub fn real(app_id: String, secret: String) -> Result<Self> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .build()
            .map_err(|_| Error::Internal)?;
        Ok(Self::Wechat {
            client,
            app_id,
            secret,
        })
    }

    pub fn app_id(&self) -> &str {
        match self {
            Self::Wechat { app_id, .. } => app_id,
            Self::Local => "local-fixture",
        }
    }

    pub async fn exchange(&self, code: &str) -> Result<String> {
        let Self::Wechat {
            client,
            app_id,
            secret,
        } = self
        else {
            return if valid_id(code) && code.len() <= 123 && code != "rejected" {
                Ok(format!("fake-{code}"))
            } else {
                Err(Error::WechatRejected(40029))
            };
        };
        let unavailable = || {
            Error::Wechat(
                "WECHAT_UNAVAILABLE",
                "WeChat login service is temporarily unavailable",
            )
        };
        let mut response = client
            .get("https://api.weixin.qq.com/sns/jscode2session")
            .query(&[
                ("appid", app_id.as_str()),
                ("secret", secret.as_str()),
                ("js_code", code),
                ("grant_type", "authorization_code"),
            ])
            .send()
            .await
            .map_err(|_| unavailable())?
            .error_for_status()
            .map_err(|_| unavailable())?;
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
            if data.len() + chunk.len() > 16384 {
                return Err(unavailable());
            }
            data.extend_from_slice(&chunk);
        }
        parse(&data)
    }
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse(bytes: &[u8]) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Reply {
        openid: Option<String>,
        unionid: Option<String>,
        errcode: Option<i32>,
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(Error::Wechat(
            "WECHAT_EMPTY_RESPONSE",
            "WeChat returned an empty response",
        ));
    }
    let reply: Reply = serde_json::from_slice(bytes).map_err(|_| {
        Error::Wechat(
            "WECHAT_INVALID_RESPONSE",
            "WeChat returned an invalid response",
        )
    })?;
    if let Some(n) = reply.errcode.filter(|n| *n != 0) {
        return Err(Error::WechatRejected(n));
    }
    let id = reply
        .openid
        .filter(|s| !s.trim().is_empty())
        .ok_or(Error::Wechat(
            "WECHAT_INVALID_RESPONSE",
            "WeChat did not return an openid",
        ))?;
    if !valid_id(&id) || reply.unionid.is_some_and(|s| !valid_id(&s)) {
        return Err(Error::Wechat(
            "WECHAT_INVALID_RESPONSE",
            "WeChat returned an invalid identity",
        ));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exchange_categories() {
        assert!(matches!(
            parse(br#"{"errcode":40029}"#),
            Err(Error::WechatRejected(40029))
        ));
        for data in [
            "",
            "{}",
            "oops",
            r#"{"openid":"   "}"#,
            r#"{"openid":"a","unionid":"!"}"#,
        ] {
            assert!(matches!(parse(data.as_bytes()), Err(Error::Wechat(..))));
        }
        assert_eq!(
            parse(br#"{"openid":"test-A_1","errcode":0}"#).unwrap(),
            "test-A_1"
        );
    }
}
