//! Read-only Ollama, vLLM and SGLang metrics adapters.
use anyhow::{Context, Result, bail};
use prometheus_parse::{Scrape, Value};
use reqwest::{
    Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Vllm,
    Sglang,
    Ollama,
    Omlx,
}
impl std::fmt::Display for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Vllm => "vLLM",
            Self::Sglang => "SGLang",
            Self::Ollama => "Ollama",
            Self::Omlx => "oMLX",
        })
    }
}
impl std::str::FromStr for Engine {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "vllm" => Self::Vllm,
            "sglang" => Self::Sglang,
            "ollama" => Self::Ollama,
            "omlx" => Self::Omlx,
            _ => bail!("expected vllm, sglang, ollama or omlx"),
        })
    }
}
#[derive(Clone)]
pub struct Endpoint {
    pub name: String,
    pub engine: Engine,
    url: Url,
}
impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint")
            .field("name", &self.name)
            .field("engine", &self.engine)
            .finish_non_exhaustive()
    }
}
impl Endpoint {
    pub fn url(&self) -> &Url {
        &self.url
    }
}
impl std::str::FromStr for Endpoint {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let (name, rest) = s
            .split_once('=')
            .context("expected NAME=ENGINE:http://HOST:PORT")?;
        let (engine, url) = rest
            .split_once(':')
            .context("expected ENGINE:http://HOST:PORT")?;
        anyhow::ensure!(
            !name.is_empty() && !name.chars().any(char::is_control),
            "empty endpoint name"
        );
        let engine = Engine::from_str(engine)?;
        let mut url = Url::parse(url).context("invalid metrics URL")?;
        anyhow::ensure!(
            ["http", "https"].contains(&url.scheme()) && url.host_str().is_some(),
            "URL must be HTTP(S) with a host"
        );
        anyhow::ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "URL must not contain credentials, query or fragment"
        );
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        Ok(Self {
            name: name.to_owned(),
            engine,
            url,
        })
    }
}
fn finite(n: f64) -> Option<f64> {
    if n.is_finite() { Some(n) } else { None }
}
fn integer(n: f64) -> Option<u64> {
    finite(n)
        .and_then(|n| (n.is_sign_positive() && n <= u64::MAX as f64).then_some(n as u64))
        .filter(|n| *n <= u64::MAX / 2)
}

#[derive(Clone, Debug)]
pub struct LoadedModel {
    pub id: String,
    pub max_model_len: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct Sample {
    pub models: Vec<LoadedModel>,
    pub running: Option<f64>,
    pub queued: Option<f64>,
    pub kv_fraction: Option<f64>,
    pub used_tokens: Option<u64>,
    pub pool_tokens: Option<u64>,
    pub input_tps: Option<f64>,
    pub output_tps: Option<f64>,
    pub mean_input: Option<f64>,
    pub mean_output: Option<f64>,
    pub mean_ttft: Option<f64>,
    pub mean_e2e: Option<f64>,
    pub completions: Option<f64>,
    pub token_source: &'static str,
}
#[derive(Debug, Clone, Copy)]
struct Counter {
    value: Option<u64>,
}
impl Counter {
    fn delta(&self, prev: &Self, at: Instant, prev_at: Instant) -> Option<f64> {
        let (a, b) = (self.value?, prev.value?);
        let secs = at.duration_since(prev_at).as_secs_f64();
        Some(a.saturating_sub(b) as f64 / secs)
    }
}
#[derive(Clone, Debug)]
pub struct Metrics {
    scrape: Scrape,
    engine: Option<Engine>,
    at: Instant,
}
impl Metrics {
    fn parse(reader: impl BufRead, at: Instant) -> Result<Self> {
        let lines = BufReader::new(reader)
            .lines()
            .map(|line| line.map_err(std::io::Error::other));
        let scrape = Scrape::parse(lines).context("invalid Prometheus scrape")?;
        Ok(Self {
            scrape,
            engine: None,
            at,
        })
    }
    fn series(&self, name: &str, filter: Option<(&str, &str)>) -> BTreeMap<String, f64> {
        let mut out = BTreeMap::new();
        for s in &self.scrape.samples {
            if s.metric != name {
                continue;
            }
            if let Some((k, v)) = filter
                && s.labels.get(k) != Some(v)
            {
                continue;
            }
            if let Some(n) = match &s.value {
                Value::Counter(n) | Value::Gauge(n) | Value::Untyped(n) => finite(*n),
                _ => None,
            } {
                out.entry(
                    s.labels
                        .get("model_name")
                        .map(str::to_owned)
                        .unwrap_or_else(|| "_aggregate".to_owned()),
                )
                .and_modify(|old: &mut f64| *old = old.max(n))
                .or_insert(n);
            }
        }
        out
    }
    fn counter(&self, name: &str, filter: Option<(&str, &str)>) -> Counter {
        let max = self
            .series(name, filter)
            .values()
            .copied()
            .fold(None, |acc: Option<f64>, n| {
                Some(acc.map_or(n, |prev| prev.max(n)))
            });
        Counter {
            value: max.and_then(integer),
        }
    }
    fn gauge(&self, name: &str, combine: impl Fn(f64, f64) -> f64) -> Option<f64> {
        let out = self.series(name, None);
        if out.is_empty() {
            return None;
        }
        out.values().copied().reduce(combine).and_then(finite)
    }
    fn histogram(&self, name: &str) -> (Option<u64>, Option<f64>) {
        let count = self.counter(&format!("{name}_count"), None).value;
        let sum = self.gauge(&format!("{name}_sum"), |a, b| a + b);
        (count, sum)
    }
    fn detect(samples: &[prometheus_parse::Sample]) -> Option<Engine> {
        let has = |p: &str| samples.iter().any(|s| s.metric.starts_with(p));
        if has("vllm:") {
            Some(Engine::Vllm)
        } else if has("sglang:") {
            Some(Engine::Sglang)
        } else if has("ollama_") {
            Some(Engine::Ollama)
        } else {
            None
        }
    }
    fn sample(&self, models: &[LoadedModel], previous: Option<&Metrics>, at: Instant) -> Sample {
        let engine = self.engine.expect("engine detected during parse");
        let mut out = Sample {
            models: models.to_vec(),
            running: None,
            queued: None,
            kv_fraction: None,
            used_tokens: None,
            pool_tokens: None,
            input_tps: None,
            output_tps: None,
            mean_input: None,
            mean_output: None,
            mean_ttft: None,
            mean_e2e: None,
            completions: None,
            token_source: "engine metrics",
        };
        match engine {
            Engine::Vllm => {
                out.running = self.gauge("vllm:num_requests_running", |a, b| a.max(b));
                out.queued = self.gauge("vllm:num_requests_waiting", |a, b| a.max(b));
                out.kv_fraction = self.gauge("vllm:kv_cache_usage_perc", |a, b| a.max(b));
                out.input_tps = rate(
                    &self.counter("vllm:prompt_tokens_total", None),
                    previous.map(|p| p.prompt()),
                    at,
                    previous.map_or(at, |p| p.at),
                );
                out.output_tps = rate(
                    &self.counter("vllm:generation_tokens_total", None),
                    previous.map(|p| p.generation()),
                    at,
                    previous.map_or(at, |p| p.at),
                );
                out.mean_input = hist_mean(self.histogram("vllm:request_prompt_tokens"));
                out.mean_output = hist_mean(self.histogram("vllm:request_generation_tokens"));
                out.mean_ttft = hist_mean(self.histogram("vllm:time_to_first_token_seconds"));
                out.mean_e2e = hist_mean(self.histogram("vllm:e2e_request_latency_seconds"));
                out.completions = self
                    .counter("vllm:request_success_total", None)
                    .value
                    .map(|n| n as f64);
                out.token_source = "token counters";
            }
            Engine::Sglang => {
                out.running = self.gauge("sglang:num_running_reqs", |a, b| a.max(b));
                out.queued = self.gauge("sglang:num_queue_reqs", |a, b| a.max(b));
                out.kv_fraction = self.gauge("sglang:token_usage", |a, b| a.max(b));
                out.used_tokens = integer(
                    self.gauge("sglang:kv_used_tokens", |a, b| a.max(b))
                        .unwrap_or(f64::NAN),
                );
                out.pool_tokens = self
                    .gauge("sglang:max_total_num_tokens", |a, b| a.max(b))
                    .and_then(integer);
                let decode = self.counter("sglang:realtime_tokens_total", Some(("mode", "decode")));
                let prefill = self.counter(
                    "sglang:realtime_tokens_total",
                    Some(("mode", "prefill_compute")),
                );
                out.output_tps = rate(
                    &decode,
                    previous.map(|p| p.decode()),
                    at,
                    previous.map_or(at, |p| p.at),
                );
                out.input_tps = rate(
                    &prefill,
                    previous.map(|p| p.prefill()),
                    at,
                    previous.map_or(at, |p| p.at),
                );
                out.mean_input = hist_mean(self.histogram("vllm:request_prompt_tokens"));
                out.mean_output = hist_mean(self.histogram("vllm:request_generation_tokens"));
                out.mean_ttft = hist_mean(self.histogram("sglang:ttft_seconds"));
                out.mean_e2e = hist_mean(self.histogram("sglang:e2e_request_latency_seconds"));
                out.completions = self
                    .counter("sglang:num_completed_reqs", None)
                    .value
                    .map(|n| n as f64);
                out.token_source = "scheduler counters";
            }
            Engine::Ollama => {
                out.running = self.gauge("ollama_requests_running_total", |a, b| a.max(b));
                out.queued = self.gauge("ollama_requests_waiting_total", |a, b| a.max(b));
                out.input_tps = rate(
                    &self.counter("ollama_prompt_tokens_total", None),
                    previous.map(|p| p.prompt()),
                    at,
                    previous.map_or(at, |p| p.at),
                );
                out.output_tps = rate(
                    &self.counter("ollama_prediction_tokens_total", None),
                    previous.map(|p| p.prediction()),
                    at,
                    previous.map_or(at, |p| p.at),
                );
                out.token_source = "Ollama token counters";
            }
            // oMLX samples are built from the admin JSON API, not /metrics.
            Engine::Omlx => {}
        }
        out
    }
    fn prompt(&self) -> Counter {
        self.counter("vllm:prompt_tokens_total", None)
            .override_counter(self.counter("ollama_prompt_tokens_total", None))
    }
    fn generation(&self) -> Counter {
        self.counter("vllm:generation_tokens_total", None)
            .override_counter(self.counter("ollama_prediction_tokens_total", None))
    }
    fn decode(&self) -> Counter {
        self.counter("sglang:realtime_tokens_total", Some(("mode", "decode")))
    }
    fn prefill(&self) -> Counter {
        self.counter(
            "sglang:realtime_tokens_total",
            Some(("mode", "prefill_compute")),
        )
    }
    fn prediction(&self) -> Counter {
        self.counter("ollama_prediction_tokens_total", None)
    }
}
impl Counter {
    fn override_counter(self, other: Counter) -> Counter {
        if self.value.is_some() { self } else { other }
    }
}
fn rate(now: &Counter, prev: Option<Counter>, at: Instant, prev_at: Instant) -> Option<f64> {
    let prev = prev?;
    match (now.value, prev.value) {
        (Some(a), Some(b)) if a == b => Some(0.0),
        (Some(_), Some(_)) => now.delta(&prev, at, prev_at),
        _ => None,
    }
}
fn hist_mean(value: (Option<u64>, Option<f64>)) -> Option<f64> {
    let (count, sum) = value;
    let count = count? as f64;
    if count > 0.0 {
        finite(sum?)
            .filter(|sum| *sum >= 0.0)
            .map(|sum| sum / count)
    } else {
        None
    }
}

/// Polls metrics at most once every two seconds. Engine selection is explicit.
pub struct Collector {
    endpoint: Endpoint,
    client: Client,
    api_key: Option<String>,
    previous: Option<Metrics>,
    omlx_prev: Option<(u64, u64, u64, Instant)>,
    models_at: Option<Instant>,
    models: Vec<LoadedModel>,
}
impl Collector {
    pub fn new(endpoint: Endpoint) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("llmtop/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(2))
            .redirect(Policy::none())
            .build()?;
        Ok(Self {
            endpoint,
            client,
            api_key: None,
            previous: None,
            omlx_prev: None,
            models_at: None,
            models: Vec::new(),
        })
    }
    pub fn with_api_key(mut self, api_key: Option<&str>) -> Self {
        self.api_key = api_key.map(str::to_owned);
        self
    }
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
    pub fn name(&self) -> &str {
        &self.endpoint.name
    }
    pub fn engine(&self) -> Engine {
        self.endpoint.engine
    }
    pub fn poll(&mut self) -> Result<Sample> {
        if self.endpoint.engine == Engine::Omlx {
            return self.poll_omlx();
        }
        let at = Instant::now();
        let reader = self.scrape()?;
        let mut metrics = Metrics::parse(reader, at)?;
        let engine = Metrics::detect(&metrics.scrape.samples)
            .or(Some(self.endpoint.engine))
            .context("endpoint returned a recognized engine's metrics")?;
        metrics.engine = Some(engine);
        anyhow::ensure!(
            engine == self.endpoint.engine,
            "configured {} metrics did not match scrape",
            self.endpoint.engine
        );
        let previous = self.previous.take();
        self.refresh_models(at)?;
        let sample = metrics.sample(&self.models, previous.as_ref(), at);
        self.previous = Some(metrics);
        Ok(sample)
    }
    fn refresh_models(&mut self, at: Instant) -> Result<()> {
        if self
            .models_at
            .is_some_and(|t| at.duration_since(t) < Duration::from_secs(30))
        {
            return Ok(());
        }
        self.models_at = Some(at);
        // Model lists are best-effort: an engine without /v1/models or
        // /api/ps still reports useful metrics. Keep the previous list.
        let loaded = if self.endpoint.engine == Engine::Ollama {
            self.ollama_loaded()
        } else {
            self.v1_loaded()
        };
        match loaded {
            Ok(models) => self.models = models,
            Err(e) => eprintln!("model list unavailable: {e:#}"),
        }
        Ok(())
    }
    fn v1_loaded(&self) -> Result<Vec<LoadedModel>> {
        let url = self.endpoint.url.join("v1/models")?;
        let response: Models = self.json(&url)?;
        Ok(response
            .data
            .into_iter()
            .map(|d| LoadedModel {
                id: d.id,
                max_model_len: d.max_model_len,
            })
            .collect())
    }
    fn ollama_loaded(&self) -> Result<Vec<LoadedModel>> {
        let url = self.endpoint.url.join("api/ps")?;
        let response: OllamaModels = self.json(&url)?;
        Ok(response
            .models
            .into_iter()
            .map(|m| LoadedModel {
                id: m.id,
                max_model_len: m.max_model_len,
            })
            .collect())
    }
    fn scrape(&self) -> Result<BufReader<std::io::Cursor<Vec<u8>>>> {
        let url = self.endpoint.url.join("metrics")?;
        let response = self.get(&url)?;
        let bytes = response.bytes()?;
        if bytes.len() > 8 * 1024 * 1024 {
            bail!("metrics response exceeded 8 MiB")
        }
        Ok(BufReader::new(std::io::Cursor::new(bytes.to_vec())))
    }
    fn get(&self, url: &Url) -> Result<Response> {
        let mut request = self.client.get(url.clone());
        if let Some(key) = &self.api_key
            && let Ok(value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
        {
            request = request.header(reqwest::header::AUTHORIZATION, value);
        }
        let response = request.send()?;
        anyhow::ensure!(
            response.status().is_success(),
            "{} returned HTTP {}",
            url,
            response.status()
        );
        Ok(response)
    }
    fn json<T: serde::de::DeserializeOwned>(&self, url: &Url) -> Result<T> {
        Ok(self.get(url)?.json()?)
    }
}
#[derive(Deserialize)]
struct Models {
    data: Vec<Model>,
}
#[derive(Deserialize)]
struct Model {
    id: String,
    max_model_len: Option<u64>,
}
#[derive(Deserialize)]
struct OllamaModels {
    models: Vec<OllamaLoadedModel>,
}
#[derive(Deserialize)]
struct OllamaLoadedModel {
    id: String,
    max_model_len: Option<u64>,
}
/// oMLX admin API payloads (metadata only; no prompts or responses).
#[derive(Deserialize)]
struct Activity {
    #[serde(default)]
    active_models: ActivityModels,
}
#[derive(Deserialize, Default)]
struct ActivityModels {
    #[serde(default)]
    total_active_requests: Option<u64>,
    #[serde(default)]
    total_waiting_requests: Option<u64>,
    #[serde(default)]
    model_memory_used: Option<u64>,
    #[serde(default)]
    model_memory_max: Option<u64>,
}
#[derive(Deserialize, Default)]
struct Stats {
    #[serde(default)]
    total_prompt_tokens: u64,
    #[serde(default)]
    total_completion_tokens: u64,
    #[serde(default)]
    total_requests: u64,
}
impl Collector {
    /// oMLX has no Prometheus endpoint; poll its admin stats instead.
    fn poll_omlx(&mut self) -> Result<Sample> {
        let at = Instant::now();
        let activity_url = self.endpoint.url.join("admin/api/activity")?;
        let stats_url = self.endpoint.url.join("admin/api/stats")?;
        let activity: Activity = self.json(&activity_url)?;
        let stats: Stats = self.json(&stats_url)?;
        self.refresh_models(at)?;
        let running = activity
            .active_models
            .total_active_requests
            .map(|v| v as f64);
        let queued = activity
            .active_models
            .total_waiting_requests
            .map(|v| v as f64);
        let kv_fraction = match (
            activity.active_models.model_memory_used,
            activity.active_models.model_memory_max,
        ) {
            (Some(used), Some(max)) if max > 0 => Some(used as f64 / max as f64),
            _ => None,
        };
        let (input_tps, output_tps, completions) = match self.omlx_prev.take() {
            Some((prev_prompt, prev_completion, prev_requests, prev_at)) => {
                let secs = at.duration_since(prev_at).as_secs_f64().max(0.001);
                (
                    Some(stats.total_prompt_tokens.saturating_sub(prev_prompt) as f64 / secs),
                    Some(
                        stats
                            .total_completion_tokens
                            .saturating_sub(prev_completion) as f64
                            / secs,
                    ),
                    Some(stats.total_requests.saturating_sub(prev_requests) as f64 / secs),
                )
            }
            None => (None, None, None),
        };
        self.omlx_prev = Some((
            stats.total_prompt_tokens,
            stats.total_completion_tokens,
            stats.total_requests,
            at,
        ));
        let requests = stats.total_requests as f64;
        Ok(Sample {
            models: self.models.clone(),
            running,
            queued,
            kv_fraction,
            used_tokens: None,
            pool_tokens: None,
            input_tps,
            output_tps,
            mean_input: (requests > 0.0).then(|| stats.total_prompt_tokens as f64 / requests),
            mean_output: (requests > 0.0).then(|| stats.total_completion_tokens as f64 / requests),
            mean_ttft: None,
            mean_e2e: None,
            completions,
            token_source: "oMLX admin stats",
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;
    fn metrics(text: &str) -> Metrics {
        let mut m = Metrics::parse(text.as_bytes(), Instant::now()).unwrap();
        m.engine = Metrics::detect(&m.scrape.samples);
        m
    }
    fn at_metrics(text: &str, at: Instant) -> Metrics {
        let mut m = Metrics::parse(text.as_bytes(), at).unwrap();
        m.engine = Metrics::detect(&m.scrape.samples);
        m
    }
    #[test]
    fn endpoint_parsing_requires_explicit_engine_and_safe_url() {
        let e = Endpoint::from_str("local=ollama:http://localhost:11434").unwrap();
        assert_eq!(e.engine, Engine::Ollama);
        assert!(Endpoint::from_str("local=http://localhost:11434").is_err());
        assert!(Endpoint::from_str("local=other:http://localhost:11434").is_err());
        assert!(Endpoint::from_str("local=vllm:http://user:pass@localhost:8000").is_err());
    }

    #[test]
    fn omlx_admin_payloads_parse() {
        let activity: Activity = serde_json::from_str(
            r#"{"active_models": {"total_active_requests": 3, "total_waiting_requests": 1, "model_memory_used": 40, "model_memory_max": 64}}"#,
        )
        .unwrap();
        assert_eq!(activity.active_models.total_active_requests, Some(3));
        assert_eq!(activity.active_models.total_waiting_requests, Some(1));
        let stats: Stats = serde_json::from_str(
            r#"{"total_prompt_tokens": 100, "total_completion_tokens": 50, "total_requests": 4, "avg_prefill_tps": 12.0}"#,
        )
        .unwrap();
        assert_eq!(stats.total_prompt_tokens, 100);
        assert_eq!(stats.total_requests, 4);
        assert_eq!(Engine::from_str("omlx").unwrap(), Engine::Omlx);
    }
    #[test]
    fn vllm_rates_and_hist_means() {
        let a = metrics(
            "# TYPE vllm:num_requests_running gauge\nvllm:num_requests_running{model_name=\"m\"} 1\nvllm:num_requests_waiting{model_name=\"m\"} 2\nvllm:prompt_tokens_total 100\nvllm:generation_tokens_total 20\n# TYPE vllm:request_prompt_tokens histogram\nvllm:request_prompt_tokens_count 2\nvllm:request_prompt_tokens_sum 200\nvllm:request_generation_tokens_count 2\nvllm:request_generation_tokens_sum 8\n# TYPE vllm:kv_cache_usage_perc gauge\nvllm:kv_cache_usage_perc .25\n",
        );
        let b = at_metrics(
            "vllm:num_requests_running 3\nvllm:num_requests_waiting 4\nvllm:prompt_tokens_total 160\nvllm:generation_tokens_total 50\nvllm:kv_cache_usage_perc .75\n",
            Instant::now() + Duration::from_secs(10),
        );
        let before = a.sample(&[], None, Instant::now());
        let after = b.sample(&[], Some(&a), Instant::now() + Duration::from_secs(10));
        assert_eq!(after.running, Some(3.0));
        assert_eq!(after.queued, Some(4.0));
        assert_eq!(after.kv_fraction, Some(0.75));
        assert!((after.input_tps.unwrap() - 6.0).abs() < 0.05);
        assert!((after.output_tps.unwrap() - 3.0).abs() < 0.05);
        assert_eq!(before.mean_input, Some(100.0));
        assert_eq!(before.mean_output, Some(4.0));
    }
    #[test]
    fn sglang_scheduler_modes() {
        let a = metrics(
            "sglang:num_running_reqs 2\nsglang:num_queue_reqs 1\nsglang:realtime_tokens_total{mode=\"prefill_compute\"} 100\nsglang:realtime_tokens_total{mode=\"decode\"} 20\nsglang:token_usage 0.2\nsglang:max_total_num_tokens 1000\n",
        );
        let b = at_metrics(
            "sglang:num_running_reqs 3\nsglang:num_queue_reqs 0\nsglang:realtime_tokens_total{mode=\"prefill_compute\"} 150\nsglang:realtime_tokens_total{mode=\"decode\"} 40\nsglang:token_usage 0.4\nsglang:max_total_num_tokens 1000\n",
            Instant::now() + Duration::from_secs(5),
        );
        let s = b.sample(&[], Some(&a), Instant::now() + Duration::from_secs(5));
        assert!((s.input_tps.unwrap() - 10.0).abs() < 0.05);
        assert!((s.output_tps.unwrap() - 4.0).abs() < 0.05);
        assert_eq!(s.pool_tokens, Some(1000));
    }
    #[test]
    fn reset_missing_and_fresh_data_are_not_zero() {
        let a = metrics("vllm:prompt_tokens_total 100\nvllm:generation_tokens_total 20\n");
        let b = metrics("vllm:prompt_tokens_total 10\nvllm:generation_tokens_total 5\n");
        let s = b.sample(&[], Some(&a), Instant::now());
        assert_eq!(s.input_tps, Some(0.0));
        assert_eq!(s.output_tps, Some(0.0));
        let missing = metrics("vllm:num_requests_running 1\n").sample(&[], None, Instant::now());
        assert_eq!(missing.queued, None);
        assert_eq!(missing.mean_ttft, None);
    }
    #[test]
    fn ollama_uses_named_token_counters() {
        let a = metrics(
            "ollama_requests_running_total 1\nollama_requests_waiting_total 0\n# TYPE ollama_prompt_tokens_total counter\nollama_prompt_tokens_total 100\nollama_prediction_tokens_total 20\n",
        );
        let b = at_metrics(
            "ollama_requests_running_total 2\nollama_requests_waiting_total 1\nollama_prompt_tokens_total 130\nollama_prediction_tokens_total 30\n",
            Instant::now() + Duration::from_secs(1),
        );
        let s = b.sample(&[], Some(&a), Instant::now() + Duration::from_secs(1));
        assert_eq!(s.running, Some(2.0));
        assert_eq!(s.queued, Some(1.0));
        assert!((s.input_tps.unwrap() - 30.0).abs() < 0.05);
        assert!((s.output_tps.unwrap() - 10.0).abs() < 0.05);
    }
    #[test]
    fn ollama_inflight_is_a_fallback_not_a_token_rate() {
        let text = "# TYPE ollama_memory_tokens_count gauge\nollama_memory_tokens_count{kind=\"prompt\"} 100\nollama_memory_tokens_count{kind=\"prediction\"} 20\n# TYPE ollama_requests_running_total counter\nollama_requests_running_total 2\nollama_requests_waiting_total 1\n";
        let a = metrics(text);
        let b = at_metrics(
            &text
                .replace("total 2\n", "total 3\n")
                .replace("prompt\"} 100", "prompt\"} 130"),
            Instant::now() + Duration::from_secs(1),
        );
        let s = b.sample(&[], Some(&a), Instant::now() + Duration::from_secs(1));
        assert_eq!(s.running, Some(3.0));
        // In-flight token gauges are not token counters; rates stay unavailable.
        assert!(s.input_tps.is_none());
        assert!(s.output_tps.is_none());
    }
    #[test]
    fn configured_engine_does_not_get_replaced_by_unknown_prefix() {
        let e = Endpoint::from_str("local=ollama:http://localhost:11434").unwrap();
        assert_eq!(Metrics::detect(&[]), None);
        assert_eq!(e.engine, Engine::Ollama);
        let mut unknown = metrics("# Another engine metric\nfoo_requests_total 2\n");
        unknown.engine = Some(Engine::Vllm);
        let unknown = unknown.sample(&[], None, Instant::now());
        assert_eq!(unknown.running, None);
    }
}
