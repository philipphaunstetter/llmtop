# llmtop

A btop-style terminal dashboard for local inference engines: **Ollama, vLLM,
SGLang and oMLX**, with or without a gateway. Rust, Ratatui and Crossterm. It
reads only metrics and optional request metadata; it never sends prompts or
restarts services. The dashboard itself persists nothing but cosmetic UI
settings; request metadata is only stored locally when you explicitly run the
`llmtop collect` daemon (see Optional request history).

## Install

```sh
# npm (downloads a prebuilt binary, then scans this device and writes a config)
npm install -g @philipphaunstetter/llmtop

# or build from source (Rust 1.88+), then:
cargo build --release --locked
llmtop scan --write   # one-time device scan; writes the default config
```

## Auto-discovery

`llmtop scan` probes this device (loopback by default) for Ollama, vLLM,
SGLang and oMLX. On Linux it reads the kernel's listening-socket table
(`/proc/net/tcp{,6}`) and probes every port the device actually listens on,
plus the common defaults 11434, 8000, 8001, 8080 and 30000. Engine identity
comes from the response itself — Prometheus metric prefixes for Ollama/vLLM/
SGLang, the admin page for oMLX — never from a guess; engines on custom ports
are found too.

oMLX has no Prometheus endpoint, so its live values (running/queued, memory
occupancy, token rates, means) are polled from the admin API
(`admin/api/activity` and `admin/api/stats`). If your oMLX server enforces
admin auth, supply its API key the usual way: `--api-key-file` (never argv).

```sh
llmtop scan                 # list what is running
llmtop scan --json          # machine-readable
llmtop scan --host 10.0.0.5 # probe another trusted host
llmtop scan --write         # save to $XDG_CONFIG_HOME/llmtop/config.toml
```

The npm installer runs `llmtop scan --write` automatically after installing
(best-effort; it never fails the install). At runtime, if no `--config` or
`--endpoint` is given and no saved config exists, llmtop scans the device and
uses whatever it finds. An existing config is never overwritten without
`--force`.

## Use

```sh
cargo build --release --locked

# Explicit endpoints; no defaults are baked in.
./target/release/llmtop \
  --endpoint local=ollama:http://127.0.0.1:11434 \
  --endpoint vllm=vllm:http://127.0.0.1:8000 \
  --endpoint sglang=sglang:http://127.0.0.1:8001

# Or use a config file (see --init for a commented example).
./target/release/llmtop --config your-config.toml

# Noninteractive two-sample snapshot (works without a TTY).
./target/release/llmtop --config your-config.toml --once
```

Use ↑/↓ (or k/j) to select an endpoint and `q` to quit. Press `m` for the
options menu. Each URL should point to
one engine, not a load-balanced gateway. Use host-local or trusted-network HTTP
endpoints; the tool does not expose a listener. Do not publish `/metrics` to the
Internet.

## Options menu

`m` opens the options menu (like btop's settings); ↑/↓ selects, ←/→ or +/-
changes, `r` toggles rounded corners, `m`/`q`/`Esc` closes.

| Setting | Values | Effect |
| --- | --- | --- |
| Color theme | classic, nord, amber | Borders, charts and highlights |
| Update ms | 250, 500, 1000, 2000 | Engine metrics poll interval |
| Graph symbol | bar, line, dot | Filled bars, dots or a dotted line |
| Rounded corners | true/false | Border style |

Changes apply immediately and are saved to
`$XDG_CONFIG_HOME/llmtop/settings.toml` (fallback `~/.config/llmtop/`). Only
cosmetic preferences are stored — never endpoints, keys or request data.

## What the numbers mean

- **Live engine metrics**: `/metrics` sampled at the configured interval
  (default 500 ms, adjustable in Options); 60 samples
  per graph. Running and queued requests are scheduler gauges. Rates are counter
  differences over measured time; first samples, missing series and observed
  counter resets show as `—`, not as zero. The top line sums fresh, available
  rates across endpoints. Counts in brackets show how many endpoints contributed.
- **Throughput vs. request size**: input and output tok/s are separate. SGLang
  uses scheduler counters when present (input includes cached prefill), falling
  back to its request counters. vLLM uses engine counters. Ollama uses its named
  token counters when available. Batches and metric flushes can make short
  samples spiky. Tokens/request, time-to-first-token (TTFT), and end-to-end
  latency are means of the engine histogram observations, not throughput
  counters divided by completions.
- **Context**: KV % is shared engine cache occupancy; it is not an individual
  request's context. `/v1/models` (or Ollama `/api/ps`) supplies the configured
  window when available.

## Optional request history

Engines expose aggregate counters, not per-request streams, so request history
comes from an explicitly configured collector command. A small background
daemon keeps it live, btop-style:

```sh
llmtop collect
```

The daemon polls every configured collector, deduplicates records and stores
them in `$XDG_STATE_HOME/llmtop/requests.ndjson` (fallback
`~/.local/state/llmtop/`, capped at 5000 records). `llmtop` loads that store
when it starts, so history is available even while the daemon is not running.

In your config:

```toml
[[gateways]]
name = "local-gateway"
engine = "other"
command = "node /path/to/your-read-only-request-collector"
poll_interval_secs = 5
max_rows = 100
```

An example read-only collector for LiteLLM spend logs stored in Postgres ships
in `examples/collectors/litellm-spend-logs.sh`; it needs the container name
through the environment, e.g.
`LITELLM_DB_CONTAINER=my-postgres examples/collectors/litellm-spend-logs.sh`.
It reads metadata only and never selects API keys, prompts or responses.

The collector must emit NDJSON records on stdout, one per completed request:

```json
{"time":"2026-01-01T00:00:00Z", "model":"local-model", "input":100, "output":20, "app":"desktop", "caller":"127.0.0.1"}
```

- `app` is an explicit, self-reported client label (for example a request tag);
  it is never used for access control. A generic library or User-Agent string is
  not an app identity.
- A shared API-key alias does not imply a shared or distinct application.
- The collector receives any API key through the `LLMTOP_API_KEY` environment
  variable (from `--api-key-file`), never through command-line arguments.
- Collector commands are trusted executables you supply; review them before use.

## Tests

```sh
cargo test --locked
```
