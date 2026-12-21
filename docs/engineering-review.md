# Engineering review — v0.1.8

Scope: the Rust CLI, optional collector and state files, LiteLLM example,
release workflow and npm wrapper. This was a defensive source review with
functional tests and dependency/static checks, not a penetration test. The tests
use synthetic metadata, isolated state directories and loopback fixtures, not
production prompts, traffic, credentials or services.

## Findings and changes

| Area | Finding | Change |
| --- | --- | --- |
| Install and release | The old npm installer could copy a partially downloaded executable and used a predictable temporary path. A long-lived publish token also blocked release automation at 2FA. | Bundle the tested binaries into the tarball; no executable fetch during install. Validate an offline install before creating a release, pin action versions by commit, and use opt-in npm OIDC instead of passing a token to CI. |
| Credentials | A single supplied key could be forwarded to every engine, including automatically discovered URLs. HTTPS was advertised without TLS support. | Scope engine keys to specific endpoints. Keep collector keys separate, never authenticate discovery, reject off-loopback plaintext bearer requests, and use normal TLS verification with no redirects or ambient proxy configuration. |
| Input and commands | Response limits were checked after buffering, and collectors could hang or emit unlimited output. Some remote strings reached generated configs. | Bound HTTP and collector reads as they are consumed. Put collector commands on a deadline, limit pending updates, and cancel child processes on normal shutdown. Use a TOML serializer and atomic no-clobber discovery writes. |
| Data storage | The history file had an unbounded deduplication index in memory, non-private permissions on common setups, and writes could be missed during throttling. Two writers could race. | Keep one bounded, ordered set of 5,000 records, use a per-user writer lock and private atomic replacements, and flush trailing updates. Drop unknown fields/legacy aliases; reload changed archives in the dashboard. |
| Correctness and cost | The dashboard rebuilt the request merge every frame and copied full samples (including model lists) into graphs. oMLX memory appeared as KV, and counter resets could look like measured zero. | Merge on data changes, build just visible table rows, keep compact graph points, and skip unchanged TUI frames between clock updates. Read oMLX's status summary rather than two admin endpoints when supported; show memory separately and use checked counter differences. |

The npm wrapper has no JavaScript dependencies. OSV-Scanner v2.8.0 found no
matching advisories in the final 231-package Rust lockfile at review time. An
intermediate build's timestamp dependency had a maintenance advisory and was
replaced before the final scan. Community Semgrep Rust and JavaScript packs
ran 79 rules over 16 Rust/npm files with no findings. The release files and
scripts also passed `actionlint`, ShellCheck and Node's tests. These are point-in-time
checks, not a guarantee of safety.

## Functional verification

- Locked Rust build, tests, formatting and Clippy; checked the Rust 1.89.0 MSRV.
- Loopback `--once` with all four adapters, scoped bearer credentials, oMLX's
  legacy status route, and stock Ollama model-only behavior.
- JSON discovery and config round-trip/no-clobber. Tested graph pixels with
  Ratatui's in-memory backend; a separate 120×40 pseudo-terminal smoke test
  verified live graphs, Options navigation, preference saving and clean exit.
- Live collector → private archive → later snapshot with the live command
  disabled. Tested metadata normalization, chronological eviction beyond 5,000
  records, lock contention, archive replacement/reload and collector timeouts.
- Ran the example collector against an isolated PostgreSQL 16 fixture with
  synthetic spend records. Verified an explicit app label, caller IP and null
  handling without reading a production database.

## Performance exercise

```sh
cargo build --release --locked
python3 tests/bench_history.py target/release/llmtop
```

On one Linux arm64 machine, a release build recorded 1,000 synthetic unique
completions per second. It reached the 5,000-row cap and evicted older rows in
5.55 s. The resulting archive was 985,000 bytes; the recorder's peak RSS was
about 7.7 MiB. Twelve archive-only `--once` runs took a median of 12.7 ms and a
maximum of 15.8 ms. This measures a local metadata workload, not engine
throughput, large installations, or a long-running soak test.

## Remaining limits

- Collector commands execute as your user, not in a sandbox. Only load configs
  you trust. State is private to the account but unencrypted, not a compliance
  audit log, and can contain client names and IP addresses.
- Exact metadata duplicates collapse. Polling can miss rows that leave the
  source's return window; unrelated endpoints with matching model IDs require
  separate bindings or separate state directories.
- Archive size and memory are bounded; replacing a changed snapshot still
  rewrites the file. On a write-sensitive or busy deployment, prefer a longer
  collector interval or read an existing metadata source without recording.
- Physical-device testing of oMLX and real exported Ollama metrics was not
  available in this review. Their HTTP behavior was checked with fixtures.
  Cross-platform release and offline npm installation checks run in CI.
EOF