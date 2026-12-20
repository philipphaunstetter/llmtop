# llmtop

A btop-style terminal dashboard for local inference engines: **Ollama, vLLM and
SGLang**, with or without a gateway. Rust, Ratatui and Crossterm. It reads only
metrics and optional request metadata; it never sends prompts, restarts services,
or persists anything.

## Install

```sh
# npm (downloads a prebuilt binary for your platform)
npm install -g llmtop

# or build from source (Rust 1.88+)
cargo build --release --locked
```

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

Use ↑/↓ (or k/j) to select an endpoint and `q` to quit. Each URL should point to
one engine, not a load-balanced gateway. Use host-local or trusted-network HTTP
endpoints; the tool does not expose a listener. Do not publish `/metrics` to the
Internet.

## What the numbers mean

- **Live engine metrics**: `/metrics` sampled about every two seconds; 60 samples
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

## Optional request history (gateway sidecar)

Request history is optional and comes from an explicitly configured collector
command, not from a hard-coded database or container. In your config:

```toml
[[gateways]]
name = "local-gateway"
engine = "other"
command = "node /path/to/your-read-only-request-collector"
poll_interval_secs = 5
max_rows = 100
```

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
