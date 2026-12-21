//! Optional read-only request source. The CLI is independent of any particular
//! database vendor, gateway distribution, container name or user account.
use serde::{Deserialize, Serialize};

/// Engine families supported by the optional request-log contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Ollama,
    Sglang,
    Vllm,
    Omlx,
    Other,
}
impl std::fmt::Display for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ollama => "Ollama",
            Self::Sglang => "SGLang",
            Self::Vllm => "vLLM",
            Self::Omlx => "oMLX",
            Self::Other => "Other",
        })
    }
}
impl std::str::FromStr for Engine {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "ollama" => Ok(Self::Ollama),
            "sglang" => Ok(Self::Sglang),
            "vllm" => Ok(Self::Vllm),
            "omlx" => Ok(Self::Omlx),
            "other" => Ok(Self::Other),
            _ => Err("expected ollama, sglang, vllm, omlx or other".into()),
        }
    }
}

/// The portable record contract for a completed request. Prompt and response
/// bodies are intentionally not part of this contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub time: String,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub key_alias: Option<String>,
    pub model: String,
    #[serde(default)]
    pub route: Option<String>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub caller: Option<std::net::IpAddr>,
}
impl Request {
    pub fn app(&self) -> Option<&str> {
        self.app
            .as_deref()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    }
}
pub fn parse_rows(text: &str) -> anyhow::Result<Vec<Request>> {
    text.lines()
        .map(|line| serde_json::from_str::<Request>(line).map_err(anyhow::Error::new))
        .collect()
}
pub fn model_names(model: &str) -> Option<&str> {
    model
        .split_once('/')
        .and_then(|(provider, model)| {
            matches!(
                provider,
                "openai" | "hosted_vllm" | "vllm" | "sglang" | "ollama"
            )
            .then_some(model)
        })
        .or(Some(model))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_app_label_is_not_a_key_alias() {
        let r: Request = serde_json::from_str(r#"{"time":"2026-01-01T00:00:00Z", "model":"local", "app":"desktop", "key_alias":"shared", "input":10, "output":20}"#).unwrap();
        assert_eq!(r.app(), Some("desktop"));
        assert_eq!(r.key_alias.as_deref(), Some("shared"));
    }
    #[test]
    fn model_provider_prefixes_are_removed() {
        assert_eq!(model_names("openai/local-model"), Some("local-model"));
        assert_eq!(model_names("local-model"), Some("local-model"));
    }
    #[test]
    fn invalid_rows_are_reported() {
        assert!(
            parse_rows(
                r#"{"time":"2026-01-01T00:00:00Z", "model":"local", "input":10, "output":20}"#
            )
            .is_ok()
        );
        assert!(parse_rows(r#"{"model":"local", "input":10}"#).is_err());
    }
}
