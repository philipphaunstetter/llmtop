//! Device discovery: probe loopback for known inference engines and produce a
//! portable config. Nothing here is host-specific; candidates are generic.
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use reqwest::blocking::Client;
use serde::Deserialize;

use crate::engine::Engine;

/// Generic candidate ports for common local inference stacks. Always probed
/// in addition to whatever the device is actually listening on.
pub const PORTS: &[u16] = &[11434, 8000, 8001, 8080, 30000];

/// Ports of sockets in LISTEN state on this device.
/// Linux reads /proc/net/tcp{,6}; other platforms fall back to nothing and
/// the static candidate list is used.
pub fn listen_ports() -> Vec<u16> {
    #[cfg(target_os = "linux")]
    {
        let mut ports = BTreeSet::new();
        for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
            if let Ok(content) = std::fs::read_to_string(file) {
                ports.extend(parse_proc_net_tcp(&content));
            }
        }
        ports.into_iter().collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// Pure parser for /proc/net/tcp lines; `st` 0A is LISTEN, local_address is
/// HEX_IP:HEX_PORT.
pub fn parse_proc_net_tcp(content: &str) -> Vec<u16> {
    content
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (local, state) = (fields.get(1)?, fields.get(3)?);
            if *state != "0A" {
                return None;
            }
            let port = local.split_once(':')?.1;
            u16::from_str_radix(port, 16).ok()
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

impl Engine {
    /// Lowercase identifier used in config files.
    pub fn slug(&self) -> &'static str {
        match self {
            Engine::Vllm => "vllm",
            Engine::Sglang => "sglang",
            Engine::Ollama => "ollama",
            Engine::Omlx => "omlx",
        }
    }
}

/// Pure detection: engine identity comes from metric name prefixes only.
/// Repeated lines of the same engine are normal; two *different* engines in
/// one response means the endpoint is ambiguous and gets no identity.
pub fn detect_engine(body: &str) -> Option<Engine> {
    let mut found: Option<Engine> = None;
    for line in body.lines() {
        let prefix = if line.starts_with("vllm:") {
            Engine::Vllm
        } else if line.starts_with("sglang:") {
            Engine::Sglang
        } else if line.starts_with("ollama_") {
            Engine::Ollama
        } else {
            continue;
        };
        match found {
            None => found = Some(prefix),
            Some(other) if other != prefix => return None,
            _ => {}
        }
    }
    found
}

/// oMLX has no Prometheus endpoint; its admin UI identifies itself.
pub fn detect_omlx(body: &str) -> Option<Engine> {
    body.to_lowercase().contains("omlx").then_some(Engine::Omlx)
}

#[derive(Deserialize)]
struct Models {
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
    #[serde(rename = "name")]
    id: String,
}

fn first_model(client: &Client, url: &str, engine: Engine) -> Option<String> {
    match engine {
        Engine::Ollama => {
            let v: OllamaModels = client
                .get(format!("{url}/api/ps"))
                .send()
                .ok()?
                .json()
                .ok()?;
            v.models.into_iter().next().map(|m| m.id)
        }
        Engine::Vllm | Engine::Sglang | Engine::Omlx => {
            let v: Models = client
                .get(format!("{url}/v1/models"))
                .send()
                .ok()?
                .json()
                .ok()?;
            v.data.into_iter().next().map(|m| m.id)
        }
    }
}

fn probe(client: &Client, host: &str, port: u16, timeout: Duration) -> Option<Found> {
    let url = format!("http://{host}:{port}");
    if let Ok(resp) = client.get(format!("{url}/metrics")).timeout(timeout).send()
        && resp.status().is_success()
        && let Ok(body) = resp.text()
        && let Some(engine) = detect_engine(&body)
    {
        return Some(Found {
            name: format!("{}-{}", engine.slug(), port),
            engine,
            url: url.clone(),
            model: first_model(client, &url, engine),
        });
    }
    let resp = client
        .get(format!("{url}/admin/"))
        .timeout(timeout)
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().ok()?;
    let engine = detect_omlx(&body)?;
    Some(Found {
        name: format!("{}-{}", engine.slug(), port),
        engine,
        model: first_model(client, &url, engine),
        url,
    })
}

/// Scan listening ports (plus the static candidates) in parallel.
/// Returns results sorted by port.
pub fn scan(host: &str, timeout: Duration) -> Vec<Found> {
    let mut ports: BTreeSet<u16> = PORTS.iter().copied().collect();
    ports.extend(listen_ports());
    let client = Client::builder()
        .user_agent(concat!("llmtop/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let mut handles = Vec::new();
    for &port in ports.iter().take(64) {
        let client = client.clone();
        let host = host.to_owned();
        handles.push(thread::spawn(move || probe(&client, &host, port, timeout)));
    }
    let mut found: Vec<Found> = handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect();
    found.sort_by(|a, b| a.url.cmp(&b.url));
    found
}

/// Default config location: $XDG_CONFIG_HOME/llmtop/config.toml or ~/.config/...
pub fn config_path() -> Option<PathBuf> {
    crate::settings::xdg_path("config.toml")
}

pub fn render_config(found: &[Found]) -> String {
    let mut out = String::from(
        "# Generated by `llmtop scan`. Edit or replace freely; llmtop reads this\n\
         # file automatically when no --config or --endpoint is given.\n",
    );
    for f in found {
        out.push_str("\n[[endpoints]]\n");
        out.push_str(&format!("name = \"{}\"\n", f.name));
        out.push_str(&format!("engine = \"{}\"\n", f.engine.slug()));
        out.push_str(&format!("url = \"{}\"\n", f.url));
        if let Some(model) = &f.model {
            out.push_str(&format!("# model: {model}\n"));
        }
    }
    out
}

pub fn write_config(found: &[Found], path: &Path, force: bool) -> Result<()> {
    anyhow::ensure!(!found.is_empty(), "no engines detected; config not written");
    if path.exists() && !force {
        bail!(
            "{} already exists; use --force to overwrite",
            path.display()
        );
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    std::fs::write(path, render_config(found))
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

pub fn run(host: &str, write: bool, force: bool, json: bool) -> Result<()> {
    let started = Instant::now();
    let found = scan(host, Duration::from_millis(700));
    if json {
        let items = found
            .iter()
            .map(|f| serde_json::json!({
                "name": f.name, "engine": format!("{}", f.engine), "url": f.url, "model": f.model,
            }))
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&items).unwrap_or_default()
        );
    } else if found.is_empty() {
        println!(
            "No Ollama/vLLM/SGLang engines detected on {host} ({} ms).",
            started.elapsed().as_millis()
        );
    } else {
        println!("Detected {} engine(s) on {host}:", found.len());
        for f in &found {
            println!(
                "  {:<7} {}  {}",
                f.engine,
                f.url,
                f.model
                    .as_deref()
                    .map_or_else(|| "model: —".into(), |m| format!("model: {m}"))
            );
        }
    }
    if write {
        let path = config_path()
            .context("cannot determine config directory (set XDG_CONFIG_HOME or HOME)")?;
        match write_config(&found, &path, force) {
            Ok(()) => println!("Wrote {}", path.display()),
            Err(e) => eprintln!("{e:#}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_each_engine_from_metric_prefixes() {
        assert_eq!(
            detect_engine("vllm:num_requests_running 1\n"),
            Some(Engine::Vllm)
        );
        assert_eq!(
            detect_engine("sglang:num_running_reqs 2\n"),
            Some(Engine::Sglang)
        );
        assert_eq!(
            detect_engine("ollama_requests_running_total 1\n"),
            Some(Engine::Ollama)
        );
        assert_eq!(detect_engine("# HELP foo\nfoo_requests_total 2\n"), None);
        assert_eq!(detect_engine("vllm:a 1\nsglang:b 2\n"), None); // ambiguous
    }

    #[test]
    fn detects_omlx_from_admin_page() {
        assert_eq!(
            detect_omlx("<html><title>oMLX</title> admin</html>"),
            Some(Engine::Omlx)
        );
        assert_eq!(detect_omlx("<html>some other server</html>"), None);
    }

    #[test]
    fn repeated_lines_of_one_engine_are_not_ambiguous() {
        // Real metric bodies contain hundreds of lines of the same engine.
        let body = "sglang:num_running_reqs 0\nsglang:num_queue_reqs 0\nsglang:token_usage 0.1\n";
        assert_eq!(detect_engine(body), Some(Engine::Sglang));
    }

    #[test]
    fn parses_listening_ports_from_proc_net() {
        let content = "  sl  local_address rem_address   st tx_queue rx_queue\n\
            0: 0100007F:1F40 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 12345 1 (sk_inode)\n\
            1: 0100007F:0BB8 00000000:0000 01 00000000:00000000 00:00000000 00000000     0        0 999 1 (sk_inode)\n\
            2: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 777 1 (sk_inode)\n";
        // 0x1F40 = 8000, 0x0BB8 = 3000 (ESTABLISHED, skipped), 0x1F90 = 8080.
        assert_eq!(parse_proc_net_tcp(content), vec![8000, 8080]);
    }

    #[test]
    fn rendered_config_round_trips() {
        let found = vec![Found {
            name: "ollama-11434".into(),
            engine: Engine::Ollama,
            url: "http://127.0.0.1:11434".into(),
            model: Some("llama3".into()),
        }];
        let text = render_config(&found);
        let parsed: crate::sources::Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.endpoints.len(), 1);
        assert_eq!(parsed.endpoints[0].engine, "ollama");
        assert_eq!(parsed.endpoints[0].url, "http://127.0.0.1:11434");
    }

    #[test]
    fn write_config_respects_existing_file() {
        let dir = std::env::temp_dir().join(format!("llmtop-scan-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = std::fs::remove_dir_all(&dir);
        let found = vec![Found {
            name: "vllm-8000".into(),
            engine: Engine::Vllm,
            url: "http://127.0.0.1:8000".into(),
            model: None,
        }];
        write_config(&found, &path, false).unwrap();
        assert!(path.exists());
        // Second write without --force must fail.
        assert!(write_config(&found, &path, false).is_err());
        // With --force it succeeds.
        write_config(&found, &path, true).unwrap();
        // Empty detection never writes.
        let empty_dir =
            std::env::temp_dir().join(format!("llmtop-scan-empty-{}", std::process::id()));
        assert!(write_config(&[], &empty_dir.join("config.toml"), false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod live {
    use super::*;
    #[test]
    #[ignore]
    fn live_scan_finds_local_engines() {
        let found = scan("127.0.0.1", Duration::from_millis(1500));
        assert!(!found.is_empty(), "live scan found nothing");
    }
}
