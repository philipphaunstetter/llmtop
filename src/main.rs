mod archive;
mod engine;
mod gateway;
mod http;
mod requests;
mod scan;
mod settings;
mod sources;
mod ui;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use engine::{Endpoint, Sample};
use sources::Source;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

const HISTORY: usize = 60;
const PENDING_UPDATES: usize = 32;
const EXAMPLE_CONFIG: &str = include_str!("../example.toml");

#[derive(Parser)]
#[command(
    version,
    about = "Live terminal dashboard for Ollama, vLLM, SGLang and oMLX"
)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// Repeat NAME=ENGINE:URL (ollama, sglang, vllm, omlx).
    #[arg(long = "endpoint", value_name = "NAME=ENGINE:URL")]
    endpoints: Vec<Endpoint>,
    /// Read endpoints and optional request sources from this TOML file.
    #[arg(short, long, conflicts_with = "endpoints")]
    config: Option<PathBuf>,
    /// Key file for configured collectors, or for one explicit endpoint without collectors.
    #[arg(long)]
    api_key_file: Option<PathBuf>,
    /// Read collector output and the archive, just the archive, or neither.
    #[arg(long, value_enum, default_value = "combined")]
    history: HistoryMode,
    /// Dashboard layout: auto follows the terminal size, full and compact
    /// force a mode. Ignored by --once, scan and collect.
    #[arg(long, value_enum, default_value = "auto")]
    layout: LayoutMode,
    /// Print an example configuration and exit.
    #[arg(long)]
    init: bool,
    /// Print a two-sample snapshot instead of opening the terminal UI.
    #[arg(long)]
    once: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum HistoryMode {
    Combined,
    Stored,
    Off,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, clap::ValueEnum)]
enum LayoutMode {
    /// Size-driven: full layout at 100x30 and above, compact below.
    #[default]
    Auto,
    /// Always the full layout (guard message below 64x26).
    Full,
    /// Always the compact single-column layout (floor 36x14).
    Compact,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Record completed request metadata from configured collectors until stopped.
    Collect {
        /// TOML config with [[gateways]] sections.
        #[arg(short, long)]
        config: Option<PathBuf>,
        /// Read a collector API key from this file, not command-line arguments.
        #[arg(long)]
        api_key_file: Option<PathBuf>,
    },
    /// Check for supported inference engines over unauthenticated HTTP.
    ///
    /// With `--write` on a terminal, an oMLX endpoint that answers with
    /// 401/403 offers a guided API-key setup: the key is entered hidden and
    /// stored in a 0600 file next to the config. Declining writes the
    /// endpoint without a key.
    Scan {
        /// Write detected endpoints to the default config file.
        #[arg(long)]
        write: bool,
        /// Replace the saved config (requires --write).
        #[arg(long, requires = "write")]
        force: bool,
        /// Print detections in JSON format.
        #[arg(long)]
        json: bool,
        /// Verify NAME=ENGINE:URL (vllm, sglang, ollama, omlx) instead of
        /// host/port discovery; repeatable. Entries may also come from
        /// LLMTOP_SCAN_ENDPOINTS (whitespace-separated); cannot combine with
        /// --host or --port.
        #[arg(long = "endpoint", value_name = "NAME=ENGINE:URL")]
        endpoints: Vec<Endpoint>,
        /// Probe this DNS name or IP address (default 127.0.0.1).
        #[arg(long, conflicts_with = "endpoints")]
        host: Option<String>,
        /// Probe only this port (repeat to select multiple ports).
        #[arg(long = "port", value_name = "PORT", conflicts_with = "endpoints")]
        ports: Vec<u16>,
    },
}

type Data<T> = Result<T, String>;
enum Update {
    Engine(usize, Box<Data<Sample>>),
    Gateway(usize, Box<Data<Vec<requests::Request>>>),
}
#[derive(Clone, Copy)]
struct GraphPoint {
    running: Option<f64>,
    queued: Option<f64>,
    input_tps: Option<f64>,
    output_tps: Option<f64>,
}
impl From<&Sample> for GraphPoint {
    fn from(s: &Sample) -> Self {
        Self {
            running: s.running,
            queued: s.queued,
            input_tps: s.input_tps,
            output_tps: s.output_tps,
        }
    }
}
struct Backend {
    name: String,
    engine: gateway::Engine,
    history_only: bool,
    status: Option<Data<Sample>>,
    last_update: Option<Instant>,
    samples: usize,
    history: VecDeque<Option<GraphPoint>>,
}
impl Backend {
    fn new(name: String, engine: gateway::Engine) -> Self {
        Self {
            name,
            engine,
            history_only: false,
            status: None,
            last_update: None,
            samples: 0,
            history: VecDeque::with_capacity(HISTORY),
        }
    }
    fn current(&self) -> Option<&Sample> {
        self.last_update
            .filter(|t| t.elapsed() < Duration::from_secs(7))?;
        self.status.as_ref()?.as_ref().ok()
    }
}
struct App {
    backends: Vec<Backend>,
    selected: usize,
    requests: requests::History,
    settings: settings::Settings,
    settings_error: bool,
    menu: Option<usize>,
    layout: LayoutMode,
}
impl App {
    fn apply(&mut self, update: Update) {
        match update {
            Update::Engine(i, sample) => {
                let backend = &mut self.backends[i];
                backend.samples = backend.samples.saturating_add(1);
                backend.last_update = Some(Instant::now());
                if backend.history.len() == HISTORY {
                    backend.history.pop_front();
                }
                backend
                    .history
                    .push_back(sample.as_ref().as_ref().ok().map(GraphPoint::from));
                backend.status = Some(*sample);
            }
            Update::Gateway(i, rows) => self.requests.update(i, *rows),
        }
    }
    fn total(&self, field: impl Fn(&Sample) -> Option<f64>) -> (Option<f64>, usize) {
        let (sum, count) = self
            .backends
            .iter()
            .filter_map(Backend::current)
            .filter_map(field)
            .fold((0.0, 0), |(sum, count), rate| (sum + rate, count + 1));
        ((count > 0).then_some(sum), count)
    }
}
fn worker(
    tx: SyncSender<Update>,
    update: Arc<AtomicU64>,
    mut poll: impl FnMut() -> Update + Send + 'static,
) {
    thread::spawn(move || {
        loop {
            let started = Instant::now();
            if tx.send(poll()).is_err() {
                break;
            }
            let interval = Duration::from_millis(update.load(Ordering::Relaxed));
            thread::sleep(interval.saturating_sub(started.elapsed()));
        }
    });
}

fn save_preferences(app: &mut App, update: &AtomicU64) {
    update.store(app.settings.update_ms, Ordering::Relaxed);
    app.settings_error = app.settings.save().is_err();
}
fn change_setting(app: &mut App, update: &AtomicU64, dir: i32) {
    match app.menu {
        Some(0) => app.settings.cycle_theme(dir),
        Some(1) => app.settings.cycle_update(dir),
        Some(2) => app.settings.cycle_symbol(dir),
        Some(3) => app.settings.toggle_rounded(),
        _ => return,
    }
    save_preferences(app, update);
}

fn dashboard_config(args: &Args) -> Result<sources::Config> {
    if let Some(path) = &args.config {
        return sources::read_config(path);
    }
    if !args.endpoints.is_empty() {
        let endpoints = args
            .endpoints
            .iter()
            .map(|e| sources::Endpoint {
                name: e.name.clone(),
                engine: e.engine.slug().to_owned(),
                url: e.url().to_string(),
                api_key_file: None,
            })
            .collect();
        return Ok(sources::Config {
            endpoints,
            gateways: Vec::new(),
        });
    }
    if let Some(path) = scan::config_path().filter(|p| p.exists()) {
        return sources::read_config(&path);
    }
    ensure!(
        args.api_key_file.is_none(),
        "use --endpoint or --config when supplying an engine API key"
    );
    let found = scan::scan("127.0.0.1", &[], Duration::from_millis(700))?;
    ensure!(
        !found.is_empty(),
        "no supported engines detected; use --endpoint, --config, or `llmtop scan --write`"
    );
    eprintln!(
        "Detected {} engine(s); use `llmtop scan --write` to save a config.",
        found.len()
    );
    Ok(sources::Config {
        endpoints: found.iter().map(scan::Found::to_endpoint).collect(),
        gateways: Vec::new(),
    })
}

fn main() -> Result<()> {
    let args = Args::parse();
    match &args.command {
        Some(Command::Scan {
            write,
            force,
            json,
            endpoints,
            host,
            ports,
        }) => return scan::run(host.as_deref(), ports, endpoints, *write, *force, *json),
        Some(Command::Collect {
            config,
            api_key_file,
        }) => return run_collect(config.as_deref(), api_key_file.as_deref()),
        None => {}
    }
    if args.init {
        print!("{EXAMPLE_CONFIG}");
        return Ok(());
    }
    let config = dashboard_config(&args)?;
    config.validate()?;
    let history_only = config.endpoints.is_empty();
    let live_requests = args.history == HistoryMode::Combined;
    let has_collectors = !config.gateways.is_empty();
    ensure!(
        !history_only || args.history != HistoryMode::Off,
        "history is disabled and no engines are configured"
    );
    let cli_key_path = args.api_key_file.as_deref();
    if cli_key_path.is_some() && !has_collectors {
        ensure!(
            config.endpoints.len() == 1 && (args.config.is_some() || !args.endpoints.is_empty()),
            "--api-key-file requires one explicitly selected engine; use api_key_file on individual TOML endpoints"
        );
    }
    let cli_key = if has_collectors && !live_requests {
        None
    } else {
        cli_key_path.map(http::read_key).transpose()?
    };
    let endpoint_key = (!has_collectors).then_some(cli_key.as_deref()).flatten();
    let sources = config
        .endpoints
        .iter()
        .enumerate()
        .map(|(i, e)| Source::from_endpoint(e, i, endpoint_key))
        .collect::<Result<Vec<_>>>()?;
    let archive_path = if args.history == HistoryMode::Off {
        None
    } else {
        archive::path()
    };
    ensure!(
        args.history != HistoryMode::Stored || archive_path.is_some(),
        "set XDG_STATE_HOME or HOME to use stored history"
    );
    let stored = usize::from(archive_path.is_some());
    let app_settings = settings::Settings::load();
    let update_ms = Arc::new(AtomicU64::new(app_settings.update_ms));
    let (tx, rx) = mpsc::sync_channel(PENDING_UPDATES);
    let mut backends: Vec<_> = sources
        .into_iter()
        .map(|source| {
            let backend = Backend::new(source.name().to_owned(), source.engine());
            source.worker(&tx, &update_ms);
            backend
        })
        .collect();
    if history_only {
        backends = config
            .gateways
            .iter()
            .map(|source| {
                let mut backend = Backend::new(source.name.clone(), source.engine);
                backend.history_only = true;
                backend
            })
            .collect();
    }
    let mut request_tasks = Vec::new();
    if let Some(path) = archive_path {
        request_tasks.push(requests::watch(&tx, 0, path));
    }
    if live_requests {
        for (i, source) in config.gateways.iter().enumerate() {
            request_tasks.push(requests::worker(
                &tx,
                i + stored,
                source,
                cli_key.as_deref(),
                history_only,
            ));
        }
    }
    drop(tx);
    let mut app = App {
        backends,
        selected: 0,
        requests: requests::History::new(request_tasks.len()),
        settings: app_settings,
        settings_error: false,
        menu: None,
        layout: args.layout,
    };
    if args.once {
        return snapshot(&mut app, rx);
    }
    let mut terminal =
        ratatui::try_init().context("cannot open terminal; use --once without a TTY")?;
    let mut dirty = true;
    let mut last_draw = Instant::now();
    let result = loop {
        for update in rx.try_iter().take(PENDING_UPDATES) {
            app.apply(update);
            dirty = true;
        }
        if dirty || last_draw.elapsed() >= Duration::from_secs(1) {
            if let Err(e) = terminal.draw(|frame| ui::draw(frame, &app)) {
                break Err(e);
            }
            last_draw = Instant::now();
            dirty = false;
        }
        let event = event::poll(Duration::from_millis(150))
            .and_then(|ready| ready.then(event::read).transpose());
        match event {
            Ok(Some(Event::Key(key))) if key.kind != KeyEventKind::Release => {
                dirty = true;
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc if app.menu.is_none() => break Ok(()),
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        break Ok(());
                    }
                    _ if app.menu.is_some() => {
                        let selected = app.menu.unwrap_or(0);
                        match key.code {
                            KeyCode::Char('q') | KeyCode::Esc | KeyCode::Char('m') => {
                                app.menu = None
                            }
                            KeyCode::Up | KeyCode::Char('k') => {
                                app.menu = Some(selected.saturating_sub(1))
                            }
                            KeyCode::Down | KeyCode::Char('j') => {
                                app.menu = Some((selected + 1).min(app.settings.items().len() - 1))
                            }
                            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('+') => {
                                change_setting(&mut app, &update_ms, 1)
                            }
                            KeyCode::Left | KeyCode::Char('h') | KeyCode::Char('-') => {
                                change_setting(&mut app, &update_ms, -1)
                            }
                            KeyCode::Char('r') | KeyCode::Char(' ') => {
                                app.settings.toggle_rounded();
                                save_preferences(&mut app, &update_ms);
                            }
                            _ => {}
                        }
                    }
                    KeyCode::Char('m') => app.menu = Some(0),
                    KeyCode::Up | KeyCode::Char('k') => {
                        app.selected = app.selected.saturating_sub(1)
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        app.selected = (app.selected + 1).min(app.backends.len() - 1)
                    }
                    _ => {}
                }
            }
            Ok(Some(Event::Resize(_, _))) => dirty = true,
            Ok(_) => {}
            Err(e) => break Err(e),
        }
    };
    ratatui::try_restore()?;
    Ok(result?)
}

fn run_collect(config_path: Option<&Path>, api_key_file: Option<&Path>) -> Result<()> {
    let config = if let Some(path) = config_path {
        sources::read_config(path)?
    } else {
        let path = scan::config_path().context("set HOME or XDG_CONFIG_HOME, or pass --config")?;
        sources::read_config(&path)?
    };
    ensure!(
        !config.gateways.is_empty(),
        "`collect` requires at least one configured [[gateways]] command"
    );
    let api_key = api_key_file.map(http::read_key).transpose()?;
    let path = archive::path().context("set HOME or XDG_STATE_HOME to record history")?;
    let mut archive =
        archive::Archive::open(path.clone()).context("cannot open request archive")?;
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    let (tx, rx) = mpsc::sync_channel(PENDING_UPDATES);
    let history_only = config.endpoints.is_empty();
    let tasks: Vec<_> = config
        .gateways
        .iter()
        .enumerate()
        .map(|(i, g)| requests::worker(&tx, i, g, api_key.as_deref(), history_only))
        .collect();
    drop(tx);
    eprintln!("Recording completed requests in {}", path.display());
    let mut dirty = false;
    let mut last_write = None::<Instant>;
    let mut errors = vec![None; tasks.len()];
    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(Update::Gateway(i, result)) => match *result {
                Ok(rows) => {
                    dirty |= archive.extend(rows);
                    errors[i] = None;
                }
                Err(e) => {
                    if errors[i].as_ref() != Some(&e) {
                        eprintln!(
                            "Request source {}: {}",
                            config.gateways[i].name,
                            ui::safe(&e)
                        );
                        errors[i] = Some(e);
                    }
                }
            },
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
        if dirty && last_write.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            archive.save().context("cannot save request archive")?;
            last_write = Some(Instant::now());
            dirty = false;
        }
    }
    drop(tasks);
    for update in rx.try_iter() {
        if let Update::Gateway(_, rows) = update
            && let Ok(rows) = *rows
        {
            dirty |= archive.extend(rows);
        }
    }
    if dirty {
        archive.save().context("cannot save request archive")?;
    }
    eprintln!("Stored {} completed request(s).", archive.len());
    Ok(())
}

fn snapshot(app: &mut App, rx: Receiver<Update>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(9);
    while Instant::now() < deadline
        && (app
            .backends
            .iter()
            .any(|b| !b.history_only && b.samples < 2)
            || app.requests.pending())
    {
        let Ok(update) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) else {
            break;
        };
        app.apply(update);
    }
    for backend in &app.backends {
        let sample = backend.current();
        if let Some(s) = sample {
            println!("{} [{}] {}", backend.name, backend.engine, ui::models(s));
            println!(
                "  running {} | queued {} | {} | input {} tok/s | output {} tok/s ({})",
                ui::rounded(s.running),
                ui::rounded(s.queued),
                ui::capacity(s),
                ui::num(s.input_tps),
                ui::num(s.output_tps),
                s.token_source
            );
            println!(
                "  per request mean: {} in / {} out; TTFT {} s; E2E {} s; reported requests {}",
                ui::rounded(s.mean_input),
                ui::rounded(s.mean_output),
                ui::num(s.mean_ttft),
                ui::num(s.mean_e2e),
                ui::rounded(s.completions)
            );
        } else if backend.history_only {
            println!("{} [{}] request history only", backend.name, backend.engine);
        } else {
            let error = backend
                .status
                .as_ref()
                .and_then(|s| s.as_ref().err())
                .map(String::as_str)
                .unwrap_or("no fresh sample");
            println!("{}: unavailable ({})", backend.name, ui::safe(error));
        }
        for request in app
            .requests
            .matching(&backend.name, sample.map_or(&[], |s| s.models.as_slice()))
            .take(5)
        {
            println!(
                "  {} | app: {} | {} in / {} out | route: {} | {} | {} | caller: {}",
                request.time,
                ui::safe(request.app().unwrap_or("—")),
                ui::count(request.input),
                ui::count(request.output),
                ui::safe(request.route.as_deref().unwrap_or(&request.model)),
                ui::duration(request.duration_ms),
                ui::safe(request.status.as_deref().unwrap_or("—")),
                ui::caller(request)
            );
        }
    }
    let (output, count) = app.total(|s| s.output_tps);
    println!(
        "Total input {} tok/s | total output {} tok/s ({} / {} endpoints reporting output)",
        ui::num(app.total(|s| s.input_tps).0),
        ui::num(output),
        count,
        app.backends.iter().filter(|b| !b.history_only).count()
    );
    for (i, error) in app.requests.messages() {
        eprintln!("Request source {i}: {}", ui::safe(error));
    }
    Ok(())
}
