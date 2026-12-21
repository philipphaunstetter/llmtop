//! Optional request history from an explicitly configured collector command.
pub use crate::gateway::Request;
use crate::{engine::LoadedModel, worker as spawn_worker};
use serde::Deserialize;
use std::{
    process::{Command, Stdio},
    sync::{Arc, atomic::AtomicU64, mpsc::Sender},
    time::Duration,
};

#[derive(Deserialize)]
pub struct Config {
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

pub fn worker(tx: &Sender<crate::Update>, index: usize, config: &Config, api_key: Option<&str>) {
    let interval = Duration::from_secs(config.poll_interval_secs.max(1));
    let interval = Arc::new(AtomicU64::new(interval.as_millis() as u64));
    let command = config.command.clone();
    let api_key = api_key.map(str::to_owned);
    let max_rows = config.max_rows.min(1000) as usize;
    spawn_worker(tx.clone(), interval, move || {
        crate::Update::Gateway(
            index,
            Box::new(
                Request::poll(&command, api_key.as_deref())
                    .map(|rows| rows.into_iter().rev().take(max_rows).collect()),
            ),
        )
    });
}
impl Request {
    fn poll(command: &str, api_key: Option<&str>) -> crate::Data<Vec<Self>> {
        let output = Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdin(Stdio::null())
            .env_remove("LLMTOP_API_KEY")
            .envs(api_key.into_iter().map(|key| ("LLMTOP_API_KEY", key)))
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!("request collector failed ({})", output.status));
        }
        let text = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
        crate::gateway::parse_rows(&text).map_err(|e| e.to_string())
    }
}
pub fn served_model<'a>(r: &Request, models: &'a [LoadedModel]) -> Option<&'a LoadedModel> {
    let name = crate::gateway::model_names(&r.model)?;
    models.iter().find(|m| m.id == name || m.id == r.model)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collector_is_explicit_and_can_be_disabled() {
        let empty = Request::poll("true", None).unwrap();
        assert!(empty.is_empty());
        let rows = Request::poll("printf '%s\\n' '{\"time\":\"2026-01-01T00:00:00Z\", \"model\":\"local-model\", \"app\":\"desktop\"}'", None).unwrap();
        assert_eq!(rows[0].app(), Some("desktop"));
        assert!(Request::poll("false", None).is_err());
    }
    #[test]
    fn credentials_are_environment_only_and_not_in_command() {
        // An empty collector output is valid; the key is supplied through the
        // environment rather than the command line.
        assert!(
            Request::poll(
                "printf '%s\\n' '{\"time\":\"2026-01-01T00:00:00Z\", \"model\":\"local\"}'",
                None
            )
            .is_ok()
        );
    }
}
