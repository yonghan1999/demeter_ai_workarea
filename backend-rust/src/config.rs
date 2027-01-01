use crate::identity::wechat::Exchange;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use std::{
    env,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use crate::ocr::provider::Qwen;
pub enum Role {
    Api(SocketAddr, Exchange),
    Worker(Arc<Qwen>),
    Admin(SocketAddr, crate::admin::Grant),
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
            Self::Api(..) => Kind::Api,
            Self::Worker(_) => Kind::Worker,
            Self::Admin(..) => Kind::Admin,
            Self::Maintenance => Kind::Maintenance,
        }
    }
}

pub struct Service {
    pub database: PgConnectOptions,
    pub role: Role,
}

pub struct Config {
    pub services: Vec<Service>,
    pub jobs_enabled: bool,
    pub management: SocketAddr,
    pub probe_key: Option<[u8; 32]>,
    pub root: std::path::PathBuf,
}

type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

fn database(url: &str, development: bool) -> Result<PgConnectOptions, &'static str> {
    let database: PgConnectOptions = url.parse().map_err(|_| "invalid database configuration")?;
    if database.get_database().is_none()
        || database.get_options().is_some()
        || (!development
            && !local(&database)
            && !matches!(database.get_ssl_mode(), PgSslMode::VerifyFull))
    {
        return Err("use a named database and verify-full for remote production connections");
    }
    Ok(database)
}

fn local(database: &PgConnectOptions) -> bool {
    database
        .get_host()
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
        || database.get_socket().is_some()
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
        let (bind, management) = listeners(&get)?;
        let database = database(
            &get("DEMETER_DATABASE_URL").ok_or("missing DEMETER_DATABASE_URL")?,
            development,
        )?;
        let sandbox = development
            && local(&database)
            && bind.ip().is_loopback()
            && database.get_database() == Some("phase1_sandbox");
        let root = get("DEMETER_OCR_ROOT")
            .ok_or("missing DEMETER_OCR_ROOT")?
            .into();
        if !development && get("DEMETER_OCR_SHARED").as_deref() != Some("true") {
            return Err("production requires shared OCR storage");
        }
        let probe_key = management_token(&get).map(|key| crate::admin::digest(&key));
        if !development && probe_key.is_none() {
            return Err("set a private management token");
        }
        let role_name = get("DEMETER_ROLE").unwrap_or_else(|| "api".into());
        if !matches!(role_name.as_str(), "api" | "single") && !bind.ip().is_loopback() {
            return Err("non-API listeners must be loopback");
        }
        let role = match role_name.as_str() {
            "admin" => admin(&get, bind, probe_key, development)?,
            "maintenance" => Role::Maintenance,
            "worker" => Role::Worker(Arc::new(provider(&get, sandbox)?)),
            "api" | "single" => Role::Api(bind, exchange(&get, sandbox)?),
            _ => return Err("invalid DEMETER_ROLE"),
        };
        let mut config = Self {
            services: vec![Service { database, role }],
            jobs_enabled: true,
            management,
            probe_key,
            root,
        };
        if role_name == "single" {
            config.single(&get, bind, sandbox, development)?;
        } else if get("DEMETER_JOBS_ENABLED").is_some() {
            return Err("DEMETER_JOBS_ENABLED is only supported in single mode");
        }
        Ok(config)
    }

    fn single(
        &mut self,
        get: Env<'_>,
        bind: SocketAddr,
        sandbox: bool,
        development: bool,
    ) -> Result<(), &'static str> {
        self.jobs_enabled = get("DEMETER_JOBS_ENABLED")
            .and_then(|value| value.parse::<bool>().ok())
            .ok_or("single requires DEMETER_JOBS_ENABLED=true or false")?;
        self.add(
            get("DEMETER_WORKER_DATABASE_URL").ok_or("missing DEMETER_WORKER_DATABASE_URL")?,
            Role::Worker(Arc::new(provider(get, sandbox)?)),
            development,
        )?;
        self.add(
            get("DEMETER_MAINTENANCE_DATABASE_URL")
                .ok_or("missing DEMETER_MAINTENANCE_DATABASE_URL")?,
            Role::Maintenance,
            development,
        )?;
        if let Some(url) = get("DEMETER_ADMIN_DATABASE_URL") {
            let listen = addr(get, "DEMETER_ADMIN_BIND", "127.0.0.1:3103")?;
            if !listen.ip().is_loopback()
                || [0, bind.port(), self.management.port()].contains(&listen.port())
            {
                return Err("admin must use a separate loopback port");
            }
            self.add(
                url,
                admin(get, listen, self.probe_key, development)?,
                development,
            )?;
        } else if [
            "DEMETER_ADMIN_BIND",
            "DEMETER_ADMIN_ACCESS_TOKEN",
            "DEMETER_ADMIN_ACCESS",
            "DEMETER_ADMIN_SCOPE",
        ]
        .iter()
        .any(|name| get(name).is_some())
        {
            return Err("incomplete single administrator configuration");
        }
        Ok(())
    }

    fn add(&mut self, url: String, role: Role, development: bool) -> Result<(), &'static str> {
        let database = database(&url, development)?;
        let api = &self.services[0].database;
        if database.get_host() != api.get_host()
            || database.get_port() != api.get_port()
            || database.get_socket() != api.get_socket()
            || database.get_database() != api.get_database()
            || self
                .services
                .iter()
                .any(|s| s.database.get_username() == database.get_username())
        {
            return Err("single requires separate accounts on the same database");
        }
        self.services.push(Service { database, role });
        Ok(())
    }
}

fn addr(get: Env<'_>, key: &str, default: &str) -> Result<SocketAddr, &'static str> {
    get(key)
        .unwrap_or_else(|| default.to_owned())
        .parse::<SocketAddr>()
        .map_err(|_| "invalid bind address")
}

fn listeners(get: Env<'_>) -> Result<(SocketAddr, SocketAddr), &'static str> {
    let bind = addr(get, "DEMETER_BIND", "127.0.0.1:3100")?;
    let management = addr(get, "DEMETER_MANAGEMENT", "127.0.0.1:3101")?;
    if !management.ip().is_loopback()
        || management.port() == bind.port()
        || bind.port() == 0
        || management.port() == 0
    {
        return Err("management must use a separate loopback port");
    }
    Ok((bind, management))
}

fn management_token(get: Env<'_>) -> Option<String> {
    get("DEMETER_MANAGEMENT_TOKEN")
        .filter(|key| key.len() >= 32 && key.bytes().all(|b| b.is_ascii_graphic()))
}

pub fn probe_target(get: Env<'_>) -> Option<(SocketAddr, String)> {
    let (_, management) = listeners(get).ok()?;
    Some((management, management_token(get)?))
}

fn admin(
    get: Env<'_>,
    bind: SocketAddr,
    probe_key: Option<[u8; 32]>,
    development: bool,
) -> Result<Role, &'static str> {
    let grant = crate::admin::Grant::load(get, !development)?;
    if Some(grant.key) == probe_key {
        return Err("separate management and admin authentication");
    }
    Ok(Role::Admin(bind, grant))
}

fn provider(get: Env<'_>, sandbox: bool) -> Result<Qwen, &'static str> {
    match get("DEMETER_OCR_PROVIDER").as_deref() {
        Some("local") if sandbox => {
            let port = get("DEMETER_TEST_PORT")
                .and_then(|v| v.parse::<u16>().ok())
                .filter(|p| *p > 0)
                .ok_or("missing loopback provider port")?;
            Qwen::new(Some(port), "synthetic".into())
        }
        Some("qwen") => {
            let key = get("DASHSCOPE_API_KEY")
                .filter(|v| v.len() >= 20 && v.bytes().all(|b| b.is_ascii_graphic()))
                .ok_or("missing Qwen credentials")?;
            Qwen::new(None, key)
        }
        _ => Err("configure exactly one OCR provider"),
    }
}

fn exchange(get: Env<'_>, sandbox: bool) -> Result<Exchange, &'static str> {
    match get("DEMETER_WECHAT").as_deref() {
        Some("fake") if sandbox => Ok(Exchange::Local),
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
            Exchange::real(id, secret).map_err(|_| "WeChat adapter initialization failed")
        }
        _ => Err("invalid WeChat mode for this environment"),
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

    fn single(overrides: &[(&str, &str)]) -> Result<Config, &'static str> {
        Config::parse(|key| {
            if let Some((_, value)) = overrides.iter().find(|(k, _)| *k == key) {
                return (!value.is_empty()).then(|| value.to_string());
            }
            Some(match key {
                "DEMETER_ROLE" => "single".into(),
                "DEMETER_BIND" => "0.0.0.0:3100".into(),
                "DEMETER_DATABASE_URL" => "postgresql://app@127.0.0.1/new".into(),
                "DEMETER_WORKER_DATABASE_URL" => "postgresql://worker@127.0.0.1/new".into(),
                "DEMETER_MAINTENANCE_DATABASE_URL" => "postgresql://ops@127.0.0.1/new".into(),
                "DEMETER_JOBS_ENABLED" => "false".into(),
                "DEMETER_OCR_PROVIDER" => "qwen".into(),
                "DEMETER_OCR_ROOT" => "/images".into(),
                "DEMETER_OCR_SHARED" => "true".into(),
                "DEMETER_MANAGEMENT_TOKEN" => "p".repeat(32),
                "WECHAT_APP_ID" => format!("wx{}", "x".repeat(16)),
                "WECHAT_APP_SECRET" => "x".repeat(32),
                "DASHSCOPE_API_KEY" => "y".repeat(32),
                _ => return None,
            })
        })
    }

    #[test]
    fn paused_jobs_still_validate_all_roles() {
        let config = single(&[]).unwrap();
        assert!(!config.jobs_enabled);
        assert_eq!(config.services.len(), 3);
        assert!(
            single(&[("DEMETER_JOBS_ENABLED", "true")])
                .unwrap()
                .jobs_enabled
        );
        for invalid in [
            ("DEMETER_JOBS_ENABLED", ""),
            ("DEMETER_JOBS_ENABLED", "yes"),
            (
                "DEMETER_WORKER_DATABASE_URL",
                "postgresql://ops@127.0.0.1/new",
            ),
            (
                "DEMETER_WORKER_DATABASE_URL",
                "postgresql://worker@127.0.0.1/other",
            ),
            ("DEMETER_MAINTENANCE_DATABASE_URL", ""),
            ("DEMETER_ADMIN_ACCESS", "read"),
            ("DEMETER_OCR_PROVIDER", "local"),
            ("DASHSCOPE_API_KEY", ""),
            ("FLYWAY_USER", "migrator"),
        ] {
            assert!(single(&[invalid]).is_err(), "{}", invalid.0);
        }
    }

    #[test]
    fn single_requires_tls_for_every_remote_connection() {
        let mut overrides = [
            (
                "DEMETER_DATABASE_URL",
                "postgresql://app@db.invalid/new?sslmode=verify-full",
            ),
            (
                "DEMETER_WORKER_DATABASE_URL",
                "postgresql://worker@db.invalid/new?sslmode=verify-full",
            ),
            (
                "DEMETER_MAINTENANCE_DATABASE_URL",
                "postgresql://ops@db.invalid/new?sslmode=verify-full",
            ),
        ];
        assert!(single(&overrides).is_ok());
        overrides[1].1 = "postgresql://worker@db.invalid/new";
        assert!(single(&overrides).is_err());
    }

    #[test]
    fn single_keeps_admin_private_and_separate() {
        let mut admin = [
            (
                "DEMETER_ADMIN_DATABASE_URL",
                "postgresql://console@127.0.0.1/new",
            ),
            ("DEMETER_ADMIN_ACCESS", "read"),
            ("DEMETER_ADMIN_SCOPE", "sample"),
            (
                "DEMETER_ADMIN_ACCESS_TOKEN",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            ("DEMETER_ADMIN_BIND", "127.0.0.1:3103"),
        ];
        let config = single(&admin).unwrap();
        assert_eq!(config.services.len(), 4);
        for bind in ["0.0.0.0:3103", "127.0.0.1:3100", "127.0.0.1:3101"] {
            admin[4].1 = bind;
            assert!(single(&admin).is_err());
        }
        admin[3].1 = "pppppppppppppppppppppppppppppppp";
        assert!(single(&admin[..4]).is_err());
    }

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
