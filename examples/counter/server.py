"""Locker mailroom. The only state lives in Redis on the project network."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import os
import socket
import time

REDIS = (os.environ["REDIS_HOST"], 6379)
KEY = "locker:deliveries"
FILES = {
    "/": ("text/html; charset=utf-8", Path("/app/index.html").read_bytes()),
    "/latch.svg": ("image/svg+xml", Path("/app/latch.svg").read_bytes()),
}


def redis(command):
    # Only fixed, local commands. Handle the exact RESP2 replies they return.
    with socket.create_connection(REDIS, timeout=2) as conn:
        conn.sendall(command.encode("ascii") + b"\r\n")
        with conn.makefile("rb") as stream:
            reply = stream.readline(256).rstrip(b"\r\n")
            if reply == b"+PONG":
                return "pong"
            if reply == b"$-1":
                return 0
            if reply.startswith(b":"):
                return int(reply[1:])
            if reply.startswith(b"$") and 0 < int(reply[1:]) <= 20:
                return int(stream.read(int(reply[1:])))
            raise ValueError("Unexpected Redis reply")


class Handler(BaseHTTPRequestHandler):
    def send(self, data, content_type="application/json", status=200):
        if isinstance(data, dict):
            data = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.end_headers()
        self.wfile.write(data)

    def query(self, command):
        try:
            value = redis(command)
        except (OSError, ValueError):
            self.send({"error": "Redis unavailable"}, status=503)
            return
        if command == "PING":
            self.send({"redis": value, "hostname": socket.gethostname()})
        else:
            self.send({"count": value})

    def do_GET(self):
        path = self.path.partition("?")[0]
        if path in FILES:
            kind, data = FILES[path]
            self.send(data, kind)
        elif path == "/api/count":
            self.query(f"GET {KEY}")
        elif path == "/health":
            self.query("PING")
        else:
            self.send_error(404)

    def do_POST(self):
        if self.path != "/api/increment":
            self.send_error(404)
        elif self.headers.get("X-Locker") != "delivery":
            self.send_error(403)
        else:
            self.query(f"INCR {KEY}")


if __name__ == "__main__":
    for attempt in range(50):
        try:
            redis("PING")
            break
        except OSError:
            if attempt == 49:
                raise
            time.sleep(0.1)
    print("Connected to Redis at %s:%d" % REDIS)
    ThreadingHTTPServer(("127.0.0.1", 8000), Handler).serve_forever()
