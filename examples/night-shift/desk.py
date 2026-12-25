"""Night Shift, a standard-library diagnostic server for the Locker lab."""
import base64
import hashlib
import http.server
import json
import os
import socketserver
import time


class Desk(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        if self.path == "/ws":
            return self.echo()
        if self.path in ("/events", "/large"):
            self.send_response(200)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Content-Type", "text/event-stream" if self.path == "/events"
                             else "application/octet-stream")
            self.end_headers()
            if self.path == "/events":
                self.chunk(b"data: open\n\n")
                time.sleep(1)
                self.chunk(b"data: closed\n\n")
            else:
                for _ in range(144):
                    self.chunk(b"x" * 65536)
            self.chunk(b"")
            return
        payload = json.dumps({
            "node": os.environ["LOCKER_NODE"],
            "replica": int(os.environ["LOCKER_REPLICA"]),
            "host": self.headers["Host"],
            "client": self.headers["X-Forwarded-For"],
            "path": self.path,
        }).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def chunk(self, data):
        self.wfile.write(b"%x\r\n" % len(data) + data + b"\r\n")
        self.wfile.flush()

    def echo(self):
        # Tiny demo endpoint for single-frame messages up to 125 bytes.
        key = self.headers.get("Sec-WebSocket-Key")
        if not key or self.headers.get("Upgrade", "").lower() != "websocket":
            return self.send_error(400)
        guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        proof = hashlib.sha1((key + guid).encode()).digest()
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(proof).decode())
        self.end_headers()
        self.close_connection = True
        while len(header := self.rfile.read(2)) == 2:
            op, size = header
            if op not in (129, 130, 136, 137, 138) or not 128 <= size <= 253:
                return
            mask = self.rfile.read(4)
            payload = self.rfile.read(size - 128)
            if len(mask) != 4 or len(payload) != size - 128:
                return
            message = bytes(v ^ mask[i % 4] for i, v in enumerate(payload))
            if op != 138:
                self.wfile.write(bytes([138 if op == 137 else op, len(message)]) + message)
            if op == 136:
                return

    def log_message(self, *args):
        pass


class Server(http.server.ThreadingHTTPServer):
    request_queue_size = 128
    server_bind = socketserver.TCPServer.server_bind


Server(("0.0.0.0", 8000), Desk).serve_forever()
