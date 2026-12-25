"""Night Shift gateway failover test. Requires h2 and websockets >= 15. Run as a regular user on a disposable Linux guest."""
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from pathlib import Path
import json
import os
import shutil
import signal
from threading import Event
import socket
import ssl
import subprocess
import sys
import tempfile
import time

from h2.connection import H2Connection
from h2.events import DataReceived, ResponseReceived, StreamEnded
from websockets.sync.client import connect as websocket


EXAMPLE = Path(__file__).resolve().parents[1] / "examples" / "night-shift"
CLI = shutil.which("locker")
HOST = "desk.localhost"
MEMBERS = ("north", "south")
LOCAL = "127.0.0.1"


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def exercise(root):
    env = os.environ.copy()
    for key in ("LOCKER_FLEET_IDENTITY", "LOCKER_FLEET_GATEWAY", "LOCKER_LAB_CHILD"):
        env.pop(key, None)
    env["LOCKER_NO_UPDATE"] = "1"
    template = (EXAMPLE / "locker.toml").read_text()
    for addr in ("192.0.2.11", "192.0.2.12", "192.0.2.13"):
        template = template.replace(addr, LOCAL)
    shutil.copyfile(EXAMPLE / "desk.py", root / "desk.py")
    project = root / "locker.toml"
    project.write_text(template)
    report = {"scope": "three local Linux voters, native runtime", "passed": False}
    peers = []
    gateways = {}
    log = open(root / "run.log", "w+")

    def run(*args):
        print("Locker /", *args, file=sys.stderr, flush=True)
        result = subprocess.run([CLI, *args], cwd=root, env=env, stdout=log,
                                stderr=log, timeout=160, check=False)
        check(result.returncode == 0, f"command failed {args}")

    def start(*args, child=False):
        worker_env = dict(env)
        if child:
            worker_env.pop("LOCKER_FLEET_IDENTITY", None)
            worker_env["LOCKER_LAB_CHILD"] = "1"
        return subprocess.Popen([CLI, *args], cwd=root, env=worker_env, stdin=subprocess.PIPE,
                                stdout=log, stderr=log)

    def stop(proc):
        if proc and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()

    def connect(source=LOCAL):
        conn = HTTPConnection(LOCAL, 8443, timeout=6)
        raw = socket.create_connection((LOCAL, 8443), timeout=6, source_address=(source, 0))
        conn.sock = context.wrap_socket(raw, server_hostname=HOST)
        return conn

    def request(conn, path="/"):
        conn.request("GET", path, headers={"Host": HOST, "X-Forwarded-For": "192.0.2.220",
                                          "X-Forwarded-Proto": "malformed"})
        r = conn.getresponse()
        data = r.read()
        if r.getheader("Content-Type") == "application/json":
            data = json.loads(data)
        return r.status, data, r

    def launch(name):
        gateways[name] = start("fleet", "ingress", "--gateway", name)

    def pin(old=None):
        # Retain one live socket per distinct TLS terminator for alternating debits.
        pinned = {}
        serials = {}
        for _ in range(100):
            check(all(p.poll() is None for p in gateways.values()), "gateway stopped")
            try:
                conn = connect()
                serial = conn.sock.getpeercert()["serialNumber"]
                status, info, reply = request(conn)
            except (ConnectionError, ssl.SSLError):
                time.sleep(.05)
                continue
            name = reply.getheader("X-Locker-Gateway")
            check(status == 200 and info["client"] == LOCAL and name in MEMBERS,
                  f"routing error from {name} {status}")
            if serial == old or name in pinned:
                conn.close()
                time.sleep(.05)
                continue
            pinned[name] = conn
            serials[name] = serial
            if len(pinned) == 2:
                check(len(set(serials.values())) == 1, "different certificates")
                return pinned, serial
        raise RuntimeError(f"missing gateway or stale certificate {serials}")

    def h2_test():
        ctx = ssl.create_default_context(cafile=str(ca))
        ctx.set_alpn_protocols(["h2"])
        with ctx.wrap_socket(socket.create_connection((LOCAL, 8443), timeout=5),
                             server_hostname=HOST) as sock:
            check(sock.selected_alpn_protocol() == "h2", "ALPN")
            h = H2Connection()
            h.initiate_connection()
            for stream, path in ((1, "/events"), (3, "/hello?letter=7"), (5, "/large")):
                h.send_headers(stream, [(":method", "GET"), (":scheme", "https"),
                                        (":authority", f"{HOST}:8443"), (":path", path)],
                               end_stream=True)
            sock.sendall(h.data_to_send())
            data = {1: bytearray(), 3: bytearray(), 5: bytearray()}
            status = {}
            finished = []
            until = time.monotonic() + 15
            while len(finished) != 3:
                buf = sock.recv(65536)
                check(buf and time.monotonic() < until, "lost HTTP/2 session")
                for event in h.receive_data(buf):
                    if isinstance(event, ResponseReceived):
                        status[event.stream_id] = int(dict(event.headers)[b":status"])
                    if isinstance(event, DataReceived):
                        data[event.stream_id].extend(event.data)
                        h.acknowledge_received_data(event.flow_controlled_length, event.stream_id)
                    if isinstance(event, StreamEnded):
                        finished.append(event.stream_id)
                sock.sendall(h.data_to_send())
            check(status == {1: 200, 3: 200, 5: 200}, status)
            check(finished.index(3) < finished.index(1), "stream blocked concurrent request")
            check(json.loads(data[3])["path"] == "/hello?letter=7", "path changed")
            check(data[1] == b"data: open\n\ndata: closed\n\n", "incomplete events")
            check(data[5] == b"x" * (9 * 1024 * 1024), "large response")
            return {"alpn": "h2", "concurrent_streams": 3, "completion_order": finished,
                    "large_bytes": len(data[5])}

    def ws_test():
        with websocket(f"wss://{HOST}:8443/ws", ssl=context, server_hostname=HOST,
                       sock=socket.create_connection((LOCAL, 8443), timeout=5),
                       proxy=None, compression=None, close_timeout=2) as ws:
            for message in ("Knock knock", b"\x00\xff"):
                ws.send(message)
                check(ws.recv(timeout=3) == message, "WebSocket echo mismatch")
            check(ws.ping().wait(timeout=3), "missing pong")
        return ["text", "binary", "ping", "close"]

    try:
        run("fleet", "init", "--out", "keys")
        for name in ["atlas", "birch", "cedar"]:
            run("node", "join", "--ticket", f"keys/{name}.locker-ticket", "--state", name)
            peers.append(start("node", "serve", "--state", name, child=True))
        env["LOCKER_FLEET_IDENTITY"] = str(root / "keys/operator.locker-id")
        run("up")
        for name in MEMBERS:
            launch(name)
        base = root / "keys/operator.ingress"
        ca = base / "north/local-ca.pem"
        other_ca = base / "south/local-ca.pem"
        for _ in range(200):
            if ca.exists() and other_ca.exists():
                break
            time.sleep(.05)
        check(ca.read_bytes() == other_ca.read_bytes(), "divergent CA")
        context = ssl.create_default_context(cafile=str(ca))
        clients, first = pin()
        report["initial_shared_leaf"] = True
        report["http2"] = h2_test()
        report["wss"] = ws_test()
        conn = clients["north"]
        begin = time.perf_counter()
        conn.request("GET", "/events", headers={"Host": HOST})
        events = conn.getresponse()
        check(events.readline() == b"data: open\n", "first event")
        first_at = time.perf_counter()
        check(events.read() == b"\ndata: closed\n\n", "last event")
        last_at = time.perf_counter()
        check(last_at - first_at > .6, "response buffered")
        report["events_ms"] = [round((t - begin) * 1000, 1) for t in (first_at, last_at)]
        done = Event()
        began = [Event(), Event()]

        def busy(index):
            conn = clients[MEMBERS[index]]
            count = 0
            while not done.is_set():
                code, info, response = request(conn, "/meter")
                check(code == 200 and info["path"] == "/meter"
                      and response.getheader("X-Locker-Gateway") == MEMBERS[index],
                      f"traffic during rotation {code}")
                count += 1
                began[index].set()
                time.sleep(.008)
            return count

        with ThreadPoolExecutor(max_workers=2) as pool:
            load = [pool.submit(busy, i) for i in range(2)]
            try:
                check(all(e.wait(5) for e in began), "load did not start")
                project.write_text(template.replace("tls_revision = 0", "tls_revision = 1"))
                run("up")
                fresh, rotated = pin(first)
            finally:
                done.set()
            report["limited_200s_during_rotation"] = [worker.result() for worker in load]
        for conn in clients.values():
            conn.close()
        clients = fresh
        report["hot_rotation_same_trust"] = rotated != first
        print("Locker / verified WebSockets, streaming and rotation", file=sys.stderr)

        def debit(name):
            status, _, reply = request(clients[name], "/tickets")
            check(reply.getheader("X-Locker-Gateway") == name, "wrong gateway")
            return status

        with ThreadPoolExecutor(max_workers=2) as pool:
            codes = [list(pool.map(debit, MEMBERS)) for _ in range(4)]
        report["north_south_pairs"] = codes
        check(codes == [[200, 200]] * 3 + [[429, 429]], codes)
        for conn in clients.values():
            conn.close()
        gateways["north"].kill()
        gateways["north"].wait(timeout=5)
        killed = time.perf_counter()
        for i in range(32):
            conn = connect()
            check(conn.sock.getpeercert()["serialNumber"] == rotated, "cert changed")
            status, _, response = request(conn, "/" if i else "/tickets")
            check(response.getheader("X-Locker-Gateway") == "south", "did not fail over")
            if not i:
                check(status == 429, "lost rate state after failure")
                report["post_kill_limited_status"] = status
                status = request(conn)[0]
                report["first_success_after_exit_ms"] = round((time.perf_counter() - killed)*1000, 1)
            check(status == 200, f"failover error {status}")
            conn.close()
        report["survivor_new_connections"] = 32
        other = connect("127.0.0.2")
        status, info, _ = request(other, "/tickets")
        other.close()
        check(status == 200 and info["client"] == "127.0.0.2", "client isolation failed")
        report["second_peer_distinct_budget"] = True
        report["survivor_wss"] = ws_test()
        time.sleep(1.05)
        conn = connect()
        check(request(conn, "/tickets")[0] == 200, "no refill")
        conn.close()
        report["refill"] = True
        launch("north")
        clients, serial = pin()
        check(serial == rotated, "rejoin caused reissuance")
        report["rejoined_same_leaf"] = True
        for conn in clients.values():
            conn.close()

        # A separate director has no local TLS key. With south down it must
        # send every connection through the authenticated operator relay to north.
        stop(gateways["south"])
        gateways["director"] = start("fleet", "ingress")
        time.sleep(.5)
        check(gateways["director"].poll() is None, "director failed")
        for _ in range(16):
            conn = connect()
            status, info, response = request(conn)
            check(status == 200 and info["client"] == LOCAL
                  and response.getheader("X-Locker-Gateway") == "north", "south failover")
            conn.close()
        report["reverse_failover_connections"] = 16

        # Freeze two of our own lab voters. The live TLS terminator must
        # refuse a limited request without falling back to a local bucket.
        conn = connect()
        try:
            for voter in peers[:2]:
                voter.send_signal(signal.SIGSTOP)
            time.sleep(1)
            status = request(conn, "/tickets")[0]
            check(status == 503, f"no majority, got {status}")
            report["without_quorum"] = status
        finally:
            for voter in peers[:2]:
                voter.send_signal(signal.SIGCONT)
            conn.close()
        for _ in range(20):
            conn = connect()
            status = request(conn, "/tickets")[0]
            conn.close()
            if status == 200:
                break
            time.sleep(.25)
        check(status == 200, "no recovery after quorum returned")
        report["quorum_restored"] = status
        for gateway in gateways.values():
            stop(gateway)
        # Recreate both gateways from the operator identity alone. There is
        # no surviving TLS process and no local credential cache in this path.
        gateways.clear()
        clean = root / "clean"
        clean.mkdir(mode=0o700)
        identity = clean / "operator.locker-id"
        shutil.copy2(env["LOCKER_FLEET_IDENTITY"], identity)
        env["LOCKER_FLEET_IDENTITY"] = str(identity)
        for name in MEMBERS:
            launch(name)
        clients, serial = pin()
        check(serial == rotated, "cold gateways failed to restore shared leaf")
        for conn in clients.values():
            conn.close()
        for gateway in gateways.values():
            stop(gateway)
        report["cold_pair_restored_same_leaf"] = True
        run("down")
        report["passed"] = True
        print(json.dumps(report, indent=2))
    except BaseException:
        print(json.dumps(report), file=sys.stderr)
        log.flush()
        print((root / "run.log").read_text(errors="replace")[-2600:], file=sys.stderr)
        raise
    finally:
        for gateway in gateways.values():
            stop(gateway)
        for p in peers:
            stop(p)
        log.close()


if __name__ == "__main__":
    check(sys.platform == "linux" and os.getuid() != 0 and CLI, "run on Linux as a regular user with locker on PATH")
    with tempfile.TemporaryDirectory(prefix="locker-gateways-") as directory:
        # The default project name is the current directory name.
        work = Path(directory) / "night-shift"
        work.mkdir()
        exercise(work)
