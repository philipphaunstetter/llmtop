#!/usr/bin/env python3
"""Bounded archive exercise, using only synthetic rows and temporary files."""
import json
import os
import pathlib
import shlex
import statistics
import subprocess
import sys
import tempfile
import time


def emit(root):
    counter = root / 'counter'
    batch = int(counter.read_text()) if counter.exists() else 0
    counter.write_text(str(batch + 1))
    for i in range(batch * 1000, (batch + 1) * 1000):
        print(json.dumps({'time': f'2026-01-02T03:04:05.{i:09}Z', 'model': 'fixture-model',
                          'app': 'fixture-client', 'input': i, 'output': 128, 'status': 'success',
                          'duration_ms': 1800, 'caller': '127.0.0.1'}))


def benchmark(binary):
    with tempfile.TemporaryDirectory(prefix='llmtop-history-bench-') as name:
        root = pathlib.Path(name)
        env = dict(os.environ, HOME=name, XDG_CONFIG_HOME=name, XDG_STATE_HOME=name)
        config = root / 'bench.toml'
        command = shlex.join([sys.executable, str(pathlib.Path(__file__).resolve()), '--emit', name])
        config.write_text(f'[[gateways]]\nname="benchmark"\nengine="other"\ncommand={json.dumps(command)}\n'
                          'poll_interval_secs=1\nmax_rows=1000\n')
        archive = root / 'llmtop/requests.ndjson'
        start = time.monotonic()
        worker = subprocess.Popen([binary, 'collect', '-c', config], env=env, stderr=subprocess.PIPE, text=True)
        try:
            while time.monotonic() - start < 20 and worker.poll() is None:
                if archive.exists():
                    rows = archive.read_text().splitlines()
                    if len(rows) == 5000 and json.loads(rows[0])['input'] >= 1000:
                        break
                time.sleep(.05)
            else:
                raise RuntimeError('archive did not retain the newest 5000 rows')
            elapsed = time.monotonic() - start
            rss = pathlib.Path(f'/proc/{worker.pid}/status')
            if rss.is_file():
                print(next(line for line in rss.read_text().splitlines() if line.startswith('VmHWM:')))
        finally:
            worker.terminate()
            _, stderr = worker.communicate(timeout=6)
        assert worker.returncode == 0, stderr
        durations = []
        for _ in range(12):
            start = time.monotonic()
            result = subprocess.run([binary, '-c', config, '--history', 'stored', '--once'], env=env,
                                    capture_output=True, check=True, timeout=10)
            assert b'fixture-client' in result.stdout, result.stderr
            durations.append((time.monotonic() - start) * 1000)
        print(f'Archive reached 5000 rows and evicted old rows after {elapsed:.2f} s; file {archive.stat().st_size:,} bytes')
        print(f'Archived --once snapshot (12 runs): median {statistics.median(durations):.1f} ms, max {max(durations):.1f} ms')


if __name__ == '__main__':
    if len(sys.argv) > 2 and sys.argv[1] == '--emit':
        emit(pathlib.Path(sys.argv[2]))
    else:
        benchmark(pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else 'target/release/llmtop').resolve())
