#!/usr/bin/env python3
"""Functional CLI checks: isolated XDG paths, local fixtures and no live engines."""
import codecs
import contextlib
import errno
import faulthandler
import fcntl
import http.server
import json
import os
import pathlib
import pty
import select
import shlex
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
import unittest

BINARY = pathlib.Path(sys.argv.pop(1) if len(sys.argv) > 1 else 'target/debug/llmtop').resolve()
KEY = 'local-test-credential'

# Stream progress even when piped (CI captures stdout/stderr): unittest dots
# carry no newline and stdout is block-buffered by default, so a single
# blocked read would otherwise silence the whole suite.
sys.stdout.reconfigure(line_buffering=True)
sys.stderr.reconfigure(line_buffering=True)

# Per-suite watchdog: a healthy suite finishes in seconds (the longest
# single-test deadline is 60s). If anything ever blocks past 300s, dump every
# Python stack and exit so CI gets a diagnosable traceback instead of a
# silent 2h hang. Cancelled at the end of __main__ after unittest runs.
faulthandler.dump_traceback_later(300, exit=True)


def _pty_write(master, data, timeout=2.0):
    """Write to a pty master without ever blocking: on a full buffer wait for
    writability up to `timeout` seconds, then fail the test with a clear
    message. Handles partial writes."""
    deadline = time.monotonic() + timeout
    while data:
        try:
            written = os.write(master, data)
        except BlockingIOError:
            written = 0
        except OSError as exc:
            raise AssertionError(
                f'pty write failed: errno {exc.errno} ({exc.strerror})') from exc
        if written:
            data = data[written:]
            continue
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise AssertionError('pty write blocked: master stayed unwritable for 2s')
        select.select([], [master], [], min(remaining, .2))


def _drain_pty(master, deadline):
    """Read and discard master output until the pty closes (child gone) or
    the deadline passes; returns True when the pty closed. Draining keeps
    the app's writes flowing so it can process queued input and exit: an
    undrained pty buffer wedges a redraw-happy app inside write() and it
    never reads the quit key. Same errno handling as run_pty."""
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False
        ready, _, _ = select.select([master], [], [], min(remaining, .2))
        if not ready:
            continue
        try:
            chunk = os.read(master, 65536)
        except BlockingIOError:
            continue  # readable-with-no-data (macOS); deadline still applies
        except OSError as exc:
            if exc.errno in (errno.EIO, errno.EBADF):
                return True  # pty closed: the child exited (macOS raises EIO)
            raise AssertionError(
                f'pty read failed: errno {exc.errno} ({exc.strerror})') from exc
        if not chunk:
            return True  # EOF


def _reap(proc, budget=5.0):
    """Reap `proc` with a bounded poll+sleep loop and return its exit code,
    or None if it is still alive after `budget` seconds. Never calls
    proc.wait(timeout=...): CPython 3.15's kqueue wait path raises
    TimeoutExpired straight out of the loop and never reaches the
    waitpid(WNOHANG) reaping fallback on macOS, so a wedged or dead child
    would produce a confusing TimeoutExpired instead of being reaped."""
    deadline = time.monotonic() + budget
    while proc.poll() is None:
        if time.monotonic() >= deadline:
            return None
        time.sleep(.05)
    return proc.returncode


class _Screen:
    """Minimal reconstruction of what a pty shows.

    Ratatui paints cells with absolute cursor moves (CSI H) and diffs
    frames, so words can be split across writes with escapes in between;
    substring searches on the raw byte stream are unreliable. This parser
    keeps a character grid: it honours cursor positioning (CSI H/f), cursor
    movement (CSI A-D), erase (CSI J/K), raw text, CR/LF/BS/TAB, and
    ignores everything else (SGR colors, alternate screen, cursor
    visibility, mouse modes). Enough to answer "is this text on screen".
    A pty read can split an escape sequence anywhere; the incomplete tail
    is carried in _pending and prepended to the next feed() so the
    sequence completes instead of being dropped.
    """

    def __init__(self, cols, rows):
        self.cols = max(cols, 1)
        self.rows = max(rows, 1)
        self.grid = [[' '] * self.cols for _ in range(self.rows)]
        self.row = self.col = 0
        self._pending = ''

    def feed(self, text):
        # Prepend the carried tail of the previous chunk so a sequence
        # split across pty reads completes here.
        text = self._pending + text
        self._pending = ''
        i, n = 0, len(text)
        while i < n:
            ch = text[i]
            if ch == '\x1b':
                if i + 1 < n and text[i + 1] == '[':
                    j = i + 2
                    while j < n and not (0x40 <= ord(text[j]) <= 0x7E):
                        j += 1
                    if j >= n:
                        self._carry(text[i:])
                        break  # incomplete CSI: the final byte is in a later chunk
                    self._csi(text[i + 2:j], text[j])
                    i = j + 1
                elif i + 1 < n:
                    i += 2  # two-byte escape (e.g. ESC ( B): skip the charset byte)
                else:
                    self._carry(text[i:])
                    break  # trailing ESC: its next byte is in a later chunk
                continue
            if ch == '\r':
                self.col = 0
            elif ch == '\n':
                self.row = min(self.row + 1, self.rows - 1)
                self.col = 0
            elif ch == '\b':
                self.col = max(self.col - 1, 0)
            elif ch == '\t':
                self.col = min((self.col // 8 + 1) * 8, self.cols - 1)
            else:
                if 0 <= self.row < self.rows and 0 <= self.col < self.cols:
                    self.grid[self.row][self.col] = ch
                self.col = min(self.col + 1, self.cols - 1)
            i += 1

    # Real escape sequences are far smaller than this; a pending tail that
    # grows past it is garbage, so drop it instead of buffering forever.
    _MAX_PENDING = 4096

    def _carry(self, tail):
        self._pending = tail if len(tail) <= self._MAX_PENDING else ''

    def _csi(self, params, final):
        if params.startswith('?') or final not in 'HfABCDJK':
            return  # private modes, SGR and anything else: ignored
        nums = [int(p) for p in params.split(';') if p.isdigit()] or [1]
        if final in 'Hf':
            self.row = max(0, min((nums[0] if nums else 1) - 1, self.rows - 1))
            self.col = max(0, min((nums[1] if len(nums) > 1 else 1) - 1, self.cols - 1))
        elif final == 'A':
            self.row = max(self.row - nums[0], 0)
        elif final == 'B':
            self.row = min(self.row + nums[0], self.rows - 1)
        elif final == 'C':
            self.col = min(self.col + nums[0], self.cols - 1)
        elif final == 'D':
            self.col = max(self.col - nums[0], 0)
        elif final == 'J':
            mode = nums[0]
            if mode in (2, 3):
                self.grid = [[' '] * self.cols for _ in range(self.rows)]
            elif mode == 0:
                for x in range(self.col, self.cols):
                    self.grid[self.row][x] = ' '
                for y in range(self.row + 1, self.rows):
                    self.grid[y] = [' '] * self.cols
        elif final == 'K':
            mode = nums[0]
            if mode == 0:
                for x in range(self.col, self.cols):
                    self.grid[self.row][x] = ' '
            elif mode == 1:
                for x in range(0, self.col + 1):
                    self.grid[self.row][x] = ' '
            else:
                self.grid[self.row] = [' '] * self.cols

    def text(self):
        return '\n'.join(''.join(row) for row in self.grid)


@contextlib.contextmanager
def server(engine, *, old_omlx=False, no_admin=False, bind='127.0.0.1', locked=False, mixed_auth=False,
           keyed=False, keyed_ok=False, keyed_admin_auth=False, activity=None):
    seen = []
    counter = 0

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            nonlocal counter
            auth = self.headers.get('Authorization')
            seen.append((self.path, auth))
            counter += 1
            if locked:
                self.send_response(401)
                self.send_header('Content-Length', '0')
                self.end_headers()
                return
            prompt, completion = counter * 10, counter * 5
            path = self.path
            status = 200
            body = None
            text = 'application/json'
            if path == '/admin/api/activity':
                # Live-activity source for oMLX token rates: 'live' serves
                # one generating row at 42.5 tok/s, 'idle' serves no active
                # rows, 'deny' simulates a sub-key rejection (401), and any
                # other value — including the default — answers 404 like an
                # older build without the endpoint.
                if activity == 'live':
                    body = {'active_models': {
                        'models': [{'id': 'omlx-model', 'active_requests': 1,
                                    'generating': [{'request_id': 'r1', 'generated_tokens': 90,
                                                    'elapsed_seconds': 2.0, 'tokens_per_second': 42.5}],
                                    'prefilling': []}],
                        'total_active_requests': 1, 'total_waiting_requests': 0}}
                elif activity == 'idle':
                    body = {'active_models': {'models': [],
                                              'total_active_requests': 0, 'total_waiting_requests': 0}}
                elif activity == 'deny':
                    status = 401
                else:
                    status = 404
            elif engine == 'omlx' and keyed:
                # Keyed oMLX 0.8.5: status APIs demand auth, /metrics 404s, and
                # the admin paths serve the branded login page. With keyed_ok the
                # correct Bearer key unlocks status and models — the guided-setup
                # verification path. With keyed_admin_auth the admin pages also
                # demand auth, so every identifying path is 401 anonymously.
                if path in ('/admin', '/admin/', '/admin/login'):
                    if keyed_admin_auth:
                        status = 401
                    else:
                        text, body = 'text/html', '<html><title>Login - oMLX Admin</title></html>'
                elif path in ('/api/status', '/admin/api/stats?scope=session', '/v1/models'):
                    if keyed_ok and auth == f'Bearer {KEY}':
                        if path == '/v1/models':
                            body = {'data': [{'id': 'omlx-model', 'max_model_len': 8192}]}
                        else:
                            body = {'total_requests': counter, 'total_prompt_tokens': prompt,
                                    'total_completion_tokens': completion}
                    else:
                        status = 401
                else:
                    status = 404
            elif engine == 'omlx' and mixed_auth:
                # Half the identifying paths demand auth, the rest 404: no success.
                status = 401 if path in ('/api/status', '/admin/api/stats?scope=session') else 404
            elif engine == 'omlx' and not no_admin and path in ('/admin', '/admin/', '/admin/login'):
                text, body = 'text/html', '<html><title>oMLX - Dashboard</title></html>'
            elif engine == 'omlx' and not no_admin and auth != f'Bearer {KEY}':
                status = 401
            elif path == '/v1/models':
                body = {'data': [{'id': f'{engine}-model', 'max_model_len': 8192}]}
            elif path == '/api/ps' and engine in ('ollama', 'ollama-stock'):
                body = {'models': [{'name': f'{engine}-model'}]}
            elif engine == 'omlx' and path == ('/admin/api/stats?scope=session' if old_omlx else '/api/status'):
                body = {'total_requests': counter, 'total_prompt_tokens': prompt, 'total_completion_tokens': completion}
                if old_omlx:
                    body['active_models'] = {'total_active_requests': 3, 'total_waiting_requests': 1,
                                             'model_memory_used': 2**30, 'model_memory_max': 2**31}
                else:
                    body.update(active_requests=3, waiting_requests=1, model_memory_used=2**30, model_memory_max=2**31)
            elif path == '/metrics' and engine in ('sglang', 'vllm', 'ollama'):
                text = 'text/plain'
                body = {
                    'vllm': f'vllm:num_requests_running 1\nvllm:prompt_tokens_total {prompt}\nvllm:generation_tokens_total {completion}\n',
                    'sglang': f'sglang:num_running_reqs 2\nsglang:prompt_tokens_total {prompt}\nsglang:generation_tokens_total {completion}\n',
                    'ollama': f'ollama_requests_running_total 1\nollama_prompt_tokens_total {prompt}\nollama_prediction_tokens_total {completion}\n',
                }[engine]
            else:
                status = 404
            payload = (body if isinstance(body, str) else json.dumps(body)).encode()
            self.send_response(status)
            self.send_header('Content-Type', text)
            self.send_header('Content-Length', str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    with http.server.ThreadingHTTPServer((bind, 0), Handler) as httpd:
        thread = threading.Thread(target=httpd.serve_forever, kwargs={'poll_interval': .05}, daemon=True)
        thread.start()
        try:
            yield httpd.server_port, seen
        finally:
            httpd.shutdown()
            thread.join()


class CliTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='llmtop-smoke-')
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.env = dict(os.environ, HOME=tmp.name, XDG_CONFIG_HOME=f'{tmp.name}/config',
                        XDG_STATE_HOME=f'{tmp.name}/state')
        self.env.pop('LLMTOP_API_KEY', None)
        self.env.pop('LLMTOP_SCAN_ENDPOINTS', None)

    def run_cli(self, *args, check=True):
        return subprocess.run([BINARY, *args], env=self.env, cwd=self.root, text=True,
                              capture_output=True, timeout=12, check=check)

    def run_pty(self, args, steps=(), timeout=30):
        """Run the binary with stdin/stdout/stderr on one pty. `steps` is a
        list of (marker, bytes): wait until the marker appears in the output
        not yet consumed, then write the bytes (None only drains). A short
        pause lets the program's raw-mode switch settle so nothing typed is
        echoed by the line discipline. Returns (output, exit_code); a timeout
        or an early close fails the test — a prompt that never comes, or a
        hang, can never pass silently."""
        master, slave = pty.openpty()
        # Non-blocking master: on macOS a pty can report readable with no data
        # available, and a blocking read there hangs forever (Linux delivers
        # EOF/EIO in these states). Every read below handles BlockingIOError.
        os.set_blocking(master, False)
        proc = subprocess.Popen([str(BINARY), *args], env=self.env, cwd=self.root,
                                stdin=slave, stdout=slave, stderr=slave, close_fds=True)
        os.close(slave)
        out = b''
        searched = 0
        deadline = time.monotonic() + timeout
        try:
            for marker, data in steps:
                out, searched = self._pty_read_until(master, out, searched, marker, deadline)
                if data is not None:
                    time.sleep(.15)
                    _pty_write(master, data)
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise AssertionError(f'pty run timed out; output so far: {out!r}')
                ready, _, _ = select.select([master], [], [], min(remaining, .2))
                if not ready:
                    continue
                try:
                    chunk = os.read(master, 65536)
                except BlockingIOError:
                    continue  # readable-with-no-data (macOS); deadline still applies
                except OSError as exc:
                    if exc.errno in (errno.EIO, errno.EBADF):
                        break  # the child exited and the pty closed (macOS raises EIO)
                    raise AssertionError(
                        f'pty read failed: errno {exc.errno} ({exc.strerror})') from exc
                if not chunk:
                    break
                out += chunk
            code = proc.wait(timeout=max(1, deadline - time.monotonic()))
        finally:
            if proc.poll() is None:
                proc.kill()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.kill(proc.pid, signal.SIGKILL)
                    proc.wait(timeout=5)
            os.close(master)
        return out.decode('utf-8', 'replace'), code

    @staticmethod
    def _pty_read_until(master, out, searched, marker, deadline):
        needle = marker.encode() if isinstance(marker, str) else marker
        while True:
            hit = out.find(needle, searched)
            if hit >= 0:
                return out, hit + len(needle)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise AssertionError(f'output never contained {marker!r}: {out!r}')
            ready, _, _ = select.select([master], [], [], min(remaining, .2))
            if not ready:
                continue
            try:
                chunk = os.read(master, 65536)
            except BlockingIOError:
                continue  # no data this tick; the deadline still applies
            except OSError as exc:
                if exc.errno in (errno.EIO, errno.EBADF):
                    raise AssertionError(f'pty closed before {marker!r}: {out!r}') from exc
                raise AssertionError(
                    f'pty read failed: errno {exc.errno} ({exc.strerror})') from exc
            if not chunk:
                raise AssertionError(f'pty closed before {marker!r}: {out!r}')
            out += chunk

    def test_explicit_engines_and_per_endpoint_credentials(self):
        with contextlib.ExitStack() as stack:
            engines = {e: stack.enter_context(server(e)) for e in ('vllm', 'sglang', 'ollama', 'omlx')}
            (self.root / 'key.txt').write_text(KEY + '\n')
            conf = self.root / 'test.toml'
            conf.write_text(''.join(f'[[endpoints]]\nname="{e}"\nengine="{e}"\nurl="http://127.0.0.1:{port}"\n'
                                    + ('api_key_file="key.txt"\n' if e == 'omlx' else '')
                                    for e, (port, _) in engines.items()))
            result = self.run_cli('--config', conf, '--history', 'off', '--once')
            self.assertIn('4 / 4 endpoints reporting output', result.stdout)
            self.assertIn('model memory 1.0 GiB / 2.0 GiB', result.stdout)
            self.assertIn('running 3 | queued 1', result.stdout)
            self.assertIn('request token counters', result.stdout)
            for e in engines:
                self.assertIn(f'{e}-model', result.stdout)
                credentials = [auth for _, auth in engines[e][1]]
                self.assertTrue(credentials)
                self.assertTrue(all(auth == (f'Bearer {KEY}' if e == 'omlx' else None) for auth in credentials))
            self.assertNotIn(KEY, result.stdout + result.stderr)
            self.assertFalse((self.root / 'state').exists())

    def test_scan_json_safe_config_write_and_engine_selection(self):
        with contextlib.ExitStack() as stack:
            engines = {e: stack.enter_context(server(e)) for e in ('vllm', 'sglang', 'ollama', 'omlx')}
            scan = ['scan', '--json', '--write']
            for port, _ in engines.values():
                scan.extend(['--port', str(port)])
            result = self.run_cli(*scan)
            self.assertEqual({e['engine'] for e in json.loads(result.stdout)}, set(engines))
            path = self.root / 'config/llmtop/config.toml'
            saved = path.read_text()
            self.assertNotIn('api_key_file', saved)
            self.assertNotEqual(self.run_cli(*scan, check=False).returncode, 0)
            self.assertEqual(path.read_text(), saved)
            self.assertTrue(all(auth is None for _, seen in engines.values() for _, auth in seen))

    def test_older_omlx_and_model_only_ollama(self):
        key_file = self.root / 'key.txt'
        key_file.write_text(KEY)
        with server('omlx', old_omlx=True) as (port, seen):
            result = self.run_cli('--endpoint', f'mac=omlx:http://127.0.0.1:{port}',
                                  '--api-key-file', key_file, '--history', 'off', '--once')
            self.assertIn('running 3 | queued 1', result.stdout)
            self.assertEqual(sum(p == '/api/status' for p, _ in seen), 1)
        with server('ollama-stock') as (port, _):
            result = self.run_cli('--endpoint', f'local=ollama:http://127.0.0.1:{port}', '--history', 'off', '--once')
            self.assertIn('ollama-stock-model', result.stdout)
            self.assertIn('models only', result.stdout)
            self.assertIn('output — tok/s', result.stdout)

    def test_omlx_live_activity_shows_live_rates(self):
        # Live rows drive tok/s on the live source while gauges and models
        # still come from /api/status and /v1/models; every poll used the
        # live source, so consecutive samples never fall back to counters.
        key_file = self.root / 'key.txt'
        key_file.write_text(KEY)
        with server('omlx', activity='live') as (port, seen):
            result = self.run_cli('--endpoint', f'mac=omlx:http://127.0.0.1:{port}',
                                  '--api-key-file', key_file, '--history', 'off', '--once')
            self.assertIn('omlx-model', result.stdout)
            self.assertIn('running 3 | queued 1', result.stdout)
            self.assertIn('input 0.0 tok/s | output 42.5 tok/s (oMLX live activity)', result.stdout)
            self.assertEqual(result.stderr, '')
            self.assertGreaterEqual(sum(p == '/admin/api/activity' for p, _ in seen), 2)

    def test_omlx_live_activity_idle_shows_measured_zero(self):
        # A successful activity response with no active rows is a measured
        # 0.0/0.0 on the live source — not a dash and not a stale counter
        # value (the mock's counters would burst well above zero here).
        key_file = self.root / 'key.txt'
        key_file.write_text(KEY)
        with server('omlx', activity='idle') as (port, seen):
            result = self.run_cli('--endpoint', f'mac=omlx:http://127.0.0.1:{port}',
                                  '--api-key-file', key_file, '--history', 'off', '--once')
            self.assertIn('input 0.0 tok/s | output 0.0 tok/s (oMLX live activity)', result.stdout)
            self.assertEqual(result.stderr, '')
            self.assertGreaterEqual(sum(p == '/admin/api/activity' for p, _ in seen), 1)

    def test_omlx_activity_sub_key_denial_falls_back_silently(self):
        # /api/status accepts the key but the activity endpoint denies it
        # (sub key): gauges stay, rates fall back to completion counters,
        # no error text, and the denial is remembered so the activity
        # endpoint is requested exactly once across all polls.
        key_file = self.root / 'key.txt'
        key_file.write_text(KEY)
        with server('omlx', activity='deny') as (port, seen):
            result = self.run_cli('--endpoint', f'mac=omlx:http://127.0.0.1:{port}',
                                  '--api-key-file', key_file, '--history', 'off', '--once')
            self.assertIn('running 3 | queued 1', result.stdout)
            self.assertIn('oMLX completed-request counters', result.stdout)
            self.assertNotIn('unavailable', result.stdout)
            self.assertNotIn('requires API key', result.stdout + result.stderr)
            self.assertEqual(result.stderr, '')
            self.assertEqual(sum(p == '/admin/api/activity' for p, _ in seen), 1)
            self.assertGreaterEqual(sum(p == '/api/status' for p, _ in seen), 2)

    def test_omlx_old_build_without_activity_endpoint_falls_back_once(self):
        # An older build 404s the activity path; the sample still succeeds
        # on the legacy stats source and the 404 is remembered.
        key_file = self.root / 'key.txt'
        key_file.write_text(KEY)
        with server('omlx', old_omlx=True) as (port, seen):
            result = self.run_cli('--endpoint', f'mac=omlx:http://127.0.0.1:{port}',
                                  '--api-key-file', key_file, '--history', 'off', '--once')
            self.assertIn('running 3 | queued 1', result.stdout)
            self.assertIn('oMLX completed-request counters', result.stdout)
            self.assertNotIn('unavailable', result.stdout)
            self.assertEqual(result.stderr, '')
            self.assertEqual(sum(p == '/admin/api/activity' for p, _ in seen), 1)

    def test_scan_omlx_without_admin_page_uses_status_api(self):
        with server('omlx', no_admin=True) as (port, _):
            result = self.run_cli('scan', '--port', str(port), '--json')
            items = json.loads(result.stdout)
            self.assertEqual([i['engine'] for i in items], ['omlx'])
            self.assertEqual(items[0]['name'], f'omlx-{port}')
            self.assertEqual(items[0]['url'], f'http://127.0.0.1:{port}')
            self.assertEqual(items[0]['model'], 'omlx-model')

    def test_scan_detects_keyed_omlx_via_login_page_without_credentials(self):
        # Keyed oMLX: every status path answers 401 and /metrics 404s, so the
        # only identifying signal is the branded login-page title. Discovery
        # must find it without sending credentials, and the written config must
        # carry no api_key_file (monitoring a keyed engine needs one, added
        # manually).
        with server('omlx', keyed=True) as (port, seen):
            result = self.run_cli('scan', '--port', str(port), '--json')
            items = json.loads(result.stdout)
            self.assertEqual(len(items), 1)
            self.assertEqual(items[0]['engine'], 'omlx')
            self.assertEqual(items[0]['name'], f'omlx-{port}')
            self.assertEqual(items[0]['url'], f'http://127.0.0.1:{port}')
            self.assertIsNone(items[0]['model'])
            self.assertTrue(all(auth is None for _, auth in seen))
            result = self.run_cli('scan', '--port', str(port), '--write')
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertIn(f'name = "omlx-{port}"', saved)
            self.assertIn(f'url = "http://127.0.0.1:{port}"', saved)
            self.assertNotIn('api_key_file', saved)
            self.assertTrue(all(auth is None for _, auth in seen))

    def test_scan_guided_key_setup_stores_a_private_key_under_pty(self):
        # Interactive scan --write on a keyed oMLX: the auth test fires, the
        # hidden entry verifies the key, and the config references a 0600 key
        # file next to config.toml. The key never appears in the output.
        with server('omlx', keyed=True, keyed_ok=True) as (port, seen):
            output, code = self.run_pty(
                ['scan', '--port', str(port), '--write'],
                [('API key:', KEY.encode() + b'\r')])
            self.assertEqual(code, 0)
            self.assertIn('model: omlx-model', output)
            key_file = self.root / 'config/llmtop' / f'omlx-{port}.key'
            self.assertEqual(key_file.read_text(), KEY)
            self.assertEqual(stat.S_IMODE(key_file.stat().st_mode), 0o600)
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertIn(f'api_key_file = "./omlx-{port}.key"', saved)
            self.assertNotIn(KEY, output)
            # The key travelled as Bearer authorization, only to verify.
            self.assertTrue(any(auth == f'Bearer {KEY}' for _, auth in seen))

    def test_scan_guided_key_setup_reprompts_on_a_wrong_key(self):
        with server('omlx', keyed=True, keyed_ok=True) as (port, seen):
            output, code = self.run_pty(
                ['scan', '--port', str(port), '--write'],
                [('API key:', b'wrong-key-1\r'),
                 ('attempt(s) left', b'wrong-key-2\r'),
                 ('API key:', KEY.encode() + b'\r')])
            self.assertEqual(code, 0)
            self.assertIn('not accepted', output)
            key_file = self.root / 'config/llmtop' / f'omlx-{port}.key'
            self.assertEqual(key_file.read_text(), KEY)
            self.assertEqual(stat.S_IMODE(key_file.stat().st_mode), 0o600)
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertIn(f'api_key_file = "./omlx-{port}.key"', saved)
            self.assertNotIn(KEY, output)

    def test_scan_guided_key_setup_decline_falls_back_safely(self):
        # Empty Enter and Ctrl-C both decline: the endpoint is written without
        # a key, no key file exists, a warning explains the manual route, and
        # the exit status is unchanged. No credential request was made.
        for decline in (b'\r', b'\x03'):
            with self.subTest(decline=decline):
                with server('omlx', keyed=True, keyed_ok=True) as (port, seen):
                    output, code = self.run_pty(
                        ['scan', '--port', str(port), '--write'],
                        [('API key:', decline)])
                    self.assertEqual(code, 0)
                    saved = (self.root / 'config/llmtop/config.toml').read_text()
                    self.assertIn(f'name = "omlx-{port}"', saved)
                    self.assertNotIn('api_key_file', saved)
                    self.assertFalse((self.root / 'config/llmtop' / f'omlx-{port}.key').exists())
                    self.assertIn('API key not stored', output)
                    self.assertIn('set api_key_file manually', output)
                    self.assertTrue(all(auth is None for _, auth in seen))
                    (self.root / 'config/llmtop/config.toml').unlink()

    def test_scan_guided_key_setup_overwrite_confirmation(self):
        with server('omlx', keyed=True, keyed_ok=True) as (port, seen):
            key_dir = self.root / 'config' / 'llmtop'
            key_dir.mkdir(parents=True)
            key_file = key_dir / f'omlx-{port}.key'
            key_file.write_text('old-key-material')
            key_file.chmod(0o644)
            # 'n' keeps the original file and falls back to today's write.
            output, code = self.run_pty(
                ['scan', '--port', str(port), '--write'],
                [('API key:', KEY.encode() + b'\r'),
                 ('overwrite it?', b'n\r')])
            self.assertEqual(code, 0)
            self.assertEqual(key_file.read_text(), 'old-key-material')
            self.assertEqual(stat.S_IMODE(key_file.stat().st_mode), 0o644)
            self.assertIn('API key not stored', output)
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertNotIn('api_key_file', saved)
            self.assertNotIn(KEY, output)
            # 'y' replaces it with a 0600 file and references it.
            (self.root / 'config/llmtop/config.toml').unlink()
            output, code = self.run_pty(
                ['scan', '--port', str(port), '--write'],
                [('API key:', KEY.encode() + b'\r'),
                 ('overwrite it?', b'y\r')])
            self.assertEqual(code, 0)
            self.assertEqual(key_file.read_text(), KEY)
            self.assertEqual(stat.S_IMODE(key_file.stat().st_mode), 0o600)
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertIn(f'api_key_file = "./omlx-{port}.key"', saved)
            self.assertNotIn(KEY, output)

    def test_scan_guided_key_setup_refuses_symlinks(self):
        with server('omlx', keyed=True, keyed_ok=True) as (port, seen):
            key_dir = self.root / 'config' / 'llmtop'
            key_dir.mkdir(parents=True)
            target = self.root / 'outside.key'
            target.write_text('do-not-touch')
            link = key_dir / f'omlx-{port}.key'
            link.symlink_to(target)
            output, code = self.run_pty(
                ['scan', '--port', str(port), '--write'],
                [('API key:', KEY.encode() + b'\r')])
            self.assertEqual(code, 0)
            self.assertEqual(target.read_text(), 'do-not-touch')
            self.assertTrue(link.is_symlink())
            self.assertIn('symlink', output)
            self.assertIn('API key not stored', output)
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertNotIn('api_key_file', saved)
            self.assertNotIn(KEY, output)

    def test_scan_guided_key_setup_explicit_endpoint(self):
        # Explicit --endpoint with every identifying path answering 401
        # anonymously: verify() reports auth-required and the guided setup
        # takes over; the stored key file is named after the endpoint.
        with server('omlx', keyed=True, keyed_ok=True, keyed_admin_auth=True) as (port, seen):
            output, code = self.run_pty(
                ['scan', '--endpoint', f'mac=omlx:http://127.0.0.1:{port}', '--write'],
                [('API key:', KEY.encode() + b'\r')])
            self.assertEqual(code, 0)
            self.assertIn('model: omlx-model', output)
            key_file = self.root / 'config/llmtop/mac.key'
            self.assertEqual(key_file.read_text(), KEY)
            self.assertEqual(stat.S_IMODE(key_file.stat().st_mode), 0o600)
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertIn('name = "mac"', saved)
            self.assertIn('api_key_file = "./mac.key"', saved)
            self.assertNotIn(KEY, output)

    def test_scan_guided_key_setup_three_wrong_keys_fall_back(self):
        # A locked endpoint verifies no key: three attempts, then today's
        # failure report plus the warning, with the exit status unchanged.
        with server('omlx', locked=True) as (port, seen):
            output, code = self.run_pty(
                ['scan', '--endpoint', f'x=omlx:http://127.0.0.1:{port}', '--write'],
                [('API key:', b'wrong-1\r'),
                 ('attempt(s) left', b'wrong-2\r'),
                 ('attempt(s) left', b'wrong-3\r')])
            self.assertNotEqual(code, 0)
            self.assertIn('requires authentication', output)
            self.assertIn('3 attempts', output)
            self.assertIn('API key not stored', output)
            self.assertFalse((self.root / 'config/llmtop/config.toml').exists())
            self.assertFalse((self.root / 'config/llmtop/x.key').exists())
            # Only the three wrong keys were sent; the real key never is.
            self.assertFalse(any(auth == f'Bearer {KEY}' for _, auth in seen))

    def test_scan_json_under_pty_never_prompts(self):
        # --json closes the gate even on a terminal: no prompt, no hang, the
        # JSON shape is unchanged, and no credential request is made.
        with server('omlx', keyed=True, keyed_ok=True) as (port, seen):
            output, code = self.run_pty(['scan', '--port', str(port), '--json', '--write'])
            self.assertEqual(code, 0)
            items, _ = json.JSONDecoder().raw_decode(output)
            self.assertEqual([i['engine'] for i in items], ['omlx'])
            self.assertEqual(items[0]['name'], f'omlx-{port}')
            self.assertIsNone(items[0]['model'])
            self.assertNotIn('API key', output)
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertNotIn('api_key_file', saved)
            self.assertFalse((self.root / 'config/llmtop' / f'omlx-{port}.key').exists())
            self.assertTrue(all(auth is None for _, auth in seen))

    def test_scan_explicit_endpoints_write_given_names_and_urls(self):
        with contextlib.ExitStack() as stack:
            vllm = stack.enter_context(server('vllm'))
            omlx = stack.enter_context(server('omlx', no_admin=True))
            result = self.run_cli('scan', '--json', '--write',
                                  '--endpoint', f'my-vllm=vllm:http://127.0.0.1:{vllm[0]}',
                                  '--endpoint', f'mac=omlx:http://127.0.0.1:{omlx[0]}')
            items = json.loads(result.stdout)
            self.assertEqual([(i['name'], i['engine'], i['url'], i['model']) for i in items],
                             [('my-vllm', 'vllm', f'http://127.0.0.1:{vllm[0]}', 'vllm-model'),
                              ('mac', 'omlx', f'http://127.0.0.1:{omlx[0]}', 'omlx-model')])
            saved = (self.root / 'config/llmtop/config.toml').read_text()
            self.assertIn('name = "my-vllm"', saved)
            self.assertIn(f'url = "http://127.0.0.1:{omlx[0]}"', saved)
            self.assertNotIn('api_key_file', saved)
            self.assertTrue(all(auth is None for _, seen in (vllm, omlx) for _, auth in seen))

    def test_scan_detects_engine_on_non_loopback_bind_address(self):
        # macOS refuses to bind any loopback address except 127.0.0.1 (Errno 49,
        # EADDRNOTAVAIL), while Linux accepts the whole 127.0.0.0/8. Try the
        # stronger 127.0.0.2 bind first, then fall back to 127.0.0.1 bound with a
        # non-default host so the --host path stays covered on every platform.
        for bind, host in (('127.0.0.2', '127.0.0.2'), ('127.0.0.1', 'localhost')):
            stack = contextlib.ExitStack()
            try:
                port, _ = stack.enter_context(server('ollama', bind=bind))
            except OSError:
                stack.close()
                continue
            with stack:
                result = self.run_cli('scan', '--host', host, '--port', str(port), '--json')
                items = json.loads(result.stdout)
                self.assertEqual([i['engine'] for i in items], ['ollama'])
                self.assertEqual(items[0]['url'], f'http://{host}:{port}')
                return
        self.fail('no loopback bind candidate could be bound')

    def test_scan_diagnostics_when_nothing_responds(self):
        with socket.socket() as s:
            s.bind(('127.0.0.1', 0))
            dead = s.getsockname()[1]
        result = self.run_cli('scan', '--endpoint', f'x=ollama:http://127.0.0.1:{dead}',
                              '--json', check=False)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(json.loads(result.stdout), [])
        self.assertIn('x (ollama)', result.stderr)
        self.assertIn('connection failed', result.stderr)
        self.assertIn('--endpoint', result.stderr)
        self.assertIn('https', result.stderr)
        result = self.run_cli('scan', '--endpoint', f'x=ollama:http://127.0.0.1:{dead}',
                              '--write', check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / 'config/llmtop/config.toml').exists())
        result = self.run_cli('scan', '--host', '127.0.0.2', '--port', str(dead), '--json')
        self.assertEqual(json.loads(result.stdout), [])
        self.assertIn(f'Probed 127.0.0.2: {dead}', result.stderr)
        self.assertIn('--endpoint', result.stderr)

    def test_scan_endpoint_mismatch_names_both_engines(self):
        with server('ollama') as (port, _):
            result = self.run_cli('scan', '--endpoint', f'x=vllm:http://127.0.0.1:{port}',
                                  '--json', '--write', check=False)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(json.loads(result.stdout), [])
            self.assertIn('declared vllm but the endpoint identified as ollama', result.stderr)
            self.assertFalse((self.root / 'config/llmtop/config.toml').exists())

    def test_scan_endpoints_env_var_matches_flag(self):
        with contextlib.ExitStack() as stack:
            vllm = stack.enter_context(server('vllm'))
            omlx = stack.enter_context(server('omlx', no_admin=True))
            self.env['LLMTOP_SCAN_ENDPOINTS'] = f'env-mac=omlx:http://127.0.0.1:{omlx[0]}'
            result = self.run_cli('scan', '--json', '--endpoint', f'cli=vllm:http://127.0.0.1:{vllm[0]}')
            items = json.loads(result.stdout)
            self.assertEqual([(i['name'], i['engine']) for i in items],
                             [('cli', 'vllm'), ('env-mac', 'omlx')])
            self.env['LLMTOP_SCAN_ENDPOINTS'] = f'cli=omlx:http://127.0.0.1:{omlx[0]}'
            result = self.run_cli('scan', '--json', '--endpoint', f'cli=vllm:http://127.0.0.1:{vllm[0]}',
                                  check=False)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('duplicate endpoint name', result.stderr)
            self.env['LLMTOP_SCAN_ENDPOINTS'] = f'env-mac=omlx:http://127.0.0.1:{omlx[0]}'
            result = self.run_cli('scan', '--host', '127.0.0.1', check=False)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('--host', result.stderr)
            result = self.run_cli('scan', '--endpoint', 'x=ollama:http://127.0.0.1:11434',
                                  '--host', '127.0.0.1', check=False)
            self.assertNotEqual(result.returncode, 0)

    def test_scan_locked_endpoint_reports_auth_without_writing(self):
        with server('omlx', locked=True) as (port, seen):
            result = self.run_cli('scan', '--endpoint', f'x=omlx:http://127.0.0.1:{port}',
                                  '--json', '--write', check=False)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(json.loads(result.stdout), [])
            self.assertIn('requires authentication', result.stderr)
            self.assertIn('api_key_file', result.stderr)
            self.assertFalse((self.root / 'config/llmtop/config.toml').exists())
            self.assertTrue(all(auth is None for _, auth in seen))

    def test_scan_mixed_auth_and_not_found_reports_both_signals(self):
        with server('omlx', mixed_auth=True) as (port, seen):
            result = self.run_cli('scan', '--endpoint', f'x=omlx:http://127.0.0.1:{port}',
                                  '--json', check=False)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(json.loads(result.stdout), [])
            self.assertIn('HTTP 404', result.stderr)
            self.assertIn('2 of 5 paths required authentication', result.stderr)
            self.assertTrue(all(auth is None for _, auth in seen))

    def _layout_config(self):
        """Config with one dead endpoint plus a collector bound to it: the
        dashboard has a backend to summarize and history rows to render in
        any layout."""
        with socket.socket() as s:
            s.bind(('127.0.0.1', 0))
            dead = s.getsockname()[1]
        rows = self.root / 'rows.ndjson'
        rows.write_text(json.dumps({'time': '2026-01-02T12:34:56Z', 'model': 'm1', 'route': 'openai/x',
                                    'input': 512, 'output': 128, 'duration_ms': 1234,
                                    'status': 'success'}) + '\n')
        conf = self.root / 'layout.toml'
        conf.write_text(f'[[endpoints]]\nname="t"\nengine="sglang"\nurl="http://127.0.0.1:{dead}"\n\n'
                        f'[[gateways]]\nname="fixture"\nengine="other"\nendpoint="t"\n'
                        f'command="cat {shlex.quote(str(rows))}"\npoll_interval_secs=1\n')
        return conf

    @contextlib.contextmanager
    def _resizable_pty(self, args, cols, rows):
        """Run the binary on a pty with a settable window size. The child
        gets its own session and makes the pty its controlling terminal so
        crossterm finds it and TIOCSWINSZ resize signals reach it. Yield
        (master, proc); resize with TIOCSWINSZ on the master fd."""
        master, slave = pty.openpty()
        # Non-blocking master; see run_pty for the macOS pty semantics.
        os.set_blocking(master, False)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))

        def child_setup():
            os.setsid()
            fd = os.open(os.ttyname(slave), os.O_RDWR)
            fcntl.ioctl(fd, termios.TIOCSCTTY, 0)
            os.close(fd)

        proc = subprocess.Popen([str(BINARY), *args], env=self.env, cwd=self.root,
                                stdin=slave, stdout=slave, stderr=slave, close_fds=True,
                                preexec_fn=child_setup)
        os.close(slave)
        try:
            yield master, proc
        finally:
            if proc.poll() is None:
                # Bounded reap (poll loop, never proc.wait(timeout=...)) with
                # SIGTERM -> SIGKILL escalation, so a failing assertion in the
                # test body can never be masked by a secondary TimeoutExpired.
                with contextlib.suppress(ProcessLookupError):
                    os.kill(proc.pid, signal.SIGTERM)
                if _reap(proc, budget=3) is None:
                    with contextlib.suppress(ProcessLookupError):
                        os.kill(proc.pid, signal.SIGKILL)
                    _reap(proc, budget=5)
            os.close(master)

    def _quit_pty(self, master, proc, deadline):
        """Quit protocol for the resizable-pty tests, mirroring run_pty's
        proven exit: write 'q', then DRAIN the master so the app's periodic
        redraws never wedge it on a full pty buffer (the macOS CI failure:
        undrained output blocked write(), the queued 'q' was never read and
        the app never exited), then reap with a bounded poll loop — never
        proc.wait(timeout=...). Escalates SIGTERM -> SIGKILL, each with a
        bounded drain+reap, and fails loudly with diagnostics if the child
        survives. Does NOT close the master — the context manager owns it.
        Never leaves a running child silently."""
        started = time.monotonic()
        _pty_write(master, b'q')
        closed = _drain_pty(master, min(deadline, time.monotonic() + 10))
        if closed:
            code = _reap(proc, budget=5)
            if code is not None:
                return code
        # The app is still alive (or the pty stayed open): escalate.
        with contextlib.suppress(ProcessLookupError):
            os.kill(proc.pid, signal.SIGTERM)
        _drain_pty(master, min(deadline, time.monotonic() + 3))
        code = _reap(proc, budget=3)
        if code is not None:
            return code
        with contextlib.suppress(ProcessLookupError):
            os.kill(proc.pid, signal.SIGKILL)
        _drain_pty(master, time.monotonic() + 3)
        code = _reap(proc, budget=5)
        if code is None:
            raise AssertionError(
                f'pty child survived SIGKILL after {time.monotonic() - started:.1f}s '
                f'(pid {proc.pid}): the drain kept the app\'s writes flowing, so '
                f'this is not a full-buffer wedge')
        return code

    def _wait_on_screen(self, master, screen, dec, marker, deadline):
        """Read the pty until `marker` shows up on the reconstructed screen.
        Fails on timeout or pty close, so a missing prompt can never pass."""
        while marker not in screen.text():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise AssertionError(f'screen never contained {marker!r}:\n{screen.text()}')
            ready, _, _ = select.select([master], [], [], min(remaining, .2))
            if not ready:
                continue
            try:
                chunk = os.read(master, 65536)
            except BlockingIOError:
                continue  # no data this tick; the deadline still applies
            except OSError as exc:
                if exc.errno in (errno.EIO, errno.EBADF):
                    raise AssertionError(
                        f'pty closed before {marker!r}:\n{screen.text()}') from exc
                raise AssertionError(
                    f'pty read failed: errno {exc.errno} ({exc.strerror})') from exc
            if not chunk:
                raise AssertionError(f'pty closed before {marker!r}:\n{screen.text()}')
            screen.feed(dec.decode(chunk))

    def test_compact_layout_at_40x16_and_no_guard_message(self):
        # Auto layout at 40x16: compact markers, no guard message (the old
        # 64x26 guard must not appear in auto mode at this size).
        conf = self._layout_config()
        deadline = time.monotonic() + 30
        with self._resizable_pty(['--config', conf], 40, 16) as (master, proc):
            dec = codecs.getincrementaldecoder('utf-8')()
            screen = _Screen(40, 16)
            self._wait_on_screen(master, screen, dec, 'recent requests', deadline)
            text = screen.text()
            self.assertNotIn('model / capacity', text)
            self.assertNotIn('enlarge the terminal', text)
            self.assertNotIn('select endpoint', text)
            code = self._quit_pty(master, proc, time.monotonic() + 15)
        self.assertEqual(code, 0)

    def test_layout_follows_live_pty_resize(self):
        # Compact at 40x16, full at 120x40 after a live TIOCSWINSZ resize,
        # compact again when shrunk back. Each phase gets a fresh screen so
        # stale cells from the previous size cannot mask a wrong layout.
        conf = self._layout_config()
        deadline = time.monotonic() + 60
        with self._resizable_pty(['--config', conf], 40, 16) as (master, proc):
            dec = codecs.getincrementaldecoder('utf-8')()
            screen = _Screen(40, 16)
            self._wait_on_screen(master, screen, dec, 'recent requests', deadline)
            self.assertNotIn('model / capacity', screen.text())
            fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
            screen = _Screen(120, 40)
            self._wait_on_screen(master, screen, dec, 'model / capacity', deadline)
            self._wait_on_screen(master, screen, dec, 'caller IP', deadline)
            self.assertNotIn('recent requests', screen.text())
            fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', 16, 40, 0, 0))
            screen = _Screen(40, 16)
            self._wait_on_screen(master, screen, dec, 'recent requests', deadline)
            self.assertNotIn('model / capacity', screen.text())
            code = self._quit_pty(master, proc, time.monotonic() + 15)
        self.assertEqual(code, 0)

    def test_forced_full_at_40x16_shows_the_guard_message(self):
        conf = self._layout_config()
        deadline = time.monotonic() + 30
        with self._resizable_pty(['--config', conf, '--layout', 'full'], 40, 16) as (master, proc):
            dec = codecs.getincrementaldecoder('utf-8')()
            screen = _Screen(40, 16)
            self._wait_on_screen(master, screen, dec, 'enlarge the terminal', deadline)
            text = screen.text()
            self.assertIn('llmtop --once', text)
            self.assertNotIn('model / capacity', text)
            self.assertNotIn('recent requests', text)
            code = self._quit_pty(master, proc, time.monotonic() + 15)
        self.assertEqual(code, 0)

    def test_forced_compact_at_120x40_stays_compact(self):
        conf = self._layout_config()
        deadline = time.monotonic() + 30
        with self._resizable_pty(['--config', conf, '--layout', 'compact'], 120, 40) as (master, proc):
            dec = codecs.getincrementaldecoder('utf-8')()
            screen = _Screen(120, 40)
            self._wait_on_screen(master, screen, dec, 'recent requests', deadline)
            text = screen.text()
            self.assertNotIn('model / capacity', text)
            self.assertNotIn('select endpoint', text)
            code = self._quit_pty(master, proc, time.monotonic() + 15)
        self.assertEqual(code, 0)

    def test_full_layout_at_250x30_renders_the_graphs(self):
        # LL-118 guard: a wide 250x30 terminal resolves to the full layout
        # and renders the throughput graphs across the full canvas. Sample
        # spreading is asserted in the Rust unit tests (graph geometry);
        # here the screen must survive chunked pty reads end to end.
        conf = self._layout_config()
        deadline = time.monotonic() + 30
        with self._resizable_pty(['--config', conf], 250, 30) as (master, proc):
            dec = codecs.getincrementaldecoder('utf-8')()
            screen = _Screen(250, 30)
            # The ~15 KB frame splits across pty reads; wait for markers at
            # increasing depth (panels, graph titles, request table) so the
            # chunk boundaries in between are exercised before asserting.
            self._wait_on_screen(master, screen, dec, 'model / capacity', deadline)
            self._wait_on_screen(master, screen, dec, 'input tok/s', deadline)
            self._wait_on_screen(master, screen, dec, 'output tok/s', deadline)
            self._wait_on_screen(master, screen, dec, 'caller IP', deadline)
            text = screen.text()
            self.assertIn('input tok/s', text)
            self.assertIn('output tok/s', text)
            self.assertNotIn('recent requests', text)
            self.assertNotIn('enlarge the terminal', text)
            # Both throughput panels render side by side on one row: the
            # wide canvas carries both graphs, not just the right half.
            title_rows = [line for line in text.split('\n') if 'input tok/s' in line]
            self.assertEqual(len(title_rows), 1, f'input graph title rows: {title_rows}')
            self.assertIn('output tok/s', title_rows[0])
            # A dropped escape sequence leaks raw SGR text into the grid
            # (e.g. '38;5;8' for the dim DarkGray palette colour).
            self.assertNotIn('38;5;', text)
            code = self._quit_pty(master, proc, time.monotonic() + 15)
        self.assertEqual(code, 0)

    def test_collector_persistence_and_restart(self):
        rows = self.root / 'rows.ndjson'
        rows.write_text(json.dumps({'time': '2026-01-02T03:04:05Z', 'model': 'fixture-model', 'app': 'fixture-app',
                                    'key_alias': 'not-persisted', 'caller': '127.0.0.1', 'input': 35, 'output': 4}) + '\n')
        config = self.root / 'request-only.toml'
        command = json.dumps('cat ' + shlex.quote(str(rows)))
        config.write_text(f'[[gateways]]\nname="fixture"\nengine="other"\ncommand={command}\npoll_interval_secs=1\n')
        live = self.run_cli('--config', config, '--once')
        self.assertIn('fixture-app', live.stdout)
        archive = self.root / 'state/llmtop/requests.ndjson'
        self.assertFalse(archive.exists())
        collector = subprocess.Popen([BINARY, 'collect', '--config', config], env=self.env, cwd=self.root,
                                     text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 6
            while not archive.is_file() and collector.poll() is None and time.monotonic() < deadline:
                time.sleep(.025)
            self.assertTrue(archive.is_file(), 'collector did not create an archive')
            refused = self.run_cli('collect', '--config', config, check=False)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn('lock history', refused.stderr)
        finally:
            collector.terminate()
            _, stderr = collector.communicate(timeout=6)
        self.assertEqual(collector.returncode, 0, stderr)
        self.assertEqual(stat.S_IMODE(archive.stat().st_mode), 0o600)
        data = archive.read_text()
        self.assertIn('fixture-app', data)
        self.assertNotIn('not-persisted', data)
        rows.unlink()  # Stored mode must not re-run the collector.
        previous = self.run_cli('--config', config, '--history', 'stored', '--once')
        self.assertIn('fixture-app', previous.stdout)
        self.assertIn('caller: 127.0.0.1', previous.stdout)
        self.assertEqual(previous.stderr, '')


if __name__ == '__main__':
    try:
        unittest.main()
    finally:
        faulthandler.cancel_dump_traceback_later()
