//! Explicit endpoint configuration and worker setup.
use crate::{
    engine::{Collector, Endpoint as EngineEndpoint},
    gateway::Engine as GatewayEngine,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::File,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, atomic::AtomicU64, mpsc::SyncSender},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub endpoints: Vec<Endpoint>,
    #[serde(default)]
    pub gateways: Vec<Gateway>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub name: String,
    pub engine: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_file: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gateway {
    pub name: String,
    pub engine: GatewayEngine,
    pub command: String,
    pub endpoint: Option<String>,
    #[serde(default = "default_poll")]
    pub poll_interval_secs: u64,
    #[serde(default = "default_limit")]
    pub max_rows: u64,
}
fn default_poll() -> u64 {
    5
}
fn default_limit() -> u64 {
    100
}

/// Name rules for endpoints and sources: 1–128 bytes, no '=' and no control
/// characters. Shared with scan's key-file naming so a configured name is
/// always usable (or safely rejected) as a file name.
pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 128
        && !name.contains('=')
        && !name.chars().any(char::is_control)
}

pub fn read_config(path: &Path) -> Result<Config> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let text = String::from_utf8(crate::http::read_bounded(file, 1024 * 1024)?)
        .context("config must be UTF-8 TOML")?;
    let mut config: Config = toml::from_str(&text).map_err(|e| {
        let line = e.span().map_or(1, |s| {
            text.as_bytes()[..s.start.min(text.len())]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                + 1
        });
        anyhow::anyhow!(
            "invalid config in {} near line {line}; see `llmtop --init`",
            path.display()
        )
    })?;
    for endpoint in &mut config.endpoints {
        if let Some(key) = &mut endpoint.api_key_file
            && key.is_relative()
        {
            *key = path.parent().unwrap_or_else(|| Path::new(".")).join(&*key);
        }
    }
    config.validate()?;
    Ok(config)
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.endpoints.is_empty() || !self.gateways.is_empty(),
            "configure at least one endpoint or request-log source"
        );
        let mut names = BTreeSet::new();
        for name in self
            .endpoints
            .iter()
            .map(|e| &e.name)
            .chain(self.gateways.iter().map(|g| &g.name))
        {
            ensure!(
                valid_name(name),
                "endpoint/source names must be 1–128 bytes without '=' or control characters"
            );
            ensure!(names.insert(name), "duplicate endpoint/source name: {name}");
        }
        for gateway in &self.gateways {
            ensure!(
                !gateway.command.trim().is_empty(),
                "request source {} has no command",
                gateway.name
            );
            if let Some(name) = &gateway.endpoint {
                ensure!(
                    self.endpoints.iter().any(|e| e.name == *name),
                    "request source {} must reference a configured endpoint",
                    gateway.name
                );
            }
        }
        Ok(())
    }
}

pub struct Source {
    collector: Collector,
    id: usize,
}
impl Source {
    pub fn name(&self) -> &str {
        self.collector.name()
    }
    pub fn engine(&self) -> GatewayEngine {
        match self.collector.engine() {
            crate::engine::Engine::Vllm => GatewayEngine::Vllm,
            crate::engine::Engine::Sglang => GatewayEngine::Sglang,
            crate::engine::Engine::Ollama => GatewayEngine::Ollama,
            crate::engine::Engine::Omlx => GatewayEngine::Omlx,
        }
    }
    pub fn worker(self, tx: &SyncSender<crate::Update>, update: &Arc<AtomicU64>) {
        let Self { mut collector, id } = self;
        crate::worker(tx.clone(), update.clone(), move || {
            crate::Update::Engine(id, Box::new(collector.poll().map_err(|e| format!("{e:#}"))))
        });
    }
    pub fn from_endpoint(endpoint: &Endpoint, id: usize, cli_key: Option<&str>) -> Result<Self> {
        ensure!(
            cli_key.is_none() || endpoint.api_key_file.is_none(),
            "choose one API key file for {}",
            endpoint.name
        );
        let config_key = endpoint
            .api_key_file
            .as_deref()
            .map(crate::http::read_key)
            .transpose()
            .with_context(|| format!("API key file for {}", endpoint.name))?;
        let parsed = EngineEndpoint::from_str(&format!(
            "{}={}:{}",
            endpoint.name, endpoint.engine, endpoint.url
        ))?;
        Ok(Self {
            collector: Collector::new(parsed, config_key.as_deref().or(cli_key))?,
            id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_is_valid_and_portable() {
        let c: Config = toml::from_str(crate::EXAMPLE_CONFIG).unwrap();
        assert!(c.validate().is_ok());
        assert!(
            c.endpoints
                .iter()
                .all(|endpoint| endpoint.api_key_file.is_none())
        );
    }

    #[test]
    fn gateway_only_is_valid_but_a_missing_binding_is_not() {
        let mut c: Config = toml::from_str(
            "[[gateways]]\nname = 'local'\nengine = 'other'\ncommand = 'node collector.mjs'",
        )
        .unwrap();
        assert!(c.validate().is_ok());
        assert_eq!(c.gateways[0].max_rows, 100);
        c.gateways[0].endpoint = Some("missing".into());
        assert!(c.validate().is_err());
    }
}
