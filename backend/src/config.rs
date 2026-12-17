use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub app_host: String,
    pub app_port: u16,
    pub worker_url: String,
    pub agy_bridge_url: String,
    pub agy_bridge_token: Option<String>,
    pub static_dir: Option<PathBuf>,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| env::var(key).ok())
    }

    pub fn from_lookup<F>(lookup: F) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let database_url = lookup("DATABASE_URL")
            .filter(|v| !v.trim().is_empty())
            .context("DATABASE_URL must be set")?;

        let app_host = lookup("APP_HOST")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "0.0.0.0".to_string());

        let app_port = match lookup("APP_PORT").filter(|v| !v.trim().is_empty()) {
            Some(raw) => raw
                .parse::<u16>()
                .with_context(|| format!("Invalid APP_PORT value: {raw}"))?,
            None => 8080,
        };

        let worker_url = lookup("WORKER_URL")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "http://career-ops-worker:3100".to_string());

        let agy_bridge_url = lookup("AGY_BRIDGE_URL")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "http://host.docker.internal:8099".to_string());

        let agy_bridge_token = lookup("AGY_BRIDGE_TOKEN").filter(|v| !v.trim().is_empty());

        let static_dir = lookup("STATIC_DIR")
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);

        Ok(Self {
            database_url,
            app_host,
            app_port,
            worker_url,
            agy_bridge_url,
            agy_bridge_token,
            static_dir,
        })
    }

    pub fn bind_addr(&self) -> Result<SocketAddr> {
        format!("{}:{}", self.app_host, self.app_port)
            .parse()
            .with_context(|| format!("Invalid bind address {}:{}", self.app_host, self.app_port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn loads_defaults_when_optional_vars_missing() {
        let env_map = HashMap::from([(
            "DATABASE_URL",
            "postgres://career:career@localhost:5432/career_hub",
        )]);
        let cfg = Config::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string())).unwrap();

        assert_eq!(cfg.app_host, "0.0.0.0");
        assert_eq!(cfg.app_port, 8080);
        assert_eq!(cfg.worker_url, "http://career-ops-worker:3100");
        assert_eq!(cfg.agy_bridge_url, "http://host.docker.internal:8099");
        assert!(cfg.agy_bridge_token.is_none());
        assert!(cfg.static_dir.is_none());
        assert_eq!(cfg.bind_addr().unwrap().port(), 8080);
    }

    #[test]
    fn loads_custom_values_from_env() {
        let env_map = HashMap::from([
            ("DATABASE_URL", "postgres://u:p@db:5432/app"),
            ("APP_HOST", "127.0.0.1"),
            ("APP_PORT", "18080"),
            ("WORKER_URL", "http://worker:3200"),
            ("AGY_BRIDGE_URL", "http://127.0.0.1:9000"),
            ("AGY_BRIDGE_TOKEN", "secret-token"),
            ("STATIC_DIR", "/app/static"),
        ]);
        let cfg = Config::from_lookup(|k| env_map.get(k).map(|v| (*v).to_string())).unwrap();

        assert_eq!(cfg.app_host, "127.0.0.1");
        assert_eq!(cfg.app_port, 18080);
        assert_eq!(cfg.worker_url, "http://worker:3200");
        assert_eq!(cfg.agy_bridge_url, "http://127.0.0.1:9000");
        assert_eq!(cfg.agy_bridge_token.as_deref(), Some("secret-token"));
        assert_eq!(cfg.static_dir, Some(PathBuf::from("/app/static")));
    }

    #[test]
    fn fails_without_database_url() {
        let res = Config::from_lookup(|_| None);
        assert!(res.is_err());
    }
}
