//! Read-only Ollama, vLLM, SGLang and oMLX metrics adapters.
use crate::http;
use anyhow::{Context, Result, bail};
use prometheus_parse::{Scrape, Value};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header::{AUTHORIZATION, HeaderValue},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::BufRead,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Vllm,
    Sglang,
    Ollama,
    Omlx,
}
impl Engine {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Vllm => "vllm",
            Self::Sglang => "sglang",
            Self::Ollama => "ollama",
            Self::Omlx => "omlx",
        }
    }

    pub fn from_metric(name: &str) -> Option<Self> {
        [
            ("vllm:", Self::Vllm),
            ("sglang:", Self::Sglang),
            ("ollama_", Self::Ollama),
        ]
        .into_iter()
        .find_map(|(prefix, engine)| name.starts_with(prefix).then_some(engine))
    }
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
#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub models: Vec<LoadedModel>,
    pub running: Option<f64>,
    pub queued: Option<f64>,
    pub kv_fraction: Option<f64>,
    pub model_memory: Option<(u64, Option<u64>)>,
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
        let change = self.value?.checked_sub(prev.value?)?;
        let secs = at.checked_duration_since(prev_at)?.as_secs_f64();
        (secs > 0.0).then(|| change as f64 / secs)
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
        let scrape = Scrape::parse(reader.lines()).context("invalid Prometheus scrape")?;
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
        let count = self
            .gauge(&format!("{name}_count"), |a, b| a + b)
            .and_then(integer);
        let sum = self.gauge(&format!("{name}_sum"), |a, b| a + b);
        (count, sum)
    }
    fn detect(samples: &[prometheus_parse::Sample]) -> Option<Engine> {
        let mut engines = samples
            .iter()
            .filter_map(|s| Engine::from_metric(&s.metric));
        let first = engines.next()?;
        engines.all(|engine| engine == first).then_some(first)
    }
    fn sample(&self, models: &[LoadedModel], previous: Option<&Metrics>, at: Instant) -> Sample {
        let engine = self.engine.expect("engine detected during parse");
        let mut out = Sample {
            models: models.to_vec(),
            token_source: "engine metrics",
            ..Default::default()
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
                out.token_source = "scheduler counters (uncached prefill / decode)";
                if out.input_tps.is_none()
                    && out.output_tps.is_none()
                    && let Some(prev) = previous
                {
                    let delta = |name| {
                        self.counter(name, None)
                            .delta(&prev.counter(name, None), at, prev.at)
                    };
                    out.input_tps = delta("sglang:prompt_tokens_total");
                    out.output_tps = delta("sglang:generation_tokens_total");
                    out.token_source = "request token counters";
                }
                out.mean_input = hist_mean(self.histogram("sglang:prompt_tokens_histogram"));
                out.mean_output = hist_mean(self.histogram("sglang:generation_tokens_histogram"));
                out.mean_ttft = hist_mean(self.histogram("sglang:time_to_first_token_seconds"))
                    .or_else(|| hist_mean(self.histogram("sglang:ttft_seconds")));
                out.mean_e2e = hist_mean(self.histogram("sglang:e2e_request_latency_seconds"));
                out.completions = self
                    .counter("sglang:num_requests_total", None)
                    .override_counter(self.counter("sglang:num_completed_reqs", None))
                    .value
                    .map(|n| n as f64);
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
    now.delta(&prev?, at, prev_at)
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

/// Each HTTP request has a two-second deadline. Engine selection is explicit.
pub struct Collector {
    endpoint: Endpoint,
    client: Client,
    auth: Option<HeaderValue>,
    previous: Option<Metrics>,
    omlx_prev: Option<(OmlxStats, Instant)>,
    omlx_admin_fallback: bool,
    /// Set once the activity endpoint answers 401/403/404 (sub key or old
    /// build): live rates stay off for the collector lifetime.
    omlx_activity_unavailable: bool,
    models_at: Option<Instant>,
    models: Vec<LoadedModel>,
}
impl Collector {
    pub fn new(endpoint: Endpoint, api_key: Option<&str>) -> Result<Self> {
        let auth = api_key
            .map(|key| http::bearer(endpoint.url(), key))
            .transpose()?;
        Ok(Self {
            endpoint,
            client: http::client(Duration::from_secs(2))?,
            auth,
            previous: None,
            omlx_prev: None,
            omlx_admin_fallback: false,
            omlx_activity_unavailable: false,
            models_at: None,
            models: Vec::new(),
        })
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
        let metrics = self.fetch("metrics")?;
        if self.endpoint.engine == Engine::Ollama && metrics.status() == StatusCode::NOT_FOUND {
            if self
                .models_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
            {
                self.models = self.ollama_loaded()?;
                self.models_at = Some(at);
            }
            self.previous = None;
            return Ok(Sample {
                models: self.models.clone(),
                token_source: "Ollama /api/ps (models only)",
                ..Default::default()
            });
        }
        let bytes = http::body(Self::check_status(metrics, "metrics")?, http::METRICS_BYTES)?;
        let mut metrics = Metrics::parse(bytes.as_slice(), at)?;
        let engine = Metrics::detect(&metrics.scrape.samples)
            .context("no unambiguous supported metrics returned")?;
        metrics.engine = Some(engine);
        anyhow::ensure!(
            engine == self.endpoint.engine,
            "configured {} metrics did not match scrape",
            self.endpoint.engine
        );
        self.refresh_models(at);
        let sample = metrics.sample(&self.models, self.previous.as_ref(), at);
        self.previous = Some(metrics);
        Ok(sample)
    }
    fn refresh_models(&mut self, at: Instant) {
        if self
            .models_at
            .is_some_and(|t| at.duration_since(t) < Duration::from_secs(30))
        {
            return;
        }
        self.models_at = Some(at);
        // Model metadata is best-effort; do not corrupt an active terminal with logs.
        let loaded = if self.endpoint.engine == Engine::Ollama {
            self.ollama_loaded()
        } else {
            self.v1_loaded()
        };
        if let Ok(models) = loaded {
            self.models = models;
        }
    }
    fn v1_loaded(&self) -> Result<Vec<LoadedModel>> {
        let response: Models = self.json("v1/models")?;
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
        let response: OllamaModels = self.json("api/ps")?;
        Ok(response
            .models
            .into_iter()
            .map(|m| LoadedModel {
                id: m.id,
                max_model_len: m.max_model_len,
            })
            .collect())
    }
    fn fetch(&self, path: &str) -> Result<Response> {
        let mut request = self.client.get(self.endpoint.url.join(path)?);
        if let Some(value) = &self.auth {
            request = request.header(AUTHORIZATION, value.clone());
        }
        request.send().map_err(|e| e.without_url().into())
    }
    fn check_status(response: Response, path: &str) -> Result<Response> {
        anyhow::ensure!(
            response.status().is_success(),
            "{path} returned HTTP {}",
            response.status()
        );
        Ok(response)
    }
    fn json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        Self::decode(Self::check_status(self.fetch(path)?, path)?)
    }
    fn decode<T: serde::de::DeserializeOwned>(response: Response) -> Result<T> {
        serde_json::from_slice(&http::body(response, http::JSON_BYTES)?).map_err(|e| {
            anyhow::anyhow!(
                "invalid engine JSON (line {}, column {})",
                e.line(),
                e.column()
            )
        })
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
    #[serde(rename = "name")]
    id: String,
    max_model_len: Option<u64>,
}
/// Older oMLX builds put gauges under `active_models` in the admin API.
/// Current builds also carry live per-request rows there; `models` is
/// parsed leniently so a malformed activity payload can never fail the
/// required status parse.
#[derive(Deserialize, Default)]
struct OmlxActivity {
    total_active_requests: Option<u64>,
    total_waiting_requests: Option<u64>,
    model_memory_used: Option<u64>,
    model_memory_max: Option<u64>,
    #[serde(default, deserialize_with = "live_models")]
    models: Option<Vec<OmlxLiveModel>>,
}
impl OmlxActivity {
    /// Live token rates summed across every active model and row:
    /// `(input_tps, output_tps)`. `None` means live data is unavailable
    /// for this poll (no `models` array, or a row rate missing or
    /// unusable) and the caller falls back to completion counters. An
    /// empty row set is a measured idle: `Some((0.0, 0.0))`.
    fn live_rates(&self) -> Option<(f64, f64)> {
        let mut input = 0.0;
        let mut output = 0.0;
        for model in self.models.as_ref()? {
            for &row in &model.generating {
                output += row?;
            }
            for &row in &model.prefilling {
                input += row?;
            }
        }
        Some((input, output))
    }
}
/// One model's live rows: one rate slot per row. `Some(n)` is a usable
/// rate, `None` an unusable one (missing, non-numeric, negative or
/// non-finite) that disables live rates for the whole poll.
#[derive(Debug, Default)]
struct OmlxLiveModel {
    generating: Vec<Option<f64>>,
    prefilling: Vec<Option<f64>>,
}
impl OmlxLiveModel {
    /// Lenient row extraction: unknown fields are ignored, missing arrays
    /// are tolerated as no rows, and any malformed shape collapses to one
    /// unusable slot so live rates fall back instead of faking an idle.
    fn from_value(model: &serde_json::Value) -> Self {
        let rows = |array: &str, field: &str| match model.get(array) {
            None => Vec::new(),
            Some(rows) => rows.as_array().map_or(vec![None], |rows| {
                rows.iter()
                    .map(|row| {
                        row.get(field)
                            .and_then(serde_json::Value::as_f64)
                            .filter(|rate| rate.is_finite() && *rate >= 0.0)
                    })
                    .collect()
            }),
        };
        if model.is_object() {
            Self {
                generating: rows("generating", "tokens_per_second"),
                prefilling: rows("prefilling", "speed"),
            }
        } else {
            Self {
                generating: vec![None],
                prefilling: Vec::new(),
            }
        }
    }
}
fn live_models<'de, D>(deserializer: D) -> std::result::Result<Option<Vec<OmlxLiveModel>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // A bare Value never fails on shape: a non-array "models" (string,
    // object, number) is treated as missing, so live-activity data can
    // never break the required status parse. Only genuinely invalid JSON,
    // which fails the whole response, propagates.
    let models = serde_json::Value::deserialize(deserializer)?;
    Ok(match models {
        serde_json::Value::Array(models) => Some(
            models
                .into_iter()
                .map(|model| OmlxLiveModel::from_value(&model))
                .collect(),
        ),
        _ => None,
    })
}
/// GET /admin/api/activity on current oMLX builds: live per-request rows
/// under `active_models`. Unknown fields are ignored.
#[derive(Deserialize)]
struct OmlxLiveActivity {
    #[serde(default)]
    active_models: OmlxActivity,
}
#[derive(Deserialize)]
struct OmlxStats {
    active_requests: Option<u64>,
    waiting_requests: Option<u64>,
    model_memory_used: Option<u64>,
    model_memory_max: Option<u64>,
    #[serde(default)]
    active_models: OmlxActivity,
    total_prompt_tokens: Option<u64>,
    total_completion_tokens: Option<u64>,
    total_requests: Option<u64>,
    uptime_seconds: Option<f64>,
}
impl Collector {
    fn poll_omlx(&mut self) -> Result<Sample> {
        let at = Instant::now();
        let status = (!self.omlx_admin_fallback)
            .then(|| self.fetch("api/status"))
            .transpose()?;
        let stats: OmlxStats = match status {
            Some(response) if response.status() != StatusCode::NOT_FOUND => {
                if matches!(
                    response.status(),
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                ) {
                    anyhow::bail!(
                        "api/status returned HTTP {}; requires API key: set api_key_file or \
                         rerun `llmtop scan`",
                        response.status()
                    );
                }
                Self::decode(Self::check_status(response, "api/status")?)?
            }
            _ => {
                let stats = self.json("admin/api/stats?scope=session")?;
                self.omlx_admin_fallback = true;
                stats
            }
        };
        anyhow::ensure!(
            stats.total_requests.is_some()
                || stats.total_prompt_tokens.is_some()
                || stats.active_requests.is_some()
                || stats.active_models.total_active_requests.is_some(),
            "oMLX status did not include any recognized counters or activity"
        );
        self.refresh_models(at);
        // Live per-request rates are best-effort: a failure never fails the
        // sample and never logs. Reuse the admin fallback response when it
        // already carries the rows; otherwise spend the one extra GET per
        // poll. 401/403/404 is remembered so sub-key setups and old builds
        // stop paying for the failing request.
        let live = if self.omlx_activity_unavailable {
            None
        } else if self.omlx_admin_fallback && stats.active_models.models.is_some() {
            stats.active_models.live_rates()
        } else {
            self.fetch_live_activity()
                .and_then(|activity| activity.active_models.live_rates())
        };
        let previous = self
            .omlx_prev
            .as_ref()
            .filter(|(p, _)| {
                stats
                    .uptime_seconds
                    .zip(p.uptime_seconds)
                    .is_none_or(|(a, b)| a >= b)
                    && stats
                        .total_requests
                        .zip(p.total_requests)
                        .is_none_or(|(a, b)| a >= b)
            })
            .map(|(p, at)| (p, *at));
        let (input_tps, output_tps, token_source) = omlx_rates(&stats, previous, live, at);
        let mean = |tokens: Option<u64>| {
            let count = stats.total_requests.filter(|&n| n > 0)?;
            Some(tokens? as f64 / count as f64)
        };
        let activity = &stats.active_models;
        let sample = Sample {
            models: self.models.clone(),
            running: stats
                .active_requests
                .or(activity.total_active_requests)
                .map(|v| v as f64),
            queued: stats
                .waiting_requests
                .or(activity.total_waiting_requests)
                .map(|v| v as f64),
            model_memory: stats
                .model_memory_used
                .or(activity.model_memory_used)
                .map(|used| {
                    (
                        used,
                        stats
                            .model_memory_max
                            .or(activity.model_memory_max)
                            .filter(|&n| n > 0),
                    )
                }),
            input_tps,
            output_tps,
            mean_input: mean(stats.total_prompt_tokens),
            mean_output: mean(stats.total_completion_tokens),
            completions: stats.total_requests.map(|n| n as f64),
            token_source,
            ..Default::default()
        };
        // Keep the counter baseline fresh every poll, live or not, so a
        // live-to-fallback switch measures only the newest interval.
        self.omlx_prev = Some((stats, at));
        Ok(sample)
    }
    /// Best-effort live-activity fetch for token rates. 401/403/404 is
    /// remembered for the collector lifetime (sub keys, older builds) so
    /// the failing request is not repeated every poll; every other failure
    /// (network, 5xx, unparseable body) is transient and retries on the
    /// next poll. Never logs, never fails the sample.
    fn fetch_live_activity(&mut self) -> Option<OmlxLiveActivity> {
        let response = self.fetch("admin/api/activity").ok()?;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ) {
            self.omlx_activity_unavailable = true;
            return None;
        }
        Self::decode(Self::check_status(response, "admin/api/activity").ok()?).ok()
    }
}
/// This poll's token rates and source text: the live activity rates when
/// available, otherwise prompt/completion counter deltas over the newest
/// poll interval. The two are never mixed in one sample.
fn omlx_rates(
    stats: &OmlxStats,
    previous: Option<(&OmlxStats, Instant)>,
    live: Option<(f64, f64)>,
    at: Instant,
) -> (Option<f64>, Option<f64>, &'static str) {
    if let Some((input, output)) = live {
        return (Some(input), Some(output), "oMLX live activity");
    }
    let rate = |field: fn(&OmlxStats) -> Option<u64>| {
        let (prev, prev_at) = previous?;
        Counter {
            value: field(stats),
        }
        .delta(&Counter { value: field(prev) }, at, prev_at)
    };
    (
        rate(|s| s.total_prompt_tokens),
        rate(|s| s.total_completion_tokens),
        "oMLX completed-request counters",
    )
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
        let activity: OmlxStats = serde_json::from_str(
            r#"{"active_models": {"total_active_requests": 3, "total_waiting_requests": 1, "model_memory_used": 40, "model_memory_max": 64}}"#,
        )
        .unwrap();
        assert_eq!(activity.active_models.total_active_requests, Some(3));
        assert_eq!(activity.active_models.total_waiting_requests, Some(1));
        let stats: OmlxStats = serde_json::from_str(
            r#"{"total_prompt_tokens": 100, "total_completion_tokens": 50, "total_requests": 4, "avg_prefill_tps": 12.0}"#,
        )
        .unwrap();
        assert_eq!(stats.total_prompt_tokens, Some(100));
        assert_eq!(stats.total_completion_tokens, Some(50));
        assert_eq!(stats.uptime_seconds, None);
        assert_eq!(stats.total_requests, Some(4));
        assert_eq!(Engine::from_str("omlx").unwrap(), Engine::Omlx);
    }
    fn omlx_stats(json: &str) -> OmlxStats {
        serde_json::from_str(json).unwrap()
    }
    fn live_rates(json: &str) -> Option<Option<(f64, f64)>> {
        let activity: OmlxLiveActivity = serde_json::from_str(json).unwrap();
        Some(activity.active_models.live_rates())
    }
    #[test]
    fn omlx_live_rates_sum_generating_and_prefilling_rows() {
        // AC2: a decoding-only row gives a live output rate and a measured
        // 0.0 input, never a dash.
        assert_eq!(
            live_rates(
                r#"{"active_models": {"models": [{"generating": [{"tokens_per_second": 42.5, "generated_tokens": 90, "elapsed_seconds": 2.1}]}]}}"#
            ),
            Some(Some((0.0, 42.5)))
        );
        // AC2: a prefilling-only row gives a live input rate and 0.0 out.
        assert_eq!(
            live_rates(
                r#"{"active_models": {"models": [{"prefilling": [{"speed": 1200.0, "processed": 600, "total": 1200}]}]}}"#
            ),
            Some(Some((1200.0, 0.0)))
        );
        // AC3: rows across two models aggregate; empty arrays contribute.
        assert_eq!(
            live_rates(
                r#"{"active_models": {"models": [
                    {"generating": [{"tokens_per_second": 30.0}, {"tokens_per_second": 12.0}],
                     "prefilling": [{"speed": 500.0, "processed": 100, "total": 200}]},
                    {"generating": [], "prefilling": []}]}}"#
            ),
            Some(Some((500.0, 42.0)))
        );
    }
    #[test]
    fn omlx_live_idle_is_a_measured_zero() {
        // AC4: empty models or empty row arrays are measured zeros on the
        // live source; unknown fields stay tolerated.
        assert_eq!(
            live_rates(r#"{"active_models": {"models": []}}"#),
            Some(Some((0.0, 0.0)))
        );
        assert_eq!(
            live_rates(
                r#"{"active_models": {"models": [{"generating": [], "prefilling": [], "waiting": [{"request_id": "w"}]}]}}"#
            ),
            Some(Some((0.0, 0.0)))
        );
        assert_eq!(
            live_rates(
                r#"{"active_models": {"models": [{"generating": [{"tokens_per_second": 7.5, "unknown": {"x": 1}}]}]}}"#
            ),
            Some(Some((0.0, 7.5)))
        );
        // The idle rates reach the sample as measured zeros, not dashes.
        let stats = omlx_stats(r#"{"total_requests": 0}"#);
        assert_eq!(
            omlx_rates(&stats, None, Some((0.0, 0.0)), Instant::now()),
            (Some(0.0), Some(0.0), "oMLX live activity")
        );
    }
    #[test]
    fn omlx_live_malformed_rows_disable_rates_for_the_poll() {
        // AC9: non-numeric, negative or missing row rates make live data
        // unavailable so the poll falls back to completion counters.
        for json in [
            r#"{"active_models": {"models": [{"generating": [{"tokens_per_second": "fast"}]}]}}"#,
            r#"{"active_models": {"models": [{"generating": [{"tokens_per_second": -3.0}]}]}}"#,
            r#"{"active_models": {"models": [{"generating": [{}]}]}}"#,
            r#"{"active_models": {"models": [{"prefilling": [{"speed": null}]}]}}"#,
            r#"{"active_models": {}}"#, // no models array at all
            r#"{"active_models": {"models": ["busy"]}}"#, // malformed model entry
            r#"{"active_models": {"models": [{"generating": "fast"}]}}"#, // malformed array
        ] {
            assert_eq!(live_rates(json), Some(None), "{json}");
        }
        // A truncated body is a parse failure, which poll_omlx also turns
        // into the counter fallback — never a crash or an error banner.
        assert!(serde_json::from_str::<OmlxLiveActivity>(r#"{"active_models": {"#).is_err());
    }
    #[test]
    fn omlx_rates_stay_live_while_a_stream_runs() {
        // AC1: two consecutive polls with a live generating row both show
        // 42.5 out / 0.0 in — no zero between and no counter dependence.
        // AC6: a completion landing (total_completion_tokens jumps 100 to
        // 600) must not move or add to the live rate.
        let t0 = Instant::now();
        let half_sec = Duration::from_millis(500);
        let running = omlx_stats(
            r#"{"total_requests": 1, "total_prompt_tokens": 100, "total_completion_tokens": 100}"#,
        );
        let landed = omlx_stats(
            r#"{"total_requests": 2, "total_prompt_tokens": 100, "total_completion_tokens": 600}"#,
        );
        let live = Some((0.0, 42.5));
        assert_eq!(
            omlx_rates(&running, None, live, t0),
            (Some(0.0), Some(42.5), "oMLX live activity")
        );
        assert_eq!(
            omlx_rates(&landed, Some((&running, t0)), live, t0 + half_sec),
            (Some(0.0), Some(42.5), "oMLX live activity")
        );
    }
    #[test]
    fn omlx_rates_fallback_switch_measures_only_the_newest_interval() {
        // AC7: live on poll N, activity unavailable on poll N+1 — the
        // counter delta covers only the N→N+1 interval (600 prompt over
        // 500 ms = 1200 tok/s, 500 completion = 1000 tok/s), never a
        // stale-baseline spike.
        let t0 = Instant::now();
        let half_sec = Duration::from_millis(500);
        let running = omlx_stats(
            r#"{"total_requests": 1, "total_prompt_tokens": 100, "total_completion_tokens": 100}"#,
        );
        let next = omlx_stats(
            r#"{"total_requests": 2, "total_prompt_tokens": 700, "total_completion_tokens": 600}"#,
        );
        let (input, output, source) = omlx_rates(&next, Some((&running, t0)), None, t0 + half_sec);
        assert_eq!(input, Some(1200.0));
        assert_eq!(output, Some(1000.0));
        assert_eq!(source, "oMLX completed-request counters");
        // The first poll of a collector has no baseline: rates stay
        // unavailable rather than reading as zero.
        assert_eq!(
            omlx_rates(&running, None, None, t0),
            (None, None, "oMLX completed-request counters")
        );
    }
    #[test]
    fn omlx_stats_tolerates_non_array_models() {
        // F1: a non-array "models" (string, object, number, null) must not
        // break the required status parse; live rates stay off and the
        // source remains the completion counters.
        for models in [r#""busy""#, r#"{"id": "m"}"#, "7", "null"] {
            let stats: OmlxStats = serde_json::from_str(&format!(
                r#"{{"total_requests": 2, "total_prompt_tokens": 100, "total_completion_tokens": 50, "active_models": {{"total_active_requests": 1, "models": {models}}}}}"#
            ))
            .unwrap();
            assert!(stats.active_models.models.is_none(), "{models}");
            assert_eq!(stats.active_models.live_rates(), None, "{models}");
            assert_eq!(
                omlx_rates(
                    &stats,
                    None,
                    stats.active_models.live_rates(),
                    Instant::now()
                )
                .2,
                "oMLX completed-request counters",
                "{models}"
            );
        }
    }
    #[test]
    fn omlx_non_array_models_in_status_falls_back_to_counters() {
        // F1 end-to-end: /api/status carrying a non-array "models" used to
        // abort the whole parse ("invalid engine JSON", sample unavailable);
        // the poll must succeed with completion-counter rates instead.
        let (port, seen) = canned_server(vec![
            (
                "/api/status",
                200,
                r#"{"total_requests": 1, "total_prompt_tokens": 10, "total_completion_tokens": 5, "active_requests": 1, "waiting_requests": 0, "active_models": {"models": "busy"}}"#,
            ),
            ("/admin/api/activity", 404, "{}"),
        ]);
        let mut collector = omlx_collector(port);
        let first = collector.poll().unwrap();
        let second = collector.poll().unwrap();
        assert_eq!(first.running, Some(1.0));
        assert_eq!(first.token_source, "oMLX completed-request counters");
        assert_eq!(second.token_source, "oMLX completed-request counters");
        assert_eq!(count_paths(&seen, "/admin/api/activity"), 1);
    }
    /// Minimal counting HTTP server for adapter tests: canned responses
    /// per request path, every path recorded in arrival order.
    fn canned_server(
        routes: Vec<(&'static str, u16, &'static str)>,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut head = [0u8; 4096];
                let read = stream.read(&mut head).unwrap_or(0);
                let request = String::from_utf8_lossy(&head[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split(' ').nth(1))
                    .unwrap_or_default()
                    .to_owned();
                recorded.lock().unwrap().push(path.clone());
                let (status, body) = routes
                    .iter()
                    .find(|(p, _, _)| *p == path)
                    .map(|(_, status, body)| (*status, *body))
                    .unwrap_or((404, "{}"));
                let reason = if status == 200 { "OK" } else { "Error" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (port, seen)
    }
    fn omlx_collector(port: u16) -> Collector {
        Collector::new(
            Endpoint::from_str(&format!("mac=omlx:http://127.0.0.1:{port}")).unwrap(),
            None,
        )
        .unwrap()
    }
    fn count_paths(seen: &std::sync::Mutex<Vec<String>>, path: &str) -> usize {
        seen.lock().unwrap().iter().filter(|p| *p == path).count()
    }
    #[test]
    fn omlx_activity_auth_denial_is_remembered_after_one_request() {
        // AC5: a 401 on the activity path (sub key) is remembered for the
        // collector lifetime; the second poll must not request it again,
        // and both samples still succeed on completion counters.
        let (port, seen) = canned_server(vec![
            (
                "/api/status",
                200,
                r#"{"total_requests": 1, "total_prompt_tokens": 10, "total_completion_tokens": 5, "active_requests": 1, "waiting_requests": 0}"#,
            ),
            (
                "/admin/api/activity",
                401,
                r#"{"error": "admin key required"}"#,
            ),
        ]);
        let mut collector = omlx_collector(port);
        let first = collector.poll().unwrap();
        let second = collector.poll().unwrap();
        assert_eq!(first.token_source, "oMLX completed-request counters");
        assert_eq!(second.token_source, "oMLX completed-request counters");
        assert_eq!(count_paths(&seen, "/admin/api/activity"), 1);
        assert_eq!(count_paths(&seen, "/api/status"), 2);
    }
    #[test]
    fn omlx_admin_fallback_reuses_stats_rows_without_a_second_request() {
        // Behavior 8: when the legacy stats response already carries the
        // live rows, no extra activity request is made and the rates are
        // live while the gauges still come from that response.
        let stats = r#"{"total_requests": 1, "total_prompt_tokens": 10, "total_completion_tokens": 5, "active_models": {"total_active_requests": 1, "models": [{"generating": [{"tokens_per_second": 42.5}], "prefilling": []}]}}"#;
        let (port, seen) = canned_server(vec![
            ("/api/status", 404, "{}"),
            ("/admin/api/stats?scope=session", 200, stats),
            ("/admin/api/activity", 500, "{}"),
        ]);
        let mut collector = omlx_collector(port);
        let sample = collector.poll().unwrap();
        assert_eq!(sample.output_tps, Some(42.5));
        assert_eq!(sample.input_tps, Some(0.0));
        assert_eq!(sample.token_source, "oMLX live activity");
        assert_eq!(sample.running, Some(1.0));
        assert_eq!(count_paths(&seen, "/admin/api/activity"), 0);
    }
    #[test]
    fn vllm_rates_and_hist_means() {
        // One wall-clock anchor for every timestamp: the rate window is
        // exactly 10s regardless of scheduling delays between evaluations.
        let t0 = Instant::now();
        let ten_secs_later = t0 + Duration::from_secs(10);
        let a = at_metrics(
            "# TYPE vllm:num_requests_running gauge\nvllm:num_requests_running{model_name=\"m\"} 1\nvllm:num_requests_waiting{model_name=\"m\"} 2\nvllm:prompt_tokens_total 100\nvllm:generation_tokens_total 20\n# TYPE vllm:request_prompt_tokens histogram\nvllm:request_prompt_tokens_count 2\nvllm:request_prompt_tokens_sum 200\nvllm:request_generation_tokens_count 2\nvllm:request_generation_tokens_sum 8\n# TYPE vllm:kv_cache_usage_perc gauge\nvllm:kv_cache_usage_perc .25\n",
            t0,
        );
        let b = at_metrics(
            "vllm:num_requests_running 3\nvllm:num_requests_waiting 4\nvllm:prompt_tokens_total 160\nvllm:generation_tokens_total 50\nvllm:kv_cache_usage_perc .75\n",
            ten_secs_later,
        );
        let before = a.sample(&[], None, t0);
        let after = b.sample(&[], Some(&a), ten_secs_later);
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
        // One wall-clock anchor; see vllm_rates_and_hist_means.
        let t0 = Instant::now();
        let five_secs_later = t0 + Duration::from_secs(5);
        let a = at_metrics(
            "sglang:num_running_reqs 2\nsglang:num_queue_reqs 1\nsglang:realtime_tokens_total{mode=\"prefill_compute\"} 100\nsglang:realtime_tokens_total{mode=\"decode\"} 20\nsglang:token_usage 0.2\nsglang:max_total_num_tokens 1000\n",
            t0,
        );
        let b = at_metrics(
            "sglang:num_running_reqs 3\nsglang:num_queue_reqs 0\nsglang:realtime_tokens_total{mode=\"prefill_compute\"} 150\nsglang:realtime_tokens_total{mode=\"decode\"} 40\nsglang:token_usage 0.4\nsglang:max_total_num_tokens 1000\n",
            five_secs_later,
        );
        let s = b.sample(&[], Some(&a), five_secs_later);
        assert!((s.input_tps.unwrap() - 10.0).abs() < 0.05);
        assert!((s.output_tps.unwrap() - 4.0).abs() < 0.05);
        assert_eq!(s.pool_tokens, Some(1000));
    }
    #[test]
    fn reset_missing_and_fresh_data_are_not_zero() {
        let a = metrics("vllm:prompt_tokens_total 100\nvllm:generation_tokens_total 20\n");
        let b = metrics("vllm:prompt_tokens_total 10\nvllm:generation_tokens_total 5\n");
        let s = b.sample(&[], Some(&a), Instant::now());
        assert_eq!(s.input_tps, None);
        assert_eq!(s.output_tps, None);
        let missing = metrics("vllm:num_requests_running 1\n").sample(&[], None, Instant::now());
        assert_eq!(missing.queued, None);
        assert_eq!(missing.mean_ttft, None);
    }
    #[test]
    fn ollama_uses_named_token_counters() {
        // One wall-clock anchor; the rate window is exactly 1s regardless
        // of scheduling delays between the evaluations below.
        let t0 = Instant::now();
        let one_sec_later = t0 + Duration::from_secs(1);
        let a = at_metrics(
            "ollama_requests_running_total 1\nollama_requests_waiting_total 0\n# TYPE ollama_prompt_tokens_total counter\nollama_prompt_tokens_total 100\nollama_prediction_tokens_total 20\n",
            t0,
        );
        let b = at_metrics(
            "ollama_requests_running_total 2\nollama_requests_waiting_total 1\nollama_prompt_tokens_total 130\nollama_prediction_tokens_total 30\n",
            one_sec_later,
        );
        let s = b.sample(&[], Some(&a), one_sec_later);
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
