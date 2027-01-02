# llmtop

`llmtop` is a btop-style terminal dashboard for local and self-hosted LLM
inference. It shows live input/output throughput, running and queued requests,
model capacity and available latency statistics for **Ollama, vLLM, SGLang and
oMLX**. Use it directly against an engine, with or without a gateway. A separate,
optional collector can show recent completed requests and keep their metadata
while the dashboard is closed.

## Install

Prebuilt binaries support **Linux (glibc 2.35+, not musl)**, both x86-64 and
arm64, and **macOS on Apple Silicon only** (arm64). The native CLI does not
need Node.js. Windows has no supported native build; on Windows, run the Linux
build inside WSL. For macOS, use the matching Node architecture for npm.

### GitHub Releases (no Node.js needed)

Download the binary for your platform and `SHA256SUMS` from
[Releases](https://github.com/philipphaunstetter/llmtop/releases). For example,
for Linux x86-64:

```sh
grep '  llmtop-x86_64-unknown-linux-gnu$' SHA256SUMS | sha256sum --check
mkdir -p "$HOME/.local/bin"
install -m 755 llmtop-x86_64-unknown-linux-gnu "$HOME/.local/bin/llmtop"
```

On macOS, use `shasum -a 256 -c` instead of `sha256sum --check`. Release
filenames use `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` and
`aarch64-apple-darwin`. Add `~/.local/bin` to your
`PATH` if needed. If a binary is incompatible with your OS or libc, build from
source.

### npm

The npm package name is **`@newflow/llmtop`**; its installed command is `llmtop`.
The unscoped `llmtop` package on npm is **not** this project. The tarball embeds
all three native binaries and needs no secondary download. Use Node.js 16+ (a
currently supported Node LTS is recommended).

```sh
npm install -g @newflow/llmtop
```

If the registry returns `404` (the first publication needs maintainer
approval), download `newflow-llmtop-<version>.tgz` from the GitHub release
instead, verify it against `SHA256SUMS`, and install the local file:

```sh
npm install -g ./newflow-llmtop-0.1.24.tgz
```

The npm postinstall runs a best-effort local `scan --write`; it never replaces
a saved config and never prompts (its stdio is ignored, so the guided key
setup below stays out of install runs). Set `LLMTOP_SCAN_ENDPOINTS` to verify
specific engines at
install time (see [Discovery](#discovery)). Explicit-endpoint probes are
sequential, so the install-time scan is capped at 30 s; if it is exceeded or
fails, run `llmtop scan --write` manually. Set `LLMTOP_SKIP_SCAN=1` or use
`npm install --ignore-scripts` to skip that scan. The bundled binary still works
with scripts disabled. Avoid `sudo npm install` if you want configuration in
your own home directory.

### Build from source

Requires Rust/Cargo **1.89+** and the platform C compiler/linker (for example,
`build-essential` on Debian/Ubuntu or Xcode Command Line Tools on macOS).

```sh
git clone https://github.com/philipphaunstetter/llmtop.git
cd llmtop
cargo install --locked --path .
# Or: cargo build --release --locked && ./target/release/llmtop --version
```

## Quick start

1. Start the engine separately and make its metrics or status API available.
2. Run `llmtop scan` to see what responds. Use `llmtop scan --write` to save a
   detected configuration, or specify an endpoint directly.
3. Run `llmtop` for the TUI, or `llmtop --once` for plain text without a TTY.

```sh
llmtop --endpoint local=sglang:http://127.0.0.1:30000 --once
llmtop --endpoint local=ollama:http://127.0.0.1:11434 \
       --endpoint gpu=vllm:http://127.0.0.1:8000
```

Use the base URL of one engine instance, not `/metrics` or `/v1`. If you
reverse proxy a single engine under a prefix, give the prefix as the base URL.
Do not use a load-balanced generation URL for counters: successive samples must
come from the same instance. Endpoint URLs cannot contain credentials, a query
string or a fragment.

## Supported engines

| Engine ID | Read-only endpoints | Typical reporting |
| --- | --- | --- |
| `vllm` ([vLLM](https://github.com/vllm-project/vllm)) | `/metrics`, `/v1/models` | Running/queued, input/output token counters, KV load, request-size/latency histogram means and the completion counter, when exported. |
| `sglang` ([SGLang](https://github.com/sgl-project/sglang)) | `/metrics`, `/v1/models` | Running/queued, throughput, KV occupancy/pool, request counters and available histograms. Start SGLang with `--enable-metrics`. |
| `ollama` ([Ollama](https://github.com/ollama/ollama)) | `/metrics` when available; `/api/ps` | With compatible `ollama_` metrics you get gauges and any published token counters. A stock or older server returning 404 on `/metrics` can list loaded models via `/api/ps`, but cannot supply throughput or queues. Set that endpoint manually. |
| `omlx` ([oMLX](https://github.com/jundot/omlx)) | `/api/status`, or `/admin/api/stats?scope=session` if status returns 404; `/v1/models`; `/admin/api/activity` for live token rates | Active/waiting requests, live input/output tok/s while requests prefill or generate (the admin API needs the main API key; sub keys, old builds and denials fall back to completed-request counters) and model memory usage. Model memory is **not** a KV percentage. No TTFT or end-to-end latency if not reported by this adapter. |

Availability depends on server version, options and exporter. OpenAI API
compatibility alone does not provide operational metrics. A generic collector
can supply request history for a different engine, not its live gauges.

### Discovery

```sh
llmtop scan                     # loopback over HTTP
llmtop scan --json               # engine IDs, URLs, names, optional model
llmtop scan --port 18000        # only this port; repeat --port as needed
llmtop scan --host mac.local --port 8000
llmtop scan --endpoint mac=omlx:http://192.168.1.50:8000  # verify exact URLs; repeatable
llmtop scan --write             # write a new default config
llmtop scan --write --force     # replace the whole config; back it up first
```

Without `--port`, discovery tries common ports (11434, 8000, 8001, 8080,
30000). On loopback it also enumerates local TCP listening sockets — from
`/proc/net/tcp*` on Linux and from `lsof` (same-user processes, no extra
privileges) on macOS — probing up to 64 ports in total; when enumeration is
unavailable it falls back to the common ports. On another host it does not
enumerate listening sockets; specify `--port` for nonstandard ports. Loopback
targets are also probed on the other loopback stack (`::1` alongside
`127.0.0.1`), and one engine instance found on both yields a single entry.
Probe only systems you own or administer. Discovery never sends credentials,
follows redirects or discovers collector commands. It identifies engines from
metric prefixes, an oMLX `/api/status` payload or the title of a branded oMLX
admin page — such as "Login - oMLX Admin" — not from the port number. An oMLX
with an API key configured still answers its admin pages, so it is discovered
through the branded login title. An interactive `scan --write` then tests its
`/api/status` and, on 401/403, offers the [guided key setup](#guided-api-key-setup-for-keyed-omlx)
below; unattended runs write the endpoint without `api_key_file`, and
monitoring a keyed endpoint requires one. Auth-only pages, HTTPS-only
servers or responses over the 512 KiB discovery limit may require manual
config. When nothing responds, scan reports the hosts and ports it probed and
how to proceed. Empty detection never writes a config. `--json --write` keeps
JSON on stdout and write diagnostics on stderr. An unsuccessful write returns
a nonzero status.

`--endpoint NAME=ENGINE:URL` skips host/port discovery and verifies those
exact URLs instead (http or https, optional reverse-proxy path, no credentials,
query or fragment). An endpoint that answers but only with authentication is
reported, not written: scan never sends credentials on its own. An interactive
`scan --write` offers the [guided key setup](#guided-api-key-setup-for-keyed-omlx)
below for an oMLX endpoint whose every identifying path answers 401/403;
otherwise configure it manually with `api_key_file`. `LLMTOP_SCAN_ENDPOINTS`
holds the same whitespace-separated entries for unattended runs — the npm
postinstall `scan --write` picks them up, so an oMLX on a Mac at a custom host
or port is found at install time:

```sh
LLMTOP_SCAN_ENDPOINTS="mac=omlx:http://mac-mini.local:8000 office=vllm:https://gpu.internal/v1" \
  llmtop scan --write
```

`--endpoint` and `LLMTOP_SCAN_ENDPOINTS` cannot combine with `--host`/`--port`.
An explicit endpoint is verified when the engine's identifying paths return
2xx — oMLX: `/api/status`, the admin stats API or the admin page title; the
others: `/metrics` or the model list — unless a probe fingerprints a different
engine (that endpoint fails, naming both) or every response requires
authentication. Strict fingerprinting applies only to discovery, which claims
an engine only from an unambiguous metric prefix, oMLX status JSON or the
branded admin page.

### Guided API-key setup for keyed oMLX

`scan --write` on an interactive terminal (stdin and stdout both terminals, no
`--json`) tests a discovered oMLX endpoint with `GET /api/status` and, when it
answers 401/403, asks for the API key instead of only printing a hint. The key
is entered with hidden (non-echoed) input, verified against the endpoint, and
stored in a `0600` file next to `config.toml` — the written config then
references it as `api_key_file = "./<endpoint-name>.key"`. The key itself is
never echoed, logged, or written into the TOML; only its path is. A wrong key
re-prompts, up to three attempts. Declining (empty Enter, Esc or Ctrl-C) is
safe: scan falls back to writing the endpoint without a key and warns how to
configure it manually. An existing key file is only replaced after an explicit
`y` confirmation, and symlinks are never written through. The same flow serves
an explicit `--endpoint` oMLX whose every identifying path answers 401/403.

The prompt never fires without a terminal: `--json`, CI and the npm
postinstall `scan --write` (stdio ignored) run exactly as before, make no
extra requests, and never hang. As everywhere else in llmtop, the key travels
only as Bearer authorization and only over loopback HTTP or HTTPS — a
non-loopback HTTP endpoint is not prompted and keeps the manual configuration.
Manual `api_key_file` setup remains available at any time, and scan never
auto-sends credentials or reads another app's settings.

## Configuration and CLI reference

Configuration precedence: **`--config` or repeated `--endpoint`** (mutually
exclusive), then the saved `$XDG_CONFIG_HOME/llmtop/config.toml` (default
`~/.config/llmtop/config.toml`), then in-memory loopback discovery. The default
path is read if it exists; runtime fallback does not save it. A bad config
reports an error rather than silently falling back. Endpoint and collector
names must be distinct.

```sh
llmtop --init > llmtop.toml  # edit the emitted example before use
llmtop -c ./llmtop.toml --once
```

```toml
[[endpoints]]
name = "mac"
engine = "omlx"
url = "http://127.0.0.1:8000"
api_key_file = "./omlx.key"  # Optional standalone file; relative to this TOML.
```

| Command or flag | Meaning |
| --- | --- |
| `llmtop` | Open the interactive dashboard. |
| `-c`, `--config PATH` | Read a particular TOML file. |
| `--endpoint NAME=ENGINE:URL` | Add one explicitly selected engine; repeat for more. |
| `--once` | Wait for up to two samples per engine (up to nine seconds) and print a best-effort snapshot. Shows up to five recent completions per endpoint. Not an engine health check. |
| `--history combined\|stored\|off` | Merge live collectors and the local archive (default), read just the archive, or skip both. This does not start/stop a separate recorder. |
| `--layout auto\|full\|compact` | Dashboard layout. `auto` (default) draws the full layout at 100×30 and above and a compact single-column layout below; `full` and `compact` force a mode. Ignored by `--once`, `scan` and `collect`. |
| `--api-key-file PATH` | Top-level key file for configured collectors, or for one explicit engine if no collectors are configured. For multiple engines or mixed setups, prefer endpoint-specific `api_key_file` paths. |
| `--init` | Print [the example TOML](example.toml). |
| `--help`, `--version` | Print command help or the installed version. `scan --help` and `collect --help` list subcommand options. |
| `scan [--host HOST] [--port PORT] [--endpoint NAME=ENGINE:URL] [--json] [--write [--force]]` | Detect engines and optionally write endpoint config. `--endpoint` verifies exact URLs instead of discovery; `LLMTOP_SCAN_ENDPOINTS` supplies the same entries. An interactive `--write` offers the [guided key setup](#guided-api-key-setup-for-keyed-omlx) for keyed oMLX endpoints. |
| `collect [-c PATH] [--api-key-file PATH]` | Run the opt-in request history recorder in the foreground. Stop with Ctrl+C. Uses the saved config when `-c` is omitted. |

Keep key files outside version control and readable only by your user (`chmod
600`). `api_key_file` never stores the key itself in TOML. The guided scan
setup below creates key files as `0600` automatically. Engine keys go only
to the named endpoint as Bearer authorization. Direct HTTP with credentials is
allowed only on loopback; use HTTPS with a trusted certificate otherwise. To
monitor oMLX protected by an API key, set `api_key_file` as above, or supply
`--api-key-file "$HOME/.config/llmtop/omlx.key"` with a single `--endpoint`.
Top-level collector keys go to those configured child processes as
`LLMTOP_API_KEY`; an inherited value of that variable is ignored. CLI paths are
relative to the working directory. Keys are not included in arguments passed to
executables, settings, or archive records.

## Dashboard and controls

The dashboard is size-driven and follows the terminal size live — there is
no shell-app or environment detection. At **100 columns × 30 rows and above**
it draws the full layout: endpoint table, model/capacity panel, four graphs
and the wide request-history table (120 × 40 makes it easier to read). Below
that it switches to the compact single-column layout, which stays usable
from about **40 × 16** and needs at least **36 × 14**. Below that floor — or
below **64 × 26** with `--layout full` — llmtop prints a wrapped hint instead
of a layout. Force a mode with `--layout auto|full|compact` (the default
`auto` follows the size); `--once`, `scan` and `collect` ignore it. Run
`--once` in CI, redirects, or without a TTY — it prints a plain-text snapshot
at any size.

Compact shows the selected endpoint's name, engine and status (live,
history, polling or unavailable), running, queue and load plus input/output
rates as numbers, the model line and capacity gauge, one output tok/s graph,
compact recent-request rows and the options footer. Full adds totals and the
poll interval in the top bar, the endpoint table, the kv panel's mean-request
and latency stats, the input tok/s, running and queued graphs, and the full
history table with caller IP at 104+ columns.

| Keys | Action |
| --- | --- |
| `↑`/`↓`, `k`/`j` | Select an endpoint; in Options, select a setting. |
| `m` | Open or close Options. |
| `←`/`→`, `h`/`l`, `-`/`+` | Change the selected setting in Options. |
| `r` or `Space` | Toggle rounded corners in Options. |
| `q` or `Esc` | Close Options, or quit when it is closed. |
| `Ctrl+C` | Quit. |

Options: theme (`classic`, `nord`, `amber`, `dracula`, `gruvbox`, `catppuccin`,
`tokyo-night`, `high-contrast`); engine interval (50/250/500/1000/2000 ms,
default 500); graph style (`bar`, `line`, `dot`); and rounded corners. Settings
apply live and are saved separately from endpoint configuration.

- **Live graphs:** at most 60 in-memory samples of input/output tok/s and
  running/queued gauges for the selected endpoint. The newest sample is on the
  right; samples spread across the full panel width. Graphs start when the
  dashboard starts, not when `collect` starts.
- **Rates:** counter differences over elapsed time. The first sample, missing
  series and detected resets show `—`. Zero means a measured zero. The top bar
  sums available fresh rates across endpoints. SGLang prefers scheduler
  prefill-compute (not cached input) and decode counters, with request-token
  counters as a fallback. oMLX shows live per-request rates from
  `/admin/api/activity` while requests prefill or generate; this needs the
  main API key, so sub keys, older builds and denied admin APIs fall back to
  completion counters — and oMLX updates those counters when requests
  complete, so counter rates can be bursty even during steady generation.
- **Request size and latency:** means from available histograms (TTFT = time to
  first token; E2E = end-to-end) or oMLX session counters for mean token counts.
  Reported requests are cumulative engine counters, not counts in the last
  graph interval. Stats are operational estimates, not billing figures.
- **Capacity and context:** `%load` is KV occupancy or, for oMLX, model memory
  used vs. the reported limit. The history table's `ctx` is
  `(input + output) / max_model_len` when the individual model advertises its
  context limit. The shared KV pool is not a request's context window.
- **History:** shows **completed** requests, with UTC time, explicit app label,
  route/model, token counts, context, duration and status. Caller IP is shown
  at 104+ columns and in `--once`; the collector may see a proxy/NAT address.
  The table is not a list of active request IDs or clients.

## Optional request history

Live engine metrics are aggregates. `llmtop` cannot infer individual requests,
prompts, users or app names from them. Set up a trusted command that reads
metadata from a source you already operate. It need not be LiteLLM or a database.
Commands run using `sh -c`, under your account, with no stdin and no sandbox.
Only use config files and scripts you trust. Run read-only collectors with the
least privilege possible; don't point them at raw prompt or response logs.

```toml
[[gateways]]
name = "recent-requests"
engine = "other"
endpoint = "mac"  # optional: bind this source's rows to an endpoint above
command = "node /absolute/path/to/metadata-collector.mjs"
poll_interval_secs = 5
max_rows = 100
```

`engine` is `vllm`, `sglang`, `ollama`, `omlx` or `other`. With all endpoints
omitted the dashboard is history-only and each collector gets its own view.
With endpoints present, a binding limits a source to that endpoint; leave it
out to match rows by model ID. Well-known provider prefixes such as `openai/`
can be stripped for matching. Use explicit bindings if two endpoints serve
the same model name and you can collect them separately. Use separate XDG state
directories for unrelated deployments so they don't share an archive.

Emit UTF-8 NDJSON to stdout: one record per line, in any order. Exit zero on
success, including when there are no rows. The most recent valid `max_rows`
remain. Repeat recently completed rows if needed; exact duplicate metadata is
collapsed. This is a recent-window poller, not an exactly-once audit log.

```json
{"time":"2026-01-02T03:04:05Z","model":"local-model","app":"desktop","route":"chat","input":100,"output":20,"duration_ms":900,"status":"success","caller":"127.0.0.1"}
```

| Field | Contract |
| --- | --- |
| `time`, `model` | Required RFC 3339 timestamp and nonempty model ID (max 256 bytes). Time is normalized to UTC. |
| `app`, `route`, `status` | Optional strings (128, 256, 64 bytes respectively). `app` should be an explicit, self-reported label, e.g. from a trusted collector's mapping of `app:desktop`. User-Agent and API-key aliases are not app identities. |
| `input`, `output`, `duration_ms` | Optional nonnegative integer token counts and duration in milliseconds. Use `null` or omit an unavailable value; do not make up a zero. |
| `caller` | Optional single IPv4/IPv6 address, not a header list or hostname. |

Unknown fields (including old `key_alias` values) are ignored. Do not send API
keys, prompts, responses or request bodies in any field. Labels are not trusted
identities. Text fields must not contain control characters. Polling is clamped
to 1–60 seconds and 1–1000 rows. Each command has a five-second timeout and a
2 MiB stdout limit; lines are limited to 2 KiB. Invalid rows, command errors
and timeouts fail that poll without exposing its stdout/stderr as diagnostics.
Choose `max_rows` and a poll interval that cover your request rate; completions
can be missed if they roll out of the source's window between polls.

[The optional LiteLLM example](examples/collectors/litellm-spend-logs.sh) queries
only metadata on PostgreSQL 16+ in a read-only transaction. It expects UTC
spend-log timestamps and Docker access. Set `LITELLM_DB_CONTAINER` to your
container (required); `LITELLM_DB_USER`, `LITELLM_DB_NAME` and
`LLMTOP_COLLECT_LIMIT` may override its defaults. Use a DB role limited to the
required metadata columns. No gateway or database is required by the CLI itself.

### Keep collecting when the TUI is closed

```sh
llmtop collect --config ./llmtop.toml            # foreground; can be supervised
llmtop --config ./llmtop.toml --history stored   # only read the archive
```

The dashboard reloads a changed archive about every two seconds. Use `stored`
while the recorder runs to avoid polling the same live source twice. Without a
recorder, `combined` can display configured collectors directly without writing
history. For a Linux user service, place the following in
`~/.config/systemd/user/llmtop-collect.service`, replacing both paths with your
own absolute paths:

```ini
[Unit]
Description=llmtop request metadata recorder

[Service]
ExecStart=/absolute/path/to/llmtop collect --config /absolute/path/to/llmtop.toml
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now llmtop-collect.service
systemctl --user status llmtop-collect.service
# To stop recording and disable startup:
systemctl --user disable --now llmtop-collect.service
```

On macOS run it in a separate terminal or supervise it with a user LaunchAgent.
Installation does not start a recorder or install a service.

## Files, privacy and resource use

| File | Written by | Contents |
| --- | --- | --- |
| `$XDG_CONFIG_HOME/llmtop/config.toml` (`~/.config/llmtop/config.toml`) | `scan --write` or you | Endpoint URLs and user-added collector config. Discovery writes endpoints only. |
| `$XDG_CONFIG_HOME/llmtop/settings.toml` (`~/.config/llmtop/settings.toml`) | TUI Options | Theme, graph style, refresh interval and borders. |
| `$XDG_STATE_HOME/llmtop/requests.ndjson` (`~/.local/state/llmtop/requests.ndjson`) | `collect` only | Up to 5,000 newest distinct completion records, not encrypted. |
| `$XDG_STATE_HOME/llmtop/collect.lock` | `collect` only | An advisory lock for one writer per user state directory. The file may remain after exit; the OS releases its lock. |

XDG paths must be absolute; missing, empty or relative values use the listed
fallbacks. New archive files are private to the user (`0600`), and the recorder
atomically replaces a changed archive at most once per second during ordinary
polling. This bounds disk *space*, not total disk writes over time. A clean
shutdown flushes pending metadata. The archive is retained until you delete it;
there's no time-based expiry. Stop the recorder before deleting the archive or
upgrading from older versions with a recorder still running. If a malformed
archive prevents recording, move it aside privately before restarting. Avoid
shared state directories, and treat caller IPs and labels as sensitive data.

`llmtop` opens no listener and has no telemetry. Normal monitoring issues only
metadata GETs. It does not send prompts, intercept inference traffic, manage
models, or restart engine services. The HTTP client uses two-second request
limits when monitoring, bounds Prometheus responses to 8 MiB and JSON to 1 MiB,
and ignores ambient proxy environment variables. Keep metrics and admin APIs on
trusted networks. Authentication during discovery is never attempted.

## Troubleshooting

- **No engines found:** scan reports the hosts and ports it probed. Check the
  engine's metrics/status API locally, try `scan --port PORT`, or point scan at
  the engine directly with `scan --endpoint name=engine:http://host:port` (or
  `LLMTOP_SCAN_ENDPOINTS`). Plain stock Ollama can have `/api/ps` without
  `/metrics`. TLS-only or authenticated discovery may require manual config.
- **Unavailable or HTTP 401/403:** check the base URL, exporter and permissions.
  For oMLX, a server key may be required; an interactive `llmtop scan --write`
  sets it up (see [Guided API-key setup](#guided-api-key-setup-for-keyed-omlx)),
  or use a key file, not URL parameters.
- **Flat/blank graph:** wait for two samples and active traffic. Missing/reset
  counters show `—`; an idle measured zero is not the same as missing data.
- **No request history or app shown:** configure a collector that emits
  completed rows, check model/endpoint binding, use `--once` for collector
  errors, and send an explicit app label. An engine-only scan cannot configure
  history. Use `--history stored` only if you have an archive.
- **npm 404 or scripts disabled:** verify the scoped name or use the GitHub
  tarball/native binary. A native binary bundled into the tarball does not
  depend on the postinstall scan.

## Development and releases

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked
python3 tests/smoke.py target/debug/llmtop
node --test npm/platform.test.js npm/release.test.js npm/release-script.test.js
```

CI checks Linux and macOS, including the minimum Rust version on Linux. See
[the engineering review](docs/engineering-review.md) for what was checked and
remaining limits, and [the release guide](docs/releases.md) for the one-command
`scripts/release.sh` release flow, GitHub assets, first-time npm publication
and token-free CI publishing. Licensed under [MIT](LICENSE).
