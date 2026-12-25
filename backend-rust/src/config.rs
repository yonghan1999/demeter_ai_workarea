use crate::identity::wechat::Exchange;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use std::{
    env,
    net::{IpAddr, SocketAddr},
};

pub struct Config {
    pub bind: SocketAddr,
    pub management: SocketAddr,
    pub database: PgConnectOptions,
    pub exchange: Exchange,
}

impl Config {
    pub fn load() -> Result<Self, &'static str> {
        Self::parse(|key| env::var(key).ok())
    }

    fn parse(get: impl Fn(&str) -> Option<String>) -> Result<Self, &'static str> {
        let development = match get("DEMETER_ENV").as_deref() {
            Some("development") => true,
            Some("production") | None => false,
            _ => return Err("invalid DEMETER_ENV"),
        };
        if !development
            && [
                "FLYWAY_USER",
                "FLYWAY_PASSWORD",
                "FLYWAY_URL",
                "DEMETER_TEST_OWNER",
            ]
            .iter()
            .any(|k| get(k).is_some())
        {
            return Err("migration credentials must be isolated from the API");
        }
        let addr = |key, default: &str| {
            get(key)
                .unwrap_or_else(|| default.to_owned())
                .parse::<SocketAddr>()
                .map_err(|_| "invalid bind address")
        };
        let bind = addr("DEMETER_BIND", "127.0.0.1:3100")?;
        let management = addr("DEMETER_MANAGEMENT", "127.0.0.1:3101")?;
        if !management.ip().is_loopback()
            || management.port() == bind.port()
            || bind.port() == 0
            || management.port() == 0
        {
            return Err("management must use a separate loopback port");
        }
        let database: PgConnectOptions = get("DEMETER_DATABASE_URL")
            .ok_or("missing DEMETER_DATABASE_URL")?
            .parse()
            .map_err(|_| "invalid database configuration")?;
        let local = database
            .get_host()
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
            || database.get_socket().is_some();
        if database.get_database().is_none()
            || database.get_options().is_some()
            || (!development && !local && !matches!(database.get_ssl_mode(), PgSslMode::VerifyFull))
        {
            return Err("use a named database and verify-full for remote production connections");
        }
        let exchange = match get("DEMETER_WECHAT").as_deref() {
            Some("fake")
                if development
                    && local
                    && bind.ip().is_loopback()
                    && database.get_database() == Some("phase1_sandbox") =>
            {
                Exchange::Local
            }
            None | Some("real") => {
                let id = get("WECHAT_APP_ID")
                    .filter(|s| {
                        s.starts_with("wx")
                            && s.len() == 18
                            && s.bytes().all(|b| b.is_ascii_alphanumeric())
                    })
                    .ok_or("invalid WECHAT_APP_ID")?;
                let secret = get("WECHAT_APP_SECRET")
                    .filter(|s| {
                        s.len() >= 32 && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic())
                    })
                    .ok_or("invalid WECHAT_APP_SECRET")?;
                Exchange::real(id, secret).map_err(|_| "WeChat adapter initialization failed")?
            }
            _ => return Err("invalid WeChat mode for this environment"),
        };
        Ok(Self {
            bind,
            management,
            database,
            exchange,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_requires_separate_credentials_and_remote_tls() {
        let parse = |url: &str, other: Option<(&str, &str)>| {
            Config::parse(|key| match key {
                "DEMETER_DATABASE_URL" => Some(url.to_owned()),
                "WECHAT_APP_ID" => Some(format!("wx{}", "x".repeat(16))),
                "WECHAT_APP_SECRET" => Some("x".repeat(32)),
                _ => other.filter(|(k, _)| *k == key).map(|(_, v)| v.to_owned()),
            })
        };
        let remote = "postgresql://app@db.invalid/demeter?sslmode=verify-full";
        assert!(parse(remote, None).is_ok());
        assert!(parse("postgresql://app@db.invalid/demeter", None).is_err());
        assert!(parse(remote, Some(("FLYWAY_USER", "migrator"))).is_err());
        assert!(parse(remote, Some(("DEMETER_WECHAT", "fake"))).is_err());
    }

    #[test]
    fn rejects_unsafe_configuration() {
        let parse = |vars: &[(&str, &str)]| {
            Config::parse(|key| vars.iter().find(|p| p.0 == key).map(|p| p.1.to_string()))
        };
        let db = (
            "DEMETER_DATABASE_URL",
            "postgresql://runner@127.0.0.1/phase1_sandbox",
        );
        let dev = ("DEMETER_ENV", "development");
        let fake = ("DEMETER_WECHAT", "fake");
        assert!(parse(&[db]).is_err());
        assert!(parse(&[db, fake]).is_err());
        assert!(parse(&[db, dev, fake]).is_ok());
        assert!(parse(&[db, dev, fake, ("DEMETER_MANAGEMENT", "0.0.0.0:3101")]).is_err());
        assert!(parse(&[db, dev, fake, ("DEMETER_BIND", "0.0.0.0:3100")]).is_err());
        assert!(
            parse(&[
                dev,
                fake,
                (
                    "DEMETER_DATABASE_URL",
                    "postgresql://runner@127.0.0.1/other"
                )
            ])
            .is_err()
        );
    }
}
