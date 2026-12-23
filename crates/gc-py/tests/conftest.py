import http.server
import json
import os
import threading

import pytest

PAGES = {
    "/": b"<!doctype html><title>Home</title><h1>Hello Geo</h1><a id='next' href='/b'>go</a><input id='name' value=''>"
         b"<button id='btn' onclick=\"document.getElementById('out').textContent='clicked:'+document.getElementById('name').value\">Go</button>"
         b"<div id='out'></div><ul><li class='i'>1</li><li class='i'>2</li><li class='i'>3</li></ul>",
    "/b": b"<title>B</title><h1>B page</h1>",
    "/api": json.dumps({"hello": "world"}).encode(),
}


class Handler(http.server.BaseHTTPRequestHandler):
    hits = []

    def do_GET(self):
        Handler.hits.append((self.path, dict(self.headers)))
        body = PAGES.get(self.path.split("?")[0])
        if body is None:
            self.send_response(404)
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json" if self.path.startswith("/api") else "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        raw = self.rfile.read(n)
        body = json.dumps({"body": raw.decode(), "content_type": self.headers.get("Content-Type")}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


@pytest.fixture(scope="session")
def base():
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{srv.server_address[1]}"
    srv.shutdown()


@pytest.fixture(autouse=True)
def in_tmp_cwd(tmp_path, monkeypatch):
    """Scrapers write output/, cache/, error_logs/ into the cwd."""
    monkeypatch.chdir(tmp_path)
    from geocrawler import Cache

    Cache.set_cache_directory(str(tmp_path / "cache"))
    yield tmp_path
