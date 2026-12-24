#!/usr/bin/env python3
"""极简本地 OAuth2 服务器（仅本地端到端验证「自定义」授权流程）。

- GET  /authorize?...state=..&redirect_uri=..  → 302 到 redirect_uri?code=<code>&state=<state>（立即同意）
- POST /token  grant_type=authorization_code → 返回 access_token / refresh_token / expires_in
               grant_type=refresh_token    → 返回新的 access_token（不含 refresh_token，用于验证客户端保留旧值）

用法：python tools/mock-oauth-server.py [port]   （默认 18080，监听 127.0.0.1）
"""
import json
import sys
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        print("[oauth] " + (fmt % args), flush=True)

    def _send_json(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path != "/authorize":
            self._send_json(404, {"error": "not_found"})
            return
        q = urllib.parse.parse_qs(parsed.query)
        redirect_uri = (q.get("redirect_uri") or [""])[0]
        state = (q.get("state") or [""])[0]
        if not redirect_uri:
            self._send_json(400, {"error": "invalid_request", "error_description": "missing redirect_uri"})
            return
        print(
            f"[oauth] /authorize client_id={(q.get('client_id') or [''])[0]} state={state} "
            f"challenge={(q.get('code_challenge') or [''])[0][:12]}...",
            flush=True,
        )
        sep = "&" if "?" in redirect_uri else "?"
        loc = f"{redirect_uri}{sep}code=mock-auth-code-1&state={urllib.parse.quote(state)}"
        self.send_response(302)
        self.send_header("Location", loc)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_POST(self):
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path != "/token":
            self._send_json(404, {"error": "not_found"})
            return
        n = int(self.headers.get("Content-Length", "0") or "0")
        raw = self.rfile.read(n).decode("utf-8", "replace")
        form = {k: v[0] for k, v in urllib.parse.parse_qs(raw).items()}
        print(f"[oauth] /token {form}", flush=True)
        grant = form.get("grant_type", "")
        now = int(time.time())
        if grant == "authorization_code":
            if not form.get("code") or not form.get("code_verifier"):
                self._send_json(
                    400,
                    {"error": "invalid_request", "error_description": "missing code or code_verifier"},
                )
                return
            self._send_json(
                200,
                {
                    "access_token": f"mock-access-{now}",
                    "refresh_token": "mock-refresh-token-1",
                    "expires_in": 3600,
                    "token_type": "Bearer",
                    "scope": "openid email",
                },
            )
        elif grant == "refresh_token":
            if not form.get("refresh_token"):
                self._send_json(
                    400,
                    {"error": "invalid_request", "error_description": "missing refresh_token"},
                )
                return
            self._send_json(
                200,
                {
                    "access_token": f"mock-access-refreshed-{now}",
                    "expires_in": 3600,
                    "token_type": "Bearer",
                },
            )
        else:
            self._send_json(400, {"error": "unsupported_grant_type"})


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18080
    srv = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    print(f"[oauth] listening on http://127.0.0.1:{port}", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
