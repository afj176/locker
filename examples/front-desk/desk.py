"""A small diagnostic app for Locker's Front Desk example."""
import http.server
import json
import os
import socketserver


class Desk(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        payload = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        release = os.environ["RELEASE"]
        body = json.dumps({
            "release": release,
            "node": os.environ["LOCKER_NODE"],
            "replica": int(os.environ["LOCKER_REPLICA"]),
            "host": self.headers.get("Host"),
            "scheme": self.headers.get("X-Forwarded-Proto"),
            "client": self.headers.get("X-Forwarded-For"),
            "path": self.path,
            "method": self.command,
            "body": payload.decode("utf-8", errors="replace"),
        }).encode()
        self.send_response(503 if release == "broken" and self.path != "/health" else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET

    def log_message(self, *args):
        pass


class Server(http.server.ThreadingHTTPServer):
    request_queue_size = 128
    server_bind = socketserver.TCPServer.server_bind


Server(("0.0.0.0", 8000), Desk).serve_forever()
