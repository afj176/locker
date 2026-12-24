"""A small, stateless worker. Locker supplies its hostname and network."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import socket
import time

worker = socket.gethostname()
release = os.environ["RELEASE"]


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path not in ("/", "/health", "/slow"):
            self.send_error(404)
            return
        body = json.dumps({"worker": worker, "release": release}).encode() + b"\n"
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if self.path == "/slow":
            # Make an in-flight response observable across an update.
            self.wfile.write(body[:1])
            self.wfile.flush()
            time.sleep(4)
            body = body[1:]
        self.wfile.write(body)

    def log_message(self, *args):
        pass


print(f"{worker} reporting for the {release} shift.")
ThreadingHTTPServer(("0.0.0.0", 8000), Handler).serve_forever()
