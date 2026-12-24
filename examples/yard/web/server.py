"""The Parcel Yard reads build output, a live sign and a private Redis service."""
import html
import json
import os
import socket
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

STATION = os.environ["STATION"]
EDITION = Path("edition.txt").read_text()
STORE = os.environ["REDIS_HOST"]


def status():
    with socket.create_connection((STORE, 6379), timeout=1) as client:
        client.sendall(b"PING\r\n")
        if client.makefile("rb").readline(64) != b"+PONG\r\n":
            raise ValueError("Redis not ready")
    return dict(station=STATION, edition=EDITION, message=os.environ["MESSAGE"],
                sign=Path("/sign/message.txt").read_text().strip(),
                redis="PONG", address=socket.gethostbyname(STORE))


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        try:
            data = status()
        except (OSError, ValueError):
            self.send_error(503)
            return
        if self.path == "/health":
            content = json.dumps(data).encode()
            kind = "application/json"
        elif self.path == "/":
            content = Path("index.html").read_text().format_map(
                {k: html.escape(v) for k, v in data.items()}).encode()
            kind = "text/html; charset=utf-8"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(content)


ThreadingHTTPServer(("0.0.0.0", 8000), Handler).serve_forever()
