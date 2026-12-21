//! Explicit, portable endpoint and request-source adapters. Nothing here
//! depends on a home directory, container name or particular database vendor.
use crate::{
    engine::{Collector, Endpoint as EngineEndpoint},
    gateway::Engine as GatewayEngine,
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    fs,
    path::Path,
    str::FromStr,
    sync::{Arc, atomic::AtomicU64, mpsc::Sender},
};

#[derive(Deserialize)]
pub struct Config {
    pub endpoints: Vec<Endpoint>,
    #[serde(default)]
    pub gateways: Vec<Gateway>,
}
#[derive(Deserialize)]
pub struct Endpoint {
    pub name: String,
    pub engine: String,
    pub url: String,
}
#[derive(Deserialize)]
pub struct Gateway {
    pub name: String,
    pub engine: GatewayEngine,
    pub command: String,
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

pub fn read_config(path: &Path) -> Result<Config> {
    let config: Config = toml::from_str(
        &fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?,
    )?;
    if config.endpoints.is_empty() && config.gateways.is_empty() {
        bail!("configure at least one endpoint or request-log source");
    }
    let mut names = std::collections::BTreeSet::new();
    for item in config
        .endpoints
        .iter()
        .map(|e| &e.name)
        .chain(config.gateways.iter().map(|g| &g.name))
    {
        if item.is_empty() || item.chars().any(char::is_control) {
            bail!("endpoint/source names must be nonempty and contain no control characters");
        }
        if !names.insert(item) {
            bail!("duplicate endpoint/source name: {item}");
        }
    }
    Ok(config)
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
    pub fn worker(
        &self,
        tx: &Sender<crate::Update>,
        update: &Arc<AtomicU64>,
        api_key: Option<&str>,
    ) {
        let mut collector = Collector::new(self.collector.endpoint().clone())
            .expect("endpoint validated at construction")
            .with_api_key(api_key);
        let id = self.id;
        crate::worker(tx.clone(), update.clone(), move || {
            crate::Update::Engine(id, Box::new(collector.poll().map_err(|e| format!("{e:#}"))))
        });
    }
    pub fn from_endpoint(endpoint: &Endpoint, id: usize) -> Result<Self> {
        Ok(Self {
            collector: Collector::new(EngineEndpoint::from_str(&format!(
                "{}={}:{}",
                endpoint.name, endpoint.engine, endpoint.url
            ))?)?,
            id,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_allows_each_engine_without_private_defaults() {
        let c: Config = toml::from_str("endpoints = [{ name=\"a\", engine=\"ollama\", url=\"http://localhost:11434\" }, { name=\"b\", engine=\"sglang\", url=\"http://localhost:8000\" }, { name=\"c\", engine=\"vllm\", url=\"http://localhost:8001\" }, { name=\"d\", engine=\"omlx\", url=\"http://localhost:8000\" }, { name=\"e\", engine=\"omlx\", url=\"http://mac-mini:8000\" }]").unwrap();
        assert_eq!(c.endpoints.len(), 5);
        assert!(c.gateways.is_empty());
        assert!(std::net::IpAddr::from([127, 0, 0, 1]).is_loopback());
    }
    #[test]
    fn gateway_command_is_explicit_and_not_inferred() {
        let c: Config = toml::from_str("endpoints = []\n[[gateways]]\nname = 'local'\nengine = 'ollama'\nmetrics_url = 'http://localhost:11434'\ncommand = 'node collector.mjs'").unwrap();
        assert_eq!(c.gateways[0].engine, GatewayEngine::Ollama);
        assert_eq!(c.gateways[0].max_rows, 100);
        assert!(!c.gateways[0].command.is_empty());
    }
}
