#!/usr/bin/env python3
"""Functional CLI checks: isolated XDG paths, local fixtures and no live engines."""
import contextlib
import http.server
import json
import os
import pathlib
import shlex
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
def server(engine, *, old_omlx=False):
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
            prompt, completion = counter * 10, counter * 5
            path = self.path
            status = 200
            body = None
            text = 'application/json'
            if engine == 'omlx' and path in ('/admin', '/admin/', '/admin/login'):
                text, body = 'text/html', '<html><title>oMLX - Dashboard</title></html>'
            elif engine == 'omlx' and auth != f'Bearer {KEY}':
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

    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler) as httpd:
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
