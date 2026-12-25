use crate::identity::wechat::Exchange;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use std::{
    env,
    net::{IpAddr, SocketAddr},
};

use crate::ocr::provider::Qwen;
pub enum Role {
    Api(Exchange),
    Worker(Qwen),
    Admin(crate::admin::Grant),
    Maintenance,
}
#[derive(Clone, Copy)]
pub enum Kind {
    Api,
    Worker,
    Admin,
    Maintenance,
}
impl Role {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Api(_) => Kind::Api,
            Self::Worker(_) => Kind::Worker,
            Self::Admin(_) => Kind::Admin,
            Self::Maintenance => Kind::Maintenance,
        }
    }
}

pub struct Config {
    pub bind: SocketAddr,
    pub management: SocketAddr,
    pub probe_key: Option<[u8; 32]>,
    pub database: PgConnectOptions,
    pub role: Role,
    pub root: std::path::PathBuf,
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
        let sandbox = development
            && local
            && bind.ip().is_loopback()
            && database.get_database() == Some("phase1_sandbox");
        let root = get("DEMETER_OCR_ROOT")
            .ok_or("missing DEMETER_OCR_ROOT")?
            .into();
        if !development && get("DEMETER_OCR_SHARED").as_deref() != Some("true") {
            return Err("production requires shared OCR storage");
        }
        let probe_key = match get("DEMETER_MANAGEMENT_TOKEN") {
            None if sandbox => None,
            Some(key) if key.len() >= 32 && key.bytes().all(|b| b.is_ascii_graphic()) => {
                Some(crate::admin::digest(&key))
            }
            _ if development => None,
            _ => return Err("set a private management token"),
        };
        let role_name = get("DEMETER_ROLE").unwrap_or_else(|| "api".into());
        if role_name != "api" && !bind.ip().is_loopback() {
            return Err("non-API listeners must be loopback");
        }
        let role = match role_name.as_str() {
            "admin" => {
                let grant = crate::admin::Grant::load(&get, !development)?;
                if Some(grant.key) == probe_key {
                    return Err("separate management and admin authentication");
                }
                Role::Admin(grant)
            }
            "maintenance" => Role::Maintenance,
            "worker" => {
                let provider = match get("DEMETER_OCR_PROVIDER").as_deref() {
                    Some("local") if sandbox => {
                        let port = get("DEMETER_TEST_PORT")
                            .and_then(|v| v.parse::<u16>().ok())
                            .filter(|p| *p > 0)
                            .ok_or("missing loopback provider port")?;
                        Qwen::new(Some(port), "synthetic".into())?
                    }
                    Some("qwen") => {
                        let key = get("DASHSCOPE_API_KEY")
                            .filter(|v| v.len() >= 20 && v.bytes().all(|b| b.is_ascii_graphic()))
                            .ok_or("missing Qwen credentials")?;
                        Qwen::new(None, key)?
                    }
                    _ => return Err("configure exactly one OCR provider"),
                };
                Role::Worker(provider)
            }
            "api" => Role::Api(match get("DEMETER_WECHAT").as_deref() {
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
                            s.len() >= 32
                                && s.len() <= 128
                                && s.bytes().all(|b| b.is_ascii_graphic())
                        })
                        .ok_or("invalid WECHAT_APP_SECRET")?;
                    Exchange::real(id, secret)
                        .map_err(|_| "WeChat adapter initialization failed")?
                }
                _ => return Err("invalid WeChat mode for this environment"),
            }),
            _ => return Err("invalid DEMETER_ROLE"),
        };
        Ok(Self {
            bind,
            management,
            probe_key,
            database,
            role,
            root,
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
                "DEMETER_MANAGEMENT_TOKEN" => Some("p".repeat(32)),
                "DEMETER_OCR_ROOT" => Some("/images".into()),
                "DEMETER_OCR_SHARED" => Some("true".into()),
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
            Config::parse(|key| {
                if key == "DEMETER_OCR_ROOT" {
                    Some("/images".into())
                } else {
                    vars.iter().find(|p| p.0 == key).map(|p| p.1.to_string())
                }
            })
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

#[cfg(test)]
mod roles {
    use super::*;
    #[test]
    fn worker_credentials_stay_out_of_api() {
        let parse = |role: &str, provider: Option<&str>| {
            Config::parse(|name| match name {
                "DEMETER_ROLE" => Some(role.into()),
                "DEMETER_OCR_PROVIDER" => provider.map(str::to_string),
                "DEMETER_DATABASE_URL" => Some("postgresql://worker@127.0.0.1/new".into()),
                "DEMETER_MANAGEMENT_TOKEN" => Some("p".repeat(32)),
                "DEMETER_OCR_ROOT" => Some("/images".into()),
                "DEMETER_OCR_SHARED" => Some("true".into()),
                "DASHSCOPE_API_KEY" => {
                    assert_eq!(role, "worker");
                    Some("x".repeat(32))
                }
                "WECHAT_APP_ID" => {
                    assert_eq!(role, "api");
                    Some(format!("wx{}", "x".repeat(16)))
                }
                "WECHAT_APP_SECRET" => {
                    assert_eq!(role, "api");
                    Some("y".repeat(32))
                }
                _ => None,
            })
        };
        assert!(parse("api", None).is_ok());
        assert!(parse("worker", Some("qwen")).is_ok());
        for provider in [None, Some("local"), Some("qwen,local")] {
            assert!(parse("worker", provider).is_err());
        }
    }
}
