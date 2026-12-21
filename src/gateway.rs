//! Portable request metadata. Nothing here assumes a gateway or database schema.
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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

/// The fields we accept, display and (only with collect) persist. Legacy key
/// aliases and all other unknown fields are ignored, never written to disk.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Request {
    pub time: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caller: Option<std::net::IpAddr>,
    /// A binding assigned by llmtop, not by a collector.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

pub const ROW_BYTES: usize = 2048;

impl Request {
    pub fn parse(line: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(line.len() <= ROW_BYTES, "record exceeded {ROW_BYTES} bytes");
        let mut row: Self =
            serde_json::from_str(line).map_err(|_| anyhow::anyhow!("invalid record fields"))?;
        let time = OffsetDateTime::parse(&row.time, &Rfc3339)
            .map_err(|_| anyhow::anyhow!("invalid RFC 3339 timestamp"))?
            .to_offset(UtcOffset::UTC);
        anyhow::ensure!(
            (0..=9999).contains(&time.year()),
            "timestamp is outside the supported years"
        );
        row.time = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
            time.year(),
            u8::from(time.month()),
            time.day(),
            time.hour(),
            time.minute(),
            time.second(),
            time.nanosecond()
        );
        anyhow::ensure!(!row.model.trim().is_empty(), "missing model");
        let fields = [
            (Some(row.model.as_str()), 256),
            (row.app.as_deref(), 128),
            (row.route.as_deref(), 256),
            (row.status.as_deref(), 64),
            (row.endpoint.as_deref(), 128),
        ];
        anyhow::ensure!(
            fields.into_iter().all(|(value, max)| value
                .is_none_or(|s| s.len() <= max && !s.chars().any(char::is_control))),
            "record text was too long or contained control characters"
        );
        row.app = row.app.filter(|s| !s.trim().is_empty());
        Ok(row)
    }

    pub fn app(&self) -> Option<&str> {
        self.app.as_deref()
    }
}

pub fn model_name(model: &str) -> &str {
    model
        .split_once('/')
        .filter(|(provider, _)| {
            matches!(
                *provider,
                "openai" | "hosted_vllm" | "vllm" | "sglang" | "ollama" | "omlx"
            )
        })
        .map_or(model, |(_, alias)| alias)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_known_metadata_and_normalizes_timestamp() {
        let r = Request::parse(r#"{"time":"2026-01-01T01:02:00+01:00", "model":"local", "app":"desktop", "key_alias":"shared", "input":10, "output":20}"#).unwrap();
        assert_eq!(r.app(), Some("desktop"));
        assert_eq!(r.time, "2026-01-01T00:02:00.000000000Z");
        assert!(!serde_json::to_string(&r).unwrap().contains("shared"));
        assert!(Request::parse(r#"{"model":"local", "input":10}"#).is_err());
    }

    #[test]
    fn strips_only_known_provider_prefixes() {
        assert_eq!(model_name("openai/local-model"), "local-model");
        assert_eq!(model_name("local-model"), "local-model");
        assert_eq!(model_name("author/local-model"), "author/local-model");
    }
}
