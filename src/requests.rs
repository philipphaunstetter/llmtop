//! Optional request history from explicitly configured, trusted collector commands.
pub use crate::gateway::Request;
use crate::{Data, Update, archive, engine::LoadedModel, sources::Gateway};
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{Pid, Signal, kill_process_group},
};
use std::{
    collections::BTreeSet,
    io::Read,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_COLLECTOR_BYTES: usize = 2 * 1024 * 1024;
const COLLECTOR_TIMEOUT: Duration = Duration::from_secs(5);
const CANCEL_CHECK: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct History {
    sources: Vec<Option<Data<Vec<Request>>>>,
    rows: Vec<Request>,
}
impl History {
    pub fn new(count: usize) -> Self {
        Self {
            sources: vec![None; count],
            rows: Vec::new(),
        }
    }
    pub fn update(&mut self, index: usize, snapshot: Data<Vec<Request>>) {
        let source = &mut self.sources[index];
        if source.as_ref() == Some(&snapshot) {
            return;
        }
        *source = Some(snapshot);
        self.rows = self
            .sources
            .iter()
            .flatten()
            .filter_map(|s| s.as_ref().ok())
            .flatten()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .rev()
            .take(archive::STORE_MAX)
            .cloned()
            .collect();
    }
    pub fn pending(&self) -> bool {
        self.sources.iter().any(Option::is_none)
    }
    pub fn is_configured(&self) -> bool {
        !self.sources.is_empty()
    }
    pub fn messages(&self) -> impl Iterator<Item = (usize, &str)> {
        self.sources
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match s {
                None => Some((i, "no sample")),
                Some(Err(e)) => Some((i, e.as_str())),
                _ => None,
            })
    }
    pub fn matching<'a>(
        &'a self,
        endpoint: &'a str,
        models: &'a [LoadedModel],
    ) -> impl Iterator<Item = &'a Request> {
        self.rows.iter().filter(move |r| {
            r.endpoint.as_deref().map_or_else(
                || served_model(r, models).is_some(),
                |bound| bound == endpoint,
            )
        })
    }
}

/// Stops in-flight shell commands when a dashboard or recorder exits normally.
pub struct Task {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Task {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn start(
    tx: SyncSender<Update>,
    index: usize,
    interval: Duration,
    mut check: impl FnMut(&AtomicBool) -> Option<Data<Vec<Request>>> + Send + 'static,
) -> Task {
    let stop = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::clone(&stop);
    let thread = thread::spawn(move || {
        while !cancelled.load(Ordering::Relaxed) {
            let started = Instant::now();
            if let Some(result) = check(&cancelled) {
                let mut update = Update::Gateway(index, Box::new(result));
                // Bound pending updates without dropping completed rows.
                loop {
                    if cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    match tx.try_send(update) {
                        Ok(()) => break,
                        Err(TrySendError::Disconnected(_)) => return,
                        Err(TrySendError::Full(value)) => {
                            update = value;
                            thread::park_timeout(CANCEL_CHECK);
                        }
                    }
                }
            }
            while let Some(left) = interval.checked_sub(started.elapsed()) {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                thread::park_timeout(left);
            }
        }
    });
    Task {
        stop,
        thread: Some(thread),
    }
}

pub fn watch(tx: &SyncSender<Update>, index: usize, path: PathBuf) -> Task {
    let mut watcher = archive::Watcher::default();
    start(tx.clone(), index, Duration::from_secs(2), move |_| {
        watcher
            .poll(&path)
            .map_err(|e| format!("history archive: {e:#}"))
            .transpose()
    })
}

pub fn worker(
    tx: &SyncSender<Update>,
    index: usize,
    config: &Gateway,
    api_key: Option<&str>,
    history_only: bool,
) -> Task {
    let interval = Duration::from_secs(config.poll_interval_secs.clamp(1, 60));
    let command = config.command.clone();
    let binding = config
        .endpoint
        .clone()
        .or_else(|| history_only.then(|| config.name.clone()));
    let api_key = api_key.map(str::to_owned);
    let limit = config.max_rows.clamp(1, 1000) as usize;
    start(tx.clone(), index, interval, move |cancelled| {
        Some(
            poll_command(
                &command,
                api_key.as_deref(),
                binding.as_deref(),
                limit,
                COLLECTOR_TIMEOUT,
                cancelled,
            )
            .map_err(|e| format!("{e:#}")),
        )
    })
}

fn wait_slice(deadline: Instant, cancelled: &AtomicBool) -> Result<Duration> {
    ensure!(
        !cancelled.load(Ordering::Relaxed),
        "request collector stopped"
    );
    deadline
        .checked_duration_since(Instant::now())
        .map(|left| left.min(CANCEL_CHECK))
        .context("request collector timed out")
}

fn read_command(
    child: &mut Child,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(ExitStatus, Vec<u8>)> {
    let mut stdout = child.stdout.take().context("missing collector stdout")?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let wait = Timespec::try_from(wait_slice(deadline, cancelled)?)?;
        let mut fds = [PollFd::new(&stdout, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            result => {
                result?;
            }
        }
        let n = stdout.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        ensure!(
            bytes.len() + n <= MAX_COLLECTOR_BYTES,
            "request collector exceeded 2 MiB of output"
        );
        bytes.extend_from_slice(&chunk[..n]);
    }
    loop {
        let wait = wait_slice(deadline, cancelled)?;
        if let Some(status) = child.try_wait()? {
            return Ok((status, bytes));
        }
        thread::park_timeout(wait.min(Duration::from_millis(10)));
    }
}

fn poll_command(
    command: &str,
    api_key: Option<&str>,
    binding: Option<&str>,
    limit: usize,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<Vec<Request>> {
    let deadline = Instant::now() + timeout;
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .process_group(0)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .env_remove("LLMTOP_API_KEY")
        .envs(api_key.into_iter().map(|key| ("LLMTOP_API_KEY", key)))
        .spawn()
        .context("cannot run request collector")?;
    let (status, bytes) = match read_command(&mut child, deadline, cancelled) {
        Ok(result) => result,
        Err(e) => {
            // No successful wait/reap occurred: this is still our own child group.
            let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
            let _ = child.wait();
            return Err(e);
        }
    };
    ensure!(status.success(), "request collector failed ({status})");
    let text =
        std::str::from_utf8(&bytes).context("request collector output must be UTF-8 NDJSON")?;
    let mut rows = BTreeSet::new();
    for (i, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        if api_key.is_some_and(|key| line.contains(key)) {
            bail!("request collector output contained its API key");
        }
        let mut row =
            Request::parse(line).with_context(|| format!("collector record at line {}", i + 1))?;
        row.endpoint = binding.map(str::to_owned);
        rows.insert(row);
        if rows.len() > limit {
            rows.pop_first();
        }
    }
    Ok(rows.into_iter().rev().collect())
}

pub fn served_model<'a>(r: &Request, models: &'a [LoadedModel]) -> Option<&'a LoadedModel> {
    let alias = crate::gateway::model_name(&r.model);
    models
        .iter()
        .find(|m| m.id == r.model)
        .or_else(|| models.iter().find(|m| m.id == alias))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &str, key: Option<&str>) -> Result<Vec<Request>> {
        poll_command(
            command,
            key,
            Some("local"),
            1,
            Duration::from_secs(2),
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn accepts_recent_metadata_independent_of_input_order() {
        assert!(run("true", None).unwrap().is_empty());
        let rows = run("printf '%s\\n' '{\"time\":\"2026-01-01T10:00:00Z\",\"model\":\"local-model\",\"app\":\"desktop\"}' '{\"time\":\"2026-01-01T09:00:00Z\",\"model\":\"local-model\"}'", None).unwrap();
        assert_eq!(rows[0].app(), Some("desktop"));
        assert_eq!(rows[0].endpoint.as_deref(), Some("local"));
        assert!(run("false", None).is_err());
    }

    #[test]
    fn passes_a_test_credential_only_as_environment() {
        assert!(
            run(
                "test \"$LLMTOP_API_KEY\" = fixture-credential",
                Some("fixture-credential")
            )
            .is_ok()
        );
        assert!(run("test -z \"${LLMTOP_API_KEY+x}\"", None).is_ok());
    }

    #[test]
    fn a_long_running_collector_is_stopped() {
        let err = poll_command(
            "sleep 30",
            None,
            None,
            1,
            Duration::from_millis(40),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
    }
}
