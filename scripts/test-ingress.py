"""Live Front Desk smoke test. Run as a regular user on a disposable Linux guest."""
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from threading import Event
from http.client import HTTPConnection
from pathlib import Path
import json
import os
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time


EXAMPLE = Path(__file__).resolve().parents[1] / "examples" / "front-desk"
CLI = shutil.which("locker")
HOST = "desk.localhost"
CREW = "crew.localhost"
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
    gateway = None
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

    def connect(host=HOST):
        conn = HTTPConnection(LOCAL, 8443, timeout=5)
        conn.sock = context.wrap_socket(socket.create_connection((LOCAL, 8443), timeout=5),
                                        server_hostname=host)
        return conn

    def request(conn, path="/", host=HOST, body=None):
        conn.request("GET" if body is None else "POST", path, body,
                     {"Host": host, "X-Forwarded-For": "192.0.2.220",
                      "X-Forwarded-Proto": "malformed"})
        r = conn.getresponse()
        data = r.read()
        if r.getheader("Content-Type") == "application/json":
            data = json.loads(data)
        return r.status, data, r

    def deploy(percent, broken=False, redirect=True):
        text = template.replace("canary_percent = 20", f"canary_percent = {percent}")
        if broken:
            text = text.replace('RELEASE = "green"', 'RELEASE = "broken"')
        if not redirect:
            text = text.replace("redirect_https = true", "redirect_https = false")
        project.write_text(text)
        run("up")
        time.sleep(1)

    try:
        run("fleet", "init", "--out", "keys")
        for name in ["atlas", "birch", "cedar"]:
            run("node", "join", "--ticket", f"keys/{name}.locker-ticket", "--state", name)
            peers.append(start("node", "serve", "--state", name, child=True))
        env["LOCKER_FLEET_IDENTITY"] = str(root / "keys/operator.locker-id")
        deploy(20)
        gateway = start("fleet", "ingress")
        ca = root / "keys/operator.ingress/local-ca.pem"
        for _ in range(100):
            if ca.exists() or gateway.poll() is not None:
                break
            time.sleep(.05)
        time.sleep(.2)
        context = ssl.create_default_context(cafile=str(ca))
        client = connect()
        pinned = client.sock
        report["tls"] = pinned.version()
        serial = pinned.getpeercert()["serialNumber"]
        releases, slots = Counter(), Counter()
        for _ in range(100):
            code, info, _ = request(client, "/inbox?letter=7")
            check(code == 200 and pinned is client.sock, f"persistent connection failed {code}")
            check(info["scheme"] == "https" and info["client"] == LOCAL, "forwarded headers")
            check(info["path"] == "/inbox?letter=7", "path changed")
            releases[info["release"]] += 1
            if info["release"] == "blue":
                slots[info["replica"]] += 1
        check(releases == {"blue": 80, "green": 20} and len(slots) == 2, (releases, slots))
        report["one_tls_connection"] = {"releases": releases, "stable_replicas": slots}
        print("Locker / verified keep-alive split", releases, slots, file=sys.stderr)
        code, data, _ = request(client, "/tickets-old", body=b"locker")
        check(code == 200 and data["method"] == "POST" and data["body"] == "locker"
              and data["release"] != "tickets", "segment boundary or POST")
        hits = [request(client, "/tickets/new?id=2") for _ in range(4)]
        codes = [r[0] for r in hits]
        check(codes == [200, 200, 200, 429] and hits[0][1]["release"] == "tickets"
              and hits[-1][2].getheader("Retry-After") == "1", "rate or path")
        time.sleep(1.05)
        codes.append(request(client, "/tickets")[0])
        check(codes[-1] == 200, "bucket refill")
        report["tickets"] = codes
        other = connect(CREW)
        status, info, _ = request(other, host=CREW)
        check(status == 200 and info["release"] == "tickets", "host mapping")
        other.close()
        report["other_host"] = info["release"]
        report["oversize"] = request(connect(), "/upload", body=b"a" * 2097153)[0]
        check(report["oversize"] == 413, "body limit")
        report["misdirected"] = request(client, host=CREW)[0]
        check(report["misdirected"] == 421, "SNI mismatch accepted")
        try:
            unexpected = connect("unknown.localhost")
        except ssl.SSLError:
            report["unknown_sni_rejected"] = True
        else:
            unexpected.close()
            raise RuntimeError("unknown SNI accepted")
        plain = HTTPConnection(LOCAL, 8080, timeout=5)
        status, _, response = request(plain, "/hello?ticket=42")
        report["redirect"] = response.getheader("Location")
        check(status == 308 and report["redirect"] == "https://desk.localhost:8443/hello?ticket=42",
              "redirect failed")
        check(request(plain, host="unknown.localhost")[0] == 404, "unknown host accepted")
        plain.close()
        # Keep a second TLS connection busy while moving all traffic back to stable.
        done = Event()
        started = Event()

        def continuous():
            stream = connect()
            sock = stream.sock
            seen = Counter()
            try:
                while not done.is_set():
                    code, data, _ = request(stream)
                    check(code == 200 and sock is stream.sock, f"live rollback failed {code}")
                    seen[data["release"]] += 1
                    started.set()
                    time.sleep(.005)
            finally:
                stream.close()
            return seen

        for percent in [50, 100, 0]:
            if percent:
                deploy(percent)
            else:
                with ThreadPoolExecutor(max_workers=1) as worker:
                    running = worker.submit(continuous)
                    try:
                        check(started.wait(5), "no live client")
                        deploy(0)
                    finally:
                        done.set()
                    seen = running.result()
                    check(seen["green"] and seen["blue"], "rollback did not serve both releases")
                    report["during_rollback"] = {"ok": seen, "errors": 0}
            status = subprocess.check_output([CLI, "fleet", "traffic", "--json"],
                                             cwd=root, env=env, timeout=20)
            check(json.loads(status)["ingress"]["routes"][0]["canary_percent"] == percent,
                  "incorrect committed ingress weight")
            observed = Counter(request(client)[1]["release"] for _ in range(20))
            check(pinned is client.sock and observed["green"] == percent // 5
                  and observed["blue"] + observed["green"] == 20, (percent, observed))
            report[f"live_{percent}"] = observed
        deploy(100, broken=True)
        failures = [request(client)[0] for _ in range(10)]
        check(failures == [503] * 3 + [200] * 7, failures)
        report["unhealthy_canary"] = failures
        client.close()
        stop(gateway)
        deploy(0, redirect=False)
        gateway = start("fleet", "forward")
        time.sleep(1)
        again = connect()
        check(again.sock.getpeercert()["serialNumber"] != serial, "leaf did not rotate")
        check(request(again)[1]["release"] == "blue", "restart")
        again.close()
        report["fresh_leaf_same_trust"] = True
        plain = HTTPConnection(LOCAL, 8080, timeout=5)
        status, data, _ = request(plain)
        check(status == 200 and data["scheme"] == "http", "plain HTTP")
        report["plain_http"] = status
        plain.close()
        stop(gateway)
        run("down")
        report["passed"] = True
        print(json.dumps(report, indent=2))
    except BaseException:
        print(json.dumps(report), file=sys.stderr)
        log.flush()
        print((root / "run.log").read_text(errors="replace")[-2600:], file=sys.stderr)
        raise
    finally:
        stop(gateway)
        for p in peers:
            stop(p)
        log.close()


if __name__ == "__main__":
    check(sys.platform == "linux" and os.getuid() != 0 and CLI, "run on Linux as a regular user with locker on PATH")
    with tempfile.TemporaryDirectory(prefix="locker-ingress-") as directory:
        # The default project name is the current directory name.
        work = Path(directory) / "front-desk"
        work.mkdir()
        exercise(work)
