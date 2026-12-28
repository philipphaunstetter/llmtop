//! Unauthenticated HTTP discovery driven by engine fingerprints, not port guesses.
use crate::{
    engine::{Endpoint as Explicit, Engine},
    http, sources,
};
use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io::Write,
    net::Ipv6Addr,
    path::{Path, PathBuf},
    str::FromStr,
    thread,
    time::Duration,
};

const PORTS: &[u16] = &[11434, 8000, 8001, 8080, 30000];
const MAX_PORTS: usize = 64;
const PROBE_BYTES: usize = 512 * 1024;
/// Whitespace-separated `NAME=ENGINE:URL` entries for `scan`, like the flag.
pub const SCAN_ENDPOINTS_ENV: &str = "LLMTOP_SCAN_ENDPOINTS";

fn listen_ports() -> BTreeSet<u16> {
    #[cfg(target_os = "linux")]
    {
        ["/proc/net/tcp", "/proc/net/tcp6"]
            .into_iter()
            .filter_map(|file| std::fs::read_to_string(file).ok())
            .flat_map(|text| parse_proc_net_tcp(&text))
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        lsof_listen_ports().into_iter().collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    BTreeSet::new()
}

/// Listening TCP ports from `lsof` on macOS: same-user processes are visible
/// without root. Any failure mode — missing binary, an error, a nonzero exit
/// or a wall-clock timeout — yields nothing, and `plan()` keeps the default
/// ports. The bounded wait (2 s for the output, then a short bound to reap)
/// guarantees a stuck `lsof` cannot hang `scan`.
#[cfg(target_os = "macos")]
fn lsof_listen_ports() -> Vec<u16> {
    use std::{io::Read, process::Stdio};
    const LSOF_TIMEOUT: Duration = Duration::from_secs(2);
    const REAP_TIMEOUT: Duration = Duration::from_millis(100);
    let Ok(mut child) = std::process::Command::new("lsof")
        .args(["-iTCP", "-sTCP:LISTEN", "-P", "-n", "-Fpn"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    // Read on a helper thread so the main thread can bound the wait; killing
    // the child also unblocks the read through the closed pipe.
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut pipe) = child.stdout.take() {
        thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            let _ = tx.send(text);
        });
    }
    let ports = match rx.recv_timeout(LSOF_TIMEOUT) {
        Ok(text) => parse_lsof_listen(&text),
        Err(_) => Vec::new(),
    };
    // Reap within a short bound; SIGKILL on a finished or stuck child loses
    // nothing already read. A failed exit contributes no ports.
    let deadline = std::time::Instant::now() + REAP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return if status.success() { ports } else { Vec::new() },
            Ok(None) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5))
            }
            _ => {
                let _ = child.kill();
                return Vec::new();
            }
        }
    }
}

/// Ports from `lsof -Fpn` output: `p<pid>` lines carry no port; each `n` line
/// is `addr:port` (possibly with a protocol prefix or a ` (LISTEN)`-style
/// state suffix), so the port is whatever parses after the LAST `:`. Lines
/// that do not parse are skipped; duplicates are deduped by the caller's
/// `BTreeSet`.
#[cfg(any(target_os = "macos", test))]
fn parse_lsof_listen(content: &str) -> Vec<u16> {
    content
        .lines()
        .filter_map(|line| {
            let field = line.strip_prefix('n')?;
            let field = field.split_once(" (").map_or(field, |(head, _)| head);
            u16::from_str(field.rsplit_once(':')?.1).ok()
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_net_tcp(content: &str) -> Vec<u16> {
    content
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let local = fields.nth(1)?;
            let state = fields.nth(1)?;
            if state != "0A" {
                return None;
            }
            u16::from_str_radix(local.split_once(':')?.1, 16).ok()
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub engine: Engine,
    pub url: String,
    pub model: Option<String>,
}
impl Found {
    pub fn to_endpoint(&self) -> sources::Endpoint {
        sources::Endpoint {
            name: self.name.clone(),
            engine: self.engine.slug().to_owned(),
            url: self.url.clone(),
            api_key_file: None,
        }
    }
}

fn detect_engine(body: &str) -> Option<Engine> {
    let mut engines = body
        .lines()
        .filter_map(|line| Engine::from_metric(line.trim_start()));
    let first = engines.next()?;
    engines.all(|engine| engine == first).then_some(first)
}

/// True when the `<title>` element contains "omlx" as a standalone brand
/// token, delimited by the ends of the title or a non-alphanumeric character.
/// This matches the real oMLX admin titles — "Login - oMLX Admin", "Setup -
/// oMLX Admin", "Dashboard - oMLX Admin", "Chat - oMLX Admin" — and longer
/// forms such as a bare "oMLX" or "oMLX - Dashboard", while rejecting the
/// token embedded in a longer word. Body text never counts: only the title
/// element is examined.
fn detect_omlx(body: &str) -> bool {
    let page = body.to_ascii_lowercase();
    let Some((_, rest)) = page.split_once("<title>") else {
        return false;
    };
    rest.split_once("</title>").is_some_and(|(title, _)| {
        let title = title.trim();
        let bytes = title.as_bytes();
        let mut start = 0;
        while let Some(offset) = title[start..].find("omlx") {
            let at = start + offset;
            let ends = at + "omlx".len();
            let delimited = (at == 0 || !bytes[at - 1].is_ascii_alphanumeric())
                && (ends == bytes.len() || !bytes[ends].is_ascii_alphanumeric());
            if delimited {
                return true;
            }
            start = at + 1;
        }
        false
    })
}

/// oMLX status JSON shapes, mirroring the monitoring adapter in engine.rs.
/// Unread fields keep the parse strict: a wrong-typed field anywhere in the
/// shape means the body is not a recognized oMLX status.
#[derive(Deserialize, Default)]
#[allow(dead_code)]
struct OmlxActivity {
    total_active_requests: Option<u64>,
    total_waiting_requests: Option<u64>,
    model_memory_used: Option<u64>,
    model_memory_max: Option<u64>,
}
#[derive(Deserialize)]
#[allow(dead_code)]
struct OmlxStatus {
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
/// Recognize oMLX status JSON exactly as the adapter accepts it: at least one
/// recognized counter or activity field.
fn is_omlx_status(body: &[u8]) -> bool {
    let Ok(stats) = serde_json::from_slice::<OmlxStatus>(body) else {
        return false;
    };
    stats.total_requests.is_some()
        || stats.total_prompt_tokens.is_some()
        || stats.active_requests.is_some()
        || stats.active_models.total_active_requests.is_some()
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<Model>,
}
#[derive(Deserialize)]
struct Model {
    id: String,
}
#[derive(Deserialize)]
struct OllamaModels {
    models: Vec<OllamaModel>,
}
#[derive(Deserialize)]
struct OllamaModel {
    name: String,
}

fn get(client: &Client, url: &Url, path: &str, limit: usize) -> Option<Vec<u8>> {
    let response = client.get(url.join(path).ok()?).send().ok()?;
    response
        .status()
        .is_success()
        .then(|| http::body(response, limit).ok())
        .flatten()
}

fn first_model(client: &Client, url: &Url, engine: Engine) -> Option<String> {
    if engine == Engine::Ollama {
        let bytes = get(client, url, "api/ps", http::JSON_BYTES)?;
        let list: OllamaModels = serde_json::from_slice(&bytes).ok()?;
        list.models.into_iter().next().map(|m| m.name)
    } else {
        let bytes = get(client, url, "v1/models", http::JSON_BYTES)?;
        let list: ModelList = serde_json::from_slice(&bytes).ok()?;
        list.data.into_iter().next().map(|m| m.id)
    }
}

fn probe(client: &Client, url: &Url, port: u16) -> Option<Found> {
    let metrics = get(client, url, "metrics", PROBE_BYTES);
    let engine = metrics
        .as_deref()
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(detect_engine)
        .or_else(|| {
            ["api/status", "admin/api/stats?scope=session"]
                .iter()
                .any(|path| {
                    get(client, url, path, PROBE_BYTES).is_some_and(|bytes| is_omlx_status(&bytes))
                })
                .then_some(Engine::Omlx)
        })
        .or_else(|| {
            ["admin", "admin/", "admin/login"]
                .iter()
                .any(|path| {
                    get(client, url, path, PROBE_BYTES)
                        .is_some_and(|bytes| std::str::from_utf8(&bytes).is_ok_and(detect_omlx))
                })
                .then_some(Engine::Omlx)
        })?;
    Some(Found {
        name: format!("{}-{port}", engine.slug()),
        engine,
        url: url.as_str().trim_end_matches('/').to_owned(),
        model: first_model(client, url, engine),
    })
}

fn base_url(host: &str) -> Result<Url> {
    let host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let authority = if let Ok(ip) = host.parse::<Ipv6Addr>() {
        format!("[{ip}]")
    } else {
        ensure!(
            !host.is_empty()
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')),
            "--host must be a hostname or IP address, without a scheme, port or path"
        );
        host.to_owned()
    };
    Ok(Url::parse(&format!("http://{authority}"))?)
}

/// The probe plan: host(s) and port(s) to try, in preference order.
struct Plan {
    /// Hosts to probe; the first is the host as given, then its loopback sibling.
    hosts: Vec<(String, Url)>,
    /// Sorted, validated ports.
    ports: Vec<u16>,
    /// Ports added by listening-socket enumeration, for diagnostics only.
    listening: usize,
}

/// The default ports plus what socket enumeration adds: deduped against the
/// defaults and capped at `MAX_PORTS` in total. The count of ports enumeration
/// contributed is diagnostics only.
fn merge_listening(listening: &BTreeSet<u16>) -> (BTreeSet<u16>, usize) {
    let mut ports: BTreeSet<u16> = PORTS.iter().copied().collect();
    let room = MAX_PORTS - ports.len();
    let extra: Vec<_> = listening.difference(&ports).copied().take(room).collect();
    ports.extend(extra.iter().copied());
    (ports, extra.len())
}

/// The other loopback stack for a loopback host: `[::1]` for IPv4 loopback and
/// `localhost`, `127.0.0.1` for IPv6 loopback. `None` for non-loopback hosts.
fn loopback_sibling(host: &str) -> Option<&'static str> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback()) {
        Some("127.0.0.1")
    } else if http::is_loopback(host) {
        Some("[::1]")
    } else {
        None
    }
}

fn plan(host: &str, explicit_ports: &[u16]) -> Result<Plan> {
    let base = base_url(host)?;
    let mut listening = 0;
    let mut ports: BTreeSet<u16> = if explicit_ports.is_empty() {
        if base.host_str().is_some_and(http::is_loopback) {
            let (merged, added) = merge_listening(&listen_ports());
            listening = added;
            merged
        } else {
            PORTS.iter().copied().collect()
        }
    } else {
        explicit_ports.iter().copied().collect()
    };
    ensure!(
        !ports.remove(&0) && ports.len() <= MAX_PORTS,
        "specify up to {MAX_PORTS} nonzero ports"
    );
    let mut hosts = vec![(host.to_owned(), base.clone())];
    if base.host_str().is_some_and(http::is_loopback)
        && let Some(sibling) = loopback_sibling(host)
    {
        hosts.push((sibling.to_owned(), base_url(sibling)?));
    }
    Ok(Plan {
        hosts,
        ports: ports.into_iter().collect(),
        listening,
    })
}

/// One entry per engine and port, preferring the host as given; deterministic.
fn dedupe(results: Vec<(u16, usize, Option<Found>)>) -> Vec<Found> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for (port, _, candidate) in results {
        if let Some(candidate) = candidate
            && seen.insert((candidate.engine.slug(), port))
        {
            found.push(candidate);
        }
    }
    found
}

fn discover(plan: &Plan, timeout: Duration) -> Result<Vec<Found>> {
    let client = http::client(timeout)?;
    let mut tasks = Vec::new();
    for &port in &plan.ports {
        for (host_idx, (_, base)) in plan.hosts.iter().enumerate() {
            let mut url = base.clone();
            url.set_port(Some(port)).expect("validated HTTP URL");
            let client = client.clone();
            tasks.push(thread::spawn(move || {
                (port, host_idx, probe(&client, &url, port))
            }));
        }
    }
    Ok(dedupe(
        tasks
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect(),
    ))
}

pub fn scan(host: &str, explicit_ports: &[u16], timeout: Duration) -> Result<Vec<Found>> {
    discover(&plan(host, explicit_ports)?, timeout)
}

/// Whitespace-separated `NAME=ENGINE:URL` entries, parsed like the flag.
fn parse_entries(raw: &str) -> Result<Vec<Explicit>> {
    raw.split_whitespace()
        .map(|entry| {
            Explicit::from_str(entry).with_context(|| format!("invalid endpoint {entry:?}"))
        })
        .collect()
}

/// CLI endpoints first, then `LLMTOP_SCAN_ENDPOINTS`; duplicate names are an error.
fn combine(cli: &[Explicit], env_raw: Option<&str>) -> Result<Vec<Explicit>> {
    let mut all: Vec<Explicit> = cli.to_vec();
    if let Some(raw) = env_raw {
        all.extend(parse_entries(raw)?);
    }
    let mut names = BTreeSet::new();
    for endpoint in &all {
        ensure!(
            names.insert(endpoint.name.as_str()),
            "duplicate endpoint name: {}",
            endpoint.name
        );
    }
    Ok(all)
}

enum Probe {
    Success(Option<Vec<u8>>),
    Auth,
    Status(u16),
    Unreachable(String),
}

/// The most specific message in a reqwest error chain, without the URL.
fn describe(e: reqwest::Error) -> String {
    let mut text = String::new();
    let mut source = std::error::Error::source(&e);
    while let Some(cause) = source {
        text = cause.to_string();
        source = cause.source();
    }
    if text.is_empty() {
        text = e.without_url().to_string();
    }
    text
}

fn probe_url(client: &Client, url: &Url, path: &str) -> Probe {
    let Ok(target) = url.join(path) else {
        return Probe::Unreachable("invalid probe path".to_owned());
    };
    match client.get(target).send() {
        Err(e) => Probe::Unreachable(describe(e)),
        Ok(response) => {
            let status = response.status();
            if status.is_success() {
                Probe::Success(http::body(response, PROBE_BYTES).ok())
            } else if matches!(status.as_u16(), 401 | 403) {
                Probe::Auth
            } else {
                Probe::Status(status.as_u16())
            }
        }
    }
}

/// The engine a probe body confidently identifies, if any.
fn fingerprint(path: &str, body: Option<&[u8]>) -> Option<Engine> {
    let body = body?;
    if path == "metrics" {
        std::str::from_utf8(body).ok().and_then(detect_engine)
    } else if path == "api/status" || path.starts_with("admin/api/stats") {
        is_omlx_status(body).then_some(Engine::Omlx)
    } else if path.starts_with("admin") {
        std::str::from_utf8(body)
            .ok()
            .is_some_and(detect_omlx)
            .then_some(Engine::Omlx)
    } else {
        None
    }
}

/// Identifying paths per engine, mirroring the adapters and the discovery probes.
fn identify_paths(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Omlx => &[
            "api/status",
            "admin/api/stats?scope=session",
            "admin",
            "admin/",
            "admin/login",
        ],
        Engine::Ollama => &["metrics", "api/ps"],
        Engine::Vllm | Engine::Sglang => &["metrics", "v1/models"],
    }
}

/// Verify one explicit endpoint. An endpoint that only answers with
/// authentication is reported but never verified, and probes that fingerprint
/// a different engine fail the endpoint.
enum Outcome {
    Verified(Found),
    Failed(String),
}

fn verify(client: &Client, endpoint: &Explicit) -> Outcome {
    let declared = endpoint.engine;
    let url = endpoint.url();
    let paths = identify_paths(declared);
    let mut successes = 0;
    let mut auths = 0;
    let mut codes = BTreeSet::new();
    let mut unreachable: Option<String> = None;
    for path in paths {
        match probe_url(client, url, path) {
            Probe::Success(body) => {
                successes += 1;
                if let Some(engine) = fingerprint(path, body.as_deref())
                    && engine != declared
                {
                    return Outcome::Failed(format!(
                        "declared {} but the endpoint identified as {}",
                        declared.slug(),
                        engine.slug()
                    ));
                }
            }
            Probe::Auth => auths += 1,
            Probe::Status(code) => {
                codes.insert(code);
            }
            Probe::Unreachable(message) => {
                unreachable.get_or_insert(message);
            }
        }
    }
    if successes > 0 {
        return Outcome::Verified(Found {
            name: endpoint.name.clone(),
            engine: declared,
            url: url.as_str().trim_end_matches('/').to_owned(),
            model: first_model(client, url, declared),
        });
    }
    if auths == paths.len() {
        return Outcome::Failed(
            "reachable but requires authentication; scan never sends credentials \
             — configure it manually with api_key_file"
                .to_owned(),
        );
    }
    let reason = match unreachable {
        Some(message) => format!("connection failed: {message}"),
        None if !codes.is_empty() => {
            let codes: Vec<_> = codes.into_iter().map(|code| code.to_string()).collect();
            let mut reason = format!("no identifying probe succeeded (HTTP {})", codes.join(", "));
            if auths > 0 {
                reason.push_str(&format!(
                    "; {auths} of {} paths required authentication",
                    paths.len()
                ));
            }
            reason
        }
        None => "no identifying probe succeeded".to_owned(),
    };
    Outcome::Failed(reason)
}

fn summarize_ports(ports: &[u16]) -> String {
    const SHOW: usize = 12;
    if ports.len() <= SHOW {
        ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        format!(
            "{} (+{} more)",
            ports[..SHOW]
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            ports.len() - SHOW
        )
    }
}

fn hint_block() -> String {
    format!(
        "Point scan at a known engine without discovery:\n  \
         llmtop scan --endpoint name=omlx:http://host:30001  (https URLs are accepted)\n  \
         or set {SCAN_ENDPOINTS_ENV} to whitespace-separated NAME=ENGINE:URL entries.\n  \
         Narrow discovery with --host and --port. Auth-only or TLS-only servers may \
         need manual config with api_key_file.\n"
    )
}

fn discovery_diagnostics(plan: &Plan) -> String {
    let mut out = String::new();
    let mut defaults: Vec<u16> = PORTS.to_vec();
    defaults.sort_unstable();
    for (display, _) in &plan.hosts {
        let ports = if plan.listening > 0 {
            format!(
                "{} (+{} listening ports)",
                summarize_ports(&defaults),
                plan.listening
            )
        } else {
            summarize_ports(&plan.ports)
        };
        out.push_str(&format!("Probed {display}: {ports}\n"));
    }
    out.push_str(&hint_block());
    out
}

pub fn config_path() -> Option<PathBuf> {
    crate::settings::xdg_path("config.toml")
}

fn render_config(found: &[Found]) -> Result<String> {
    #[derive(Serialize)]
    struct Output {
        endpoints: Vec<sources::Endpoint>,
    }
    let body = toml::to_string_pretty(&Output {
        endpoints: found.iter().map(Found::to_endpoint).collect(),
    })?;
    Ok(format!(
        "# Generated by `llmtop scan`. No credentials or collector commands are written.\n{body}"
    ))
}

fn write_config(found: &[Found], path: &Path, force: bool) -> Result<()> {
    ensure!(!found.is_empty(), "no engines detected; config not written");
    let parent = path.parent().context("missing config directory")?;
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(render_config(found)?.as_bytes())?;
    if force {
        temp.persist(path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
    } else {
        if let Err(e) = temp.persist_noclobber(path) {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow::bail!(
                    "{} already exists; use --force to replace it",
                    path.display()
                );
            }
            return Err(e).with_context(|| format!("cannot create {}", path.display()));
        }
    }
    Ok(())
}

pub fn run(
    host: Option<&str>,
    ports: &[u16],
    cli_endpoints: &[Explicit],
    write: bool,
    force: bool,
    json: bool,
) -> Result<()> {
    let timeout = Duration::from_millis(700);
    let env_raw = std::env::var(SCAN_ENDPOINTS_ENV).ok();
    let endpoints = combine(cli_endpoints, env_raw.as_deref())
        .with_context(|| format!("check --endpoint and {SCAN_ENDPOINTS_ENV}"))?;
    let found = if endpoints.is_empty() {
        let host = host.unwrap_or("127.0.0.1");
        let plan = plan(host, ports)?;
        let found = discover(&plan, timeout)?;
        if found.is_empty() {
            if !json {
                println!(
                    "No supported engines detected on {}.",
                    crate::ui::safe(host)
                );
            }
            eprint!("{}", discovery_diagnostics(&plan));
        }
        found
    } else {
        ensure!(
            host.is_none() && ports.is_empty(),
            "{SCAN_ENDPOINTS_ENV} and --endpoint cannot be combined with --host or --port"
        );
        let client = http::client(timeout)?;
        let mut found = Vec::new();
        let mut failures = Vec::new();
        for endpoint in &endpoints {
            match verify(&client, endpoint) {
                Outcome::Verified(detected) => found.push(detected),
                Outcome::Failed(reason) => failures.push((endpoint, reason)),
            }
        }
        for (endpoint, reason) in &failures {
            eprintln!(
                "{} ({}): {}",
                crate::ui::safe(&endpoint.name),
                endpoint.engine.slug(),
                crate::ui::safe(reason)
            );
        }
        if !failures.is_empty() {
            eprint!("{}", hint_block());
        }
        if found.is_empty() && !json {
            println!("No supported engines detected.");
        }
        found
    };
    if json {
        let items: Vec<_> = found
            .iter()
            .map(|f| {
                serde_json::json!({
                    "name": f.name, "engine": f.engine.slug(), "url": f.url, "model": f.model,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else if !found.is_empty() {
        for f in &found {
            println!(
                "{:<7} {}  model: {}",
                f.engine,
                f.url,
                crate::ui::safe(f.model.as_deref().unwrap_or("—"))
            );
        }
    }
    if write {
        let path = config_path()
            .context("cannot determine config directory; set HOME or XDG_CONFIG_HOME")?;
        write_config(&found, &path, force)?;
        eprintln!("Wrote {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str, engine: Engine, url: &str) -> Found {
        Found {
            name: name.to_owned(),
            engine,
            url: url.to_owned(),
            model: None,
        }
    }

    #[test]
    fn detects_unambiguous_engine_fingerprints() {
        for (metrics, engine) in [
            ("vllm:a 1\nvllm:b 2", Engine::Vllm),
            ("sglang:num_running_reqs 2", Engine::Sglang),
            ("ollama_requests_running_total 1", Engine::Ollama),
        ] {
            assert_eq!(detect_engine(metrics), Some(engine));
        }
        assert_eq!(detect_engine("foo 2"), None);
        assert_eq!(detect_engine("vllm:a 1\nsglang:b 2"), None);
        assert!(detect_omlx("<html><title>oMLX - Dashboard</title></html>"));
        assert!(!detect_omlx("<title>Status</title> mentions oMLX"));
    }

    #[test]
    fn omlx_detection_matches_the_brand_token_in_the_title_only() {
        // The real oMLX admin titles, plus the shapes that matched before.
        for title in [
            "Login - oMLX Admin",
            "Setup - oMLX Admin",
            "Dashboard - oMLX Admin",
            "Chat - oMLX Admin",
            "oMLX",
            "omlx",
            "oMLX - Dashboard",
            "LOGIN - OMLX ADMIN",
            "Omlx Setup",
        ] {
            assert!(
                detect_omlx(&format!("<html><head><title>{title}</title></head></html>")),
                "{title:?} must be recognized"
            );
        }
        // The token embedded in a longer word, an empty or missing title, and
        // brand mentions outside the title element are all rejected.
        for body in [
            "<title>xomlx</title>",
            "<title>omlxadmin</title>",
            "<title>my-omlxadmin console</title>",
            "<title></title>",
            "<title>   </title>",
            "<html>oMLX</html>",
            "<title>Status</title> mentions oMLX",
            "oMLX <title>Status</title>",
        ] {
            assert!(!detect_omlx(body), "{body:?} must not be recognized");
        }
    }

    #[test]
    fn omlx_status_recognition_mirrors_the_adapter() {
        assert!(is_omlx_status(br#"{"total_requests": 4}"#));
        assert!(is_omlx_status(
            br#"{"active_requests": 1, "uptime_seconds": 30.0}"#
        ));
        assert!(is_omlx_status(
            br#"{"active_models": {"total_active_requests": 3}}"#
        ));
        // No recognized counter or activity: the adapter would reject it too.
        assert!(!is_omlx_status(br#"{"uptime_seconds": 3600.0}"#));
        assert!(!is_omlx_status(br#"{"total_requests": "many"}"#));
        assert!(!is_omlx_status(br#"{}"#));
        assert!(!is_omlx_status(b"<html>oMLX</html>"));
    }

    #[test]
    fn loopback_sibling_is_the_other_stack() {
        assert_eq!(loopback_sibling("127.0.0.1"), Some("[::1]"));
        assert_eq!(loopback_sibling("localhost"), Some("[::1]"));
        assert_eq!(loopback_sibling("127.0.0.2"), Some("[::1]"));
        assert_eq!(loopback_sibling("::1"), Some("127.0.0.1"));
        assert_eq!(loopback_sibling("[::1]"), Some("127.0.0.1"));
        assert_eq!(loopback_sibling("mac.local"), None);
        assert_eq!(loopback_sibling("10.0.0.1"), None);
    }

    #[test]
    fn loopback_hosts_gain_the_sibling_once() {
        let given = plan("127.0.0.1", &[11434]).unwrap();
        assert_eq!(given.hosts.len(), 2);
        assert_eq!(given.hosts[0].0, "127.0.0.1");
        assert_eq!(given.hosts[1].0, "[::1]");
        assert_eq!(given.ports, [11434]);
        assert_eq!(given.listening, 0);
        let remote = plan("mac.local", &[]).unwrap();
        assert_eq!(remote.hosts.len(), 1);
        assert_eq!(remote.listening, 0);
        assert!(plan("127.0.0.1", &[0]).is_err());
        assert!(base_url("http://nope").is_err());
    }

    #[test]
    fn dedupe_prefers_the_given_host_per_engine_and_port() {
        let results = vec![
            (
                8000,
                0,
                Some(found("vllm-8000", Engine::Vllm, "http://127.0.0.1:8000")),
            ),
            (
                8000,
                1,
                Some(found("vllm-8000", Engine::Vllm, "http://[::1]:8000")),
            ),
            (
                8001,
                1,
                Some(found("ollama-8001", Engine::Ollama, "http://[::1]:8001")),
            ),
            (8002, 0, None),
        ];
        let deduped = dedupe(results);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].url, "http://127.0.0.1:8000");
        assert_eq!(deduped[1].url, "http://[::1]:8001");
    }

    #[test]
    fn env_entries_combine_cli_first_and_reject_duplicate_names() {
        let cli = vec![Explicit::from_str("cli=ollama:http://127.0.0.1:11434").unwrap()];
        let combined = combine(&cli, Some(" env=omlx:http://mac.local:8000 ")).unwrap();
        let names: Vec<_> = combined.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["cli", "env"]);
        assert_eq!(combined[1].engine, Engine::Omlx);
        assert!(combine(&cli, Some("cli=vllm:http://127.0.0.1:8000")).is_err());
        assert!(combine(&[], Some("a=ollama:http://x:1 a=sglang:http://y:2")).is_err());
        assert!(combine(&[], Some("   ")).unwrap().is_empty());
        assert!(combine(&[], None).unwrap().is_empty());
        assert!(parse_entries("bogus").is_err());
        assert!(parse_entries("a=enginx:http://x:1").is_err());
    }

    #[test]
    fn explicit_urls_are_validated_like_the_dashboard_flag() {
        let endpoint = Explicit::from_str("mac=omlx:https://mac.local/llm").unwrap();
        assert_eq!(endpoint.url().as_str(), "https://mac.local/llm/");
        for bad in [
            "x=ollama:http://user:pass@host:11434",
            "x=ollama:http://host:11434/?key=1",
            "x=ollama:http://host:11434#frag",
            "x=ollama:host:11434",
            "x=enginx:http://host:11434",
            "x=ollama:http://",
        ] {
            assert!(Explicit::from_str(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn fingerprints_come_only_from_identifying_bodies() {
        assert_eq!(
            fingerprint("metrics", Some(b"vllm:a 1".as_slice())),
            Some(Engine::Vllm)
        );
        assert_eq!(fingerprint("metrics", Some(b"foo 1".as_slice())), None);
        assert_eq!(
            fingerprint("api/status", Some(br#"{"total_requests": 1}"#)),
            Some(Engine::Omlx)
        );
        assert_eq!(
            fingerprint(
                "admin/api/stats?scope=session",
                Some(br#"{"active_requests": 1}"#)
            ),
            Some(Engine::Omlx)
        );
        assert_eq!(
            fingerprint("admin", Some(b"<title>oMLX</title>".as_slice())),
            Some(Engine::Omlx)
        );
        assert_eq!(fingerprint("v1/models", Some(br#"{"data": []}"#)), None);
        assert_eq!(fingerprint("metrics", None), None);
    }

    #[test]
    fn diagnostics_name_hosts_ports_and_the_endpoint_hint() {
        let plan = Plan {
            hosts: vec![
                ("127.0.0.1".into(), base_url("127.0.0.1").unwrap()),
                ("[::1]".into(), base_url("::1").unwrap()),
            ],
            // Sorted default ports mixed with smaller listening ports: the
            // default-port summary must not pick up the listening extras.
            ports: vec![22, 53, 443, 631, 4000, 8000, 8001, 8080, 11434, 30000],
            listening: 5,
        };
        let text = discovery_diagnostics(&plan);
        assert!(
            text.contains("Probed 127.0.0.1: 8000, 8001, 8080, 11434, 30000 (+5 listening ports)")
        );
        assert!(text.contains("Probed [::1]:"));
        assert!(text.contains("--endpoint"));
        assert!(text.contains("https"));
        assert!(text.contains(SCAN_ENDPOINTS_ENV));
        let many: Vec<u16> = (1..=20).collect();
        assert!(summarize_ports(&many).contains("(+8 more)"));
        assert_eq!(summarize_ports(&[11434]), "11434");
    }

    #[test]
    fn parses_listening_ports_from_proc_net() {
        let content = "header\n0: 0100007F:1F40 00000000:0000 0A rest\n1: 0100007F:0BB8 00000000:0000 01 rest\n2: 00000000:1F90 00000000:0000 0A rest";
        assert_eq!(parse_proc_net_tcp(content), [8000, 8080]);
    }

    #[test]
    fn parses_listening_ports_from_lsof_fixtures() {
        // Observed `-Fpn` shape: `p<pid>` lines, then `n<addr>:<port>` with
        // wildcard, IPv4 and bracketed IPv6 addresses; duplicates pass through
        // the parser and are deduped by the caller's BTreeSet.
        let observed =
            "p2165\nn*:8787\np323977\nn127.0.0.1:33283\nn[::1]:8000\np9\nn127.0.0.1:8000\n";
        assert_eq!(parse_lsof_listen(observed), [8787, 33283, 8000, 8000]);
        // Defensive shapes: a protocol prefix and/or a trailing state suffix.
        assert_eq!(
            parse_lsof_listen("nTCP 127.0.0.1:8000\nnTCP *:8420 (LISTEN)\n"),
            [8000, 8420]
        );
        // Garbage lines are skipped, never fatal; no ':' or a non-numeric port.
        assert!(
            parse_lsof_listen("p123\nn\nnofcolon\nn*:*\nn127.0.0.1:80x\nn99999999\nf10\nc2165\n")
                .is_empty()
        );
    }

    #[test]
    fn listening_ports_merge_dedupes_against_defaults_and_caps() {
        // Default ports are not counted as contributed by enumeration.
        let (ports, added) = merge_listening(&[8000, 8080, 9000, 11434].into_iter().collect());
        assert_eq!(added, 1);
        assert!(ports.contains(&9000));
        assert_eq!(ports.len(), PORTS.len() + 1);
        // Enumeration beyond the room is truncated at MAX_PORTS in total.
        let (ports, added) = merge_listening(&(1000u16..=2000).collect());
        assert_eq!(added, MAX_PORTS - PORTS.len());
        assert_eq!(ports.len(), MAX_PORTS);
    }

    #[test]
    fn host_is_an_authority_without_a_port() {
        for host in ["localhost", "127.0.0.1", "::1", "[::1]"] {
            assert!(base_url(host).is_ok());
        }
        for host in ["localhost:8000", "http://localhost", "localhost/path"] {
            assert!(base_url(host).is_err());
        }
    }

    #[test]
    fn config_round_trip_and_no_clobber() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let found = [Found {
            name: "ollama-11434".into(),
            engine: Engine::Ollama,
            url: "http://127.0.0.1:11434".into(),
            model: Some("not persisted".into()),
        }];
        assert!(write_config(&[], &path, true).is_err());
        assert!(!path.exists());
        std::fs::write(&path, "keep this").unwrap();
        assert!(write_config(&found, &path, false).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep this");
        write_config(&found, &path, true).unwrap();
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("not persisted")
        );
        let config = sources::read_config(&path).unwrap();
        assert_eq!(config.endpoints[0].engine, "ollama");
        assert_eq!(config.endpoints[0].url, "http://127.0.0.1:11434");
    }
}
