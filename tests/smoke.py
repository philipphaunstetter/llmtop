#!/usr/bin/env python3
"""Functional CLI checks: isolated XDG paths, local fixtures and no live engines."""
import contextlib
import http.server
import json
import os
import pathlib
import shlex
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest

BINARY = pathlib.Path(sys.argv.pop(1) if len(sys.argv) > 1 else 'target/debug/llmtop').resolve()
KEY = 'local-test-credential'


@contextlib.contextmanager
def server(engine, *, old_omlx=False, no_admin=False, bind='127.0.0.1', locked=False, mixed_auth=False, keyed=False):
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
            if engine == 'omlx' and keyed:
                # Keyed oMLX 0.8.5: status APIs demand auth, /metrics 404s, and
                # the admin paths serve the branded login page.
                if path in ('/admin', '/admin/', '/admin/login'):
                    text, body = 'text/html', '<html><title>Login - oMLX Admin</title></html>'
                elif path in ('/api/status', '/admin/api/stats?scope=session', '/v1/models'):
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
    unittest.main()
