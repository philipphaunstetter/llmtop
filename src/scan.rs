//! Unauthenticated HTTP discovery driven by engine fingerprints, not port guesses.
use crate::{engine::Engine, http, sources};
use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io::Write,
    net::Ipv6Addr,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const PORTS: &[u16] = &[11434, 8000, 8001, 8080, 30000];
const MAX_PORTS: usize = 64;
const PROBE_BYTES: usize = 512 * 1024;

fn listen_ports() -> BTreeSet<u16> {
    #[cfg(target_os = "linux")]
    {
        ["/proc/net/tcp", "/proc/net/tcp6"]
            .into_iter()
            .filter_map(|file| std::fs::read_to_string(file).ok())
            .flat_map(|text| parse_proc_net_tcp(&text))
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    BTreeSet::new()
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

fn detect_omlx(body: &str) -> bool {
    let page = body.to_ascii_lowercase();
    let Some((_, rest)) = page.split_once("<title>") else {
        return false;
    };
    rest.split_once("</title>").is_some_and(|(title, _)| {
        let title = title.trim();
        title == "omlx" || title.starts_with("omlx ")
    })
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

pub fn scan(host: &str, explicit_ports: &[u16], timeout: Duration) -> Result<Vec<Found>> {
    let base = base_url(host)?;
    let mut ports: BTreeSet<u16> = if explicit_ports.is_empty() {
        let mut ports: BTreeSet<_> = PORTS.iter().copied().collect();
        if base.host_str().is_some_and(http::is_loopback) {
            let extra = listen_ports();
            let room = MAX_PORTS - ports.len();
            let extra: Vec<_> = extra.difference(&ports).copied().take(room).collect();
            ports.extend(extra);
        }
        ports
    } else {
        explicit_ports.iter().copied().collect()
    };
    ensure!(
        !ports.remove(&0) && ports.len() <= MAX_PORTS,
        "specify up to {MAX_PORTS} nonzero ports"
    );
    let client = http::client(timeout)?;
    let handles: Vec<_> = ports
        .into_iter()
        .map(|port| {
            let mut url = base.clone();
            url.set_port(Some(port)).expect("validated HTTP URL");
            let client = client.clone();
            thread::spawn(move || probe(&client, &url, port))
        })
        .collect();
    Ok(handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect())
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

pub fn run(host: &str, ports: &[u16], write: bool, force: bool, json: bool) -> Result<()> {
    let found = scan(host, ports, Duration::from_millis(700))?;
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
    } else if found.is_empty() {
        println!(
            "No supported engines detected on {}.",
            crate::ui::safe(host)
        );
    } else {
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
    fn parses_listening_ports_from_proc_net() {
        let content = "header\n0: 0100007F:1F40 00000000:0000 0A rest\n1: 0100007F:0BB8 00000000:0000 01 rest\n2: 00000000:1F90 00000000:0000 0A rest";
        assert_eq!(parse_proc_net_tcp(content), [8000, 8080]);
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
