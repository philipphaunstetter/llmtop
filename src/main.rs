mod engine;
mod gateway;
mod requests;
mod scan;
mod settings;
mod sources;
mod ui;

use anyhow::{Context, Result};
use clap::Parser;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use engine::Endpoint;
use sources::Source;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const HISTORY: usize = 60;
const EXAMPLE_CONFIG: &str = include_str!("../example.toml");

#[derive(Parser)]
#[command(version, about = "Live terminal dashboard for Ollama, vLLM and SGLang")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// Repeat: NAME=ENGINE:http://HOST:PORT (ollama, sglang, vllm).
    #[arg(long = "endpoint", value_name = "NAME=ENGINE:URL")]
    endpoints: Vec<Endpoint>,
    /// TOML config with endpoints and optional read-only request-log sources.
    #[arg(short, long)]
    config: Option<std::path::PathBuf>,
    /// Read a collector API key from this file, not command-line arguments.
    #[arg(long, name = "api-key-file")]
    api_key_file: Option<std::path::PathBuf>,
    /// Print an example portable configuration and exit.
    #[arg(long)]
    init: bool,
    /// Print a two-sample snapshot instead of opening the terminal UI.
    #[arg(long)]
    once: bool,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Keep polling configured request collectors into the local store.
    Collect {
        /// TOML config with [[gateways]] sections.
        #[arg(short, long)]
        config: Option<std::path::PathBuf>,
        /// Read a collector API key from this file, not command-line arguments.
        #[arg(long, name = "api-key-file")]
        api_key_file: Option<std::path::PathBuf>,
    },
    /// Probe this device for Ollama/vLLM/SGLang and print or write a config.
    Scan {
        /// Write detected endpoints to the default config file.
        #[arg(long)]
        write: bool,
        /// Overwrite an existing config file.
        #[arg(long)]
        force: bool,
        /// Print JSON instead of a human-readable list.
        #[arg(long)]
        json: bool,
        /// Probe this host instead of 127.0.0.1.
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
    },
}
type Data<T> = Result<T, String>;
enum Update {
    Engine(usize, Box<Data<engine::Sample>>),
    Gateway(usize, Box<Data<Vec<requests::Request>>>),
}
struct Backend {
    name: String,
    engine: gateway::Engine,
    status: Option<Data<engine::Sample>>,
    last_update: Option<Instant>,
    samples: usize,
    history: VecDeque<Option<engine::Sample>>,
}
impl Backend {
    fn new(name: String, engine: gateway::Engine) -> Self {
        Self {
            name,
            engine,
            status: None,
            last_update: None,
            samples: 0,
            history: VecDeque::new(),
        }
    }
    fn current(&self) -> Option<&engine::Sample> {
        self.last_update
            .filter(|t| t.elapsed() < Duration::from_secs(7))?;
        self.status.as_ref()?.as_ref().ok()
    }
}
struct App {
    backends: Vec<Backend>,
    selected: usize,
    requests: Vec<Option<Data<Vec<requests::Request>>>>,
    settings: settings::Settings,
    menu: Option<usize>,
}
impl App {
    fn apply(&mut self, update: Update) {
        match update {
            Update::Engine(i, sample) => {
                let backend = &mut self.backends[i];
                backend.samples += 1;
                backend.last_update = Some(Instant::now());
                if backend.history.len() == HISTORY {
                    backend.history.pop_front();
                }
                backend
                    .history
                    .push_back(sample.as_ref().as_ref().ok().cloned());
                backend.status = Some(*sample);
            }
            Update::Gateway(i, rows) => self.requests[i] = Some(*rows),
        }
    }
    fn total(&self, field: impl Fn(&engine::Sample) -> Option<f64>) -> (Option<f64>, usize) {
        let rates: Vec<_> = self
            .backends
            .iter()
            .filter_map(Backend::current)
            .filter_map(field)
            .collect();
        ((!rates.is_empty()).then(|| rates.iter().sum()), rates.len())
    }
}
fn worker(
    tx: Sender<Update>,
    update: Arc<AtomicU64>,
    mut poll: impl FnMut() -> Update + Send + 'static,
) {
    thread::spawn(move || {
        loop {
            let started = Instant::now();
            if tx.send(poll()).is_err() {
                break;
            }
            let interval = Duration::from_millis(update.load(Ordering::Relaxed).clamp(50, 60_000));
            thread::sleep(interval.saturating_sub(started.elapsed()));
        }
    });
}

fn change_setting(app: &mut App, update: &Arc<AtomicU64>, dir: i32) {
    match app.menu.unwrap_or(0) {
        0 => app.settings.cycle_theme(dir),
        1 => app.settings.cycle_update(dir),
        2 => app.settings.cycle_symbol(dir),
        _ => {}
    }
    update.store(app.settings.update_ms, Ordering::Relaxed);
    if let Err(e) = app.settings.save() {
        eprintln!("cannot save settings: {e:#}");
    }
}
fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(Command::Scan {
        write,
        force,
        json,
        host,
    }) = args.command
    {
        return scan::run(&host, write, force, json);
    }
    if let Some(Command::Collect {
        config,
        api_key_file,
    }) = args.command
    {
        return run_collect(config, api_key_file);
    }
    if args.init {
        println!("{EXAMPLE_CONFIG}");
        return Ok(());
    }
    let config = if let Some(path) = args.config {
        sources::read_config(&path)?
    } else if !args.endpoints.is_empty() {
        sources::Config {
            endpoints: args
                .endpoints
                .iter()
                .map(|e| sources::Endpoint {
                    name: e.name.clone(),
                    engine: format!("{}", e.engine),
                    url: e.url().to_string(),
                })
                .collect(),
            gateways: Vec::new(),
        }
    } else {
        // No explicit configuration: use the saved config if one exists,
        // otherwise discover engines on this device automatically.
        match scan::config_path().filter(|p| p.exists()) {
            Some(path) => sources::read_config(&path)?,
            None => {
                let found = scan::scan("127.0.0.1", Duration::from_millis(700));
                anyhow::ensure!(
                    !found.is_empty(),
                    "no Ollama/vLLM/SGLang engines detected on this device; \nuse --endpoint, --config, or `llmtop scan --write`"
                );
                eprintln!(
                    "Auto-detected {} engine(s) on this device; run `llmtop scan --write` to save a config.",
                    found.len()
                );
                sources::Config {
                    endpoints: found
                        .iter()
                        .map(|f| sources::Endpoint {
                            name: f.name.clone(),
                            engine: f.engine.slug().to_owned(),
                            url: f.url.clone(),
                        })
                        .collect(),
                    gateways: Vec::new(),
                }
            }
        }
    };
    let api_key = args
        .api_key_file
        .map(std::fs::read_to_string)
        .transpose()?
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    let (tx, rx) = mpsc::channel();
    let app_settings = settings::Settings::load();
    let update_ms = Arc::new(AtomicU64::new(app_settings.update_ms));
    let mut backends = config
        .endpoints
        .iter()
        .enumerate()
        .map(|(i, endpoint)| {
            let source = Source::from_endpoint(endpoint, i)?;
            let name = source.name().to_owned();
            let engine = source.engine();
            source.worker(&tx, &update_ms, api_key.as_deref());
            Ok(Backend::new(name, engine))
        })
        .collect::<Result<Vec<_>>>()?;
    // Request history: the on-disk store recorded by `llmtop collect` first,
    // then any live collectors configured in the config file.
    let mut requests = Vec::new();
    if let Some(path) = requests::store_path() {
        let stored = requests::read_store(&path);
        if !stored.is_empty() {
            requests.push(Some(Ok(stored)));
        }
    }
    for source in &config.gateways {
        let index = requests.len();
        requests::worker(
            &tx,
            index,
            &requests::Config {
                command: source.command.clone(),
                poll_interval_secs: source.poll_interval_secs,
                max_rows: source.max_rows,
            },
            api_key.as_deref(),
        );
        requests.push(None);
    }
    if backends.is_empty()
        && let Some(source) = config.gateways.first()
    {
        backends.push(Backend::new(
            format!("{} ({})", source.name, source.engine),
            source.engine,
        ));
    }
    anyhow::ensure!(
        !backends.is_empty(),
        "configure --endpoint or --config; see --init"
    );
    let mut app = App {
        backends,
        selected: 0,
        requests,
        settings: app_settings,
        menu: None,
    };
    if args.once {
        return snapshot(&mut app, rx);
    }
    let mut terminal =
        ratatui::try_init().context("cannot open terminal; use --once without a TTY")?;
    let result = loop {
        for update in rx.try_iter() {
            app.apply(update);
        }
        if let Err(e) = terminal.draw(|frame| ui::draw(frame, &app)) {
            break Err(e);
        }
        match event::poll(Duration::from_millis(150))
            .and_then(|ready| ready.then(event::read).transpose())
        {
            Ok(Some(Event::Key(key))) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Char('q') | KeyCode::Esc if app.menu.is_none() => break Ok(()),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break Ok(()),
                _ if app.menu.is_some() => {
                    let count = app.settings.items().len();
                    match key.code {
                        KeyCode::Char('q') | KeyCode::Esc | KeyCode::Char('m') => app.menu = None,
                        KeyCode::Up | KeyCode::Char('k') => {
                            app.menu = Some(app.menu.unwrap_or(0).saturating_sub(1))
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            app.menu = Some((app.menu.unwrap_or(0) + 1).min(count - 1))
                        }
                        KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('+') => {
                            change_setting(&mut app, &update_ms, 1)
                        }
                        KeyCode::Left | KeyCode::Char('h') | KeyCode::Char('-') => {
                            change_setting(&mut app, &update_ms, -1)
                        }
                        KeyCode::Char('r') | KeyCode::Char(' ') => {
                            app.settings.toggle_rounded();
                            if let Err(e) = app.settings.save() {
                                eprintln!("cannot save settings: {e:#}");
                            }
                        }
                        _ => {}
                    }
                }
                KeyCode::Char('m') => app.menu = Some(0),
                KeyCode::Up | KeyCode::Char('k') => app.selected = app.selected.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => {
                    app.selected = (app.selected + 1).min(app.backends.len() - 1)
                }
                _ => {}
            },
            Ok(_) => {}
            Err(e) => break Err(e),
        }
    };
    ratatui::try_restore()?;
    Ok(result?)
}
fn run_collect(
    config_path: Option<std::path::PathBuf>,
    api_key_file: Option<std::path::PathBuf>,
) -> Result<()> {
    let config = if let Some(path) = config_path {
        sources::read_config(&path)?
    } else {
        let path = scan::config_path().filter(|p| p.exists()).context(
            "no saved config; pass --config with [[gateways]] sections or run `llmtop scan --write` first",
        )?;
        sources::read_config(&path)?
    };
    anyhow::ensure!(
        !config.gateways.is_empty(),
        "the config has no [[gateways]] section; a collector command is required to record request history"
    );
    let api_key = api_key_file
        .map(std::fs::read_to_string)
        .transpose()?
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    let store_path = requests::store_path()
        .context("cannot determine a state directory for the request store")?;
    let mut merged = requests::read_store(&store_path);
    let mut seen: std::collections::HashSet<String> =
        merged.iter().map(requests::fingerprint).collect();
    let (tx, rx) = mpsc::channel();
    for source in &config.gateways {
        requests::worker(
            &tx,
            0,
            &requests::Config {
                command: source.command.clone(),
                poll_interval_secs: source.poll_interval_secs,
                max_rows: source.max_rows,
            },
            api_key.as_deref(),
        );
    }
    eprintln!("recording requests into {}", store_path.display());
    let mut last_write = Instant::now() - Duration::from_secs(2);
    for update in rx.iter() {
        let mut changed = false;
        if let Update::Gateway(_, rows) = update
            && let Ok(list) = *rows
        {
            for request in list {
                if seen.insert(requests::fingerprint(&request)) {
                    merged.push(request);
                    changed = true;
                }
            }
        }
        if changed && last_write.elapsed() >= Duration::from_secs(1) {
            if merged.len() > requests::STORE_MAX {
                merged.drain(..merged.len() - requests::STORE_MAX);
            }
            requests::write_store(&store_path, &merged)
                .context("cannot write the request store")?;
            last_write = Instant::now();
            eprintln!("request store: {} record(s)", merged.len());
        }
    }
    Ok(())
}
fn snapshot(app: &mut App, rx: Receiver<Update>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(9);
    while app.backends.iter().any(|b| b.samples < 2) || app.requests.iter().any(|g| g.is_none()) {
        if let Ok(update) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            app.apply(update);
        } else {
            break;
        }
    }
    for backend in &app.backends {
        if let Some(s) = backend.current() {
            println!("{} [{}] {}", backend.name, backend.engine, ui::models(s));
            println!(
                "  running {} | queued {} | KV {} | input {} tok/s | output {} tok/s ({})",
                ui::rounded(s.running),
                ui::rounded(s.queued),
                ui::percent(s.kv_fraction),
                ui::num(s.input_tps),
                ui::num(s.output_tps),
                s.token_source
            );
            println!(
                "  per request mean: {} in / {} out; TTFT {} s; E2E {} s; completions {} (sample)",
                ui::rounded(s.mean_input),
                ui::rounded(s.mean_output),
                ui::num(s.mean_ttft),
                ui::num(s.mean_e2e),
                ui::rounded(s.completions)
            );
            let rows = crate::requests::merged_rows(&app.requests, &s.models);
            for request in rows.into_iter().take(5) {
                println!(
                    "  {} | app: {} | {} in / {} out | route: {} | {} | {} | caller: {}",
                    ui::safe(&request.time),
                    ui::safe(request.app().unwrap_or("—")),
                    ui::count(request.input),
                    ui::count(request.output),
                    ui::safe(request.route.as_deref().unwrap_or(request.model.as_str())),
                    ui::duration(request.duration_ms),
                    ui::safe(request.status.as_deref().unwrap_or("—")),
                    ui::caller(request)
                );
            }
        } else {
            let error = backend
                .status
                .as_ref()
                .and_then(|s| s.as_ref().err())
                .map(String::as_str)
                .unwrap_or("no fresh sample");
            println!("{}: unavailable ({})", backend.name, ui::safe(error));
        }
    }
    println!(
        "Total input {} tok/s | total output {} tok/s ({} / {} endpoints reporting output)",
        ui::num(app.total(|s| s.input_tps).0),
        ui::num(app.total(|s| s.output_tps).0),
        app.total(|s| s.output_tps).1,
        app.backends.len()
    );
    for (i, source) in app.requests.iter().enumerate() {
        if let Some(Err(err)) = source {
            eprintln!("Request source {i}: {}", ui::safe(err));
        }
        if source.is_none() {
            eprintln!("Request source {i}: no sample");
        }
    }
    Ok(())
}
