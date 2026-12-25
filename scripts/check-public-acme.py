"""Read-only DNS, staging directory and per-address HTTPS probes. Never places orders."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
from http.client import HTTPConnection, HTTPException, HTTPSConnection
from ipaddress import ip_address
import json
import re
import socket
import ssl
import sys
import time
from urllib.parse import urlencode

STAGING = "acme-staging-v02.api.letsencrypt.org"
TIMEOUT = 8


def require(ok, message):
    if not ok:
        raise ValueError(message)


def fetch(host, path, method="GET"):
    conn = HTTPSConnection(host, timeout=TIMEOUT)
    try:
        conn.request(method, path)
        reply = conn.getresponse()
        require(reply.status in (200, 204), f"{host}{path} returned {reply.status}")
        if method == "HEAD":
            require(reply.getheader("Replay-Nonce"), "Missing ACME nonce")
            return reply.status
        return json.loads(reply.read(65536))
    finally:
        conn.close()


def directory():
    data = fetch(STAGING, "/directory")
    for key in ("newNonce", "newAccount", "newOrder"):
        require(data[key].startswith(f"https://{STAGING}/acme/"), f"Unexpected {key} URL")
    require(data["newNonce"] == f"https://{STAGING}/acme/new-nonce", "Unexpected nonce URL")
    return fetch(STAGING, "/acme/new-nonce", "HEAD")


def records(host, kind):
    data = fetch("dns.google", "/resolve?" + urlencode({"name": host, "type": kind}))
    require(data["Status"] == 0, f"{kind} DNS status {data['Status']}")
    return [(r["type"], r["data"]) for r in data.get("Answer", [])]


def resolve(host, expected):
    with ThreadPoolExecutor(3) as pool:
        answers = [item for rows in pool.map(lambda k: records(host, k), ("A", "AAAA", "CAA"))
                   for item in rows]
    ips = {str(ip_address(v)) for t, v in answers if t in (1, 28)}
    require(ips, "No public addresses")
    require(all(ip_address(ip).is_global and not ip_address(ip).is_multicast for ip in ips),
            "Refusing non-public DNS targets")
    local = {str(ip_address(r[4][0])) for r in socket.getaddrinfo(host, 443, type=socket.SOCK_STREAM)}
    require(local and local <= ips, f"System DNS disagrees with public DNS {local} vs {ips}")
    if expected:
        require(ips == expected, f"Unexpected address set {ips} vs {expected}")
    return {"host": host, "addresses": sorted(ips), "system": sorted(local),
            "aliases": sorted({v for t, v in answers if t == 5}),
            "caa_answers": sorted({v for t, v in answers if t == 257})}


def request(host, addr, path, context=None):
    port = 443 if context else 80
    conn = HTTPConnection(host, port, timeout=TIMEOUT)
    try:
        conn.sock = socket.create_connection((addr, port), timeout=TIMEOUT)
        info = {}
        if context:
            conn.sock = context.wrap_socket(conn.sock, server_hostname=host)
            cert = conn.sock.getpeercert()
            info.update(sha256=sha256(conn.sock.getpeercert(binary_form=True)).hexdigest(),
                        starts=cert["notBefore"], expires=cert["notAfter"],
                        protocol=conn.sock.version())
        conn.request("GET", path, headers={"Host": host, "Connection": "close"})
        reply = conn.getresponse()
        info.update(status=reply.status, gateway=reply.getheader("X-Locker-Gateway"),
                    location=reply.getheader("Location"))
        return info, reply.read(16384)
    finally:
        conn.close()


def probe(host, addr, context, members):
    if members:
        missing, _ = request(host, addr, "/.well-known/acme-challenge/locker-absent")
        require(missing["status"] == 404 and missing["gateway"] in members,
                "Unknown challenge should return Locker 404 before redirects")
        redirect, _ = request(host, addr, "/")
        require(redirect["status"] == 308 and redirect["location"] == f"https://{host}/"
                and redirect["gateway"] in members,
                f"Unexpected HTTP redirect {redirect}")
    seen = set()
    leaf = None
    for _ in range(12 if members else 1):
        info, body = request(host, addr, "/", context)
        if not members:
            require(info["status"] in (200, 301, 302, 307, 308), f"HTTPS failed {info}")
            break
        require(info["status"] == 200 and info["gateway"] in members,
                f"Unexpected gateway response {info}")
        app = json.loads(body)
        require(app["host"] == host and app["path"] == "/" and app["node"],
                "Unexpected Night Shift response")
        require(leaf in (None, info["sha256"]), "Gateways served different certificates")
        leaf = info["sha256"]
        seen.add(info["gateway"])
        if seen == members:
            break
        time.sleep(.1)
    require(seen == members, f"Gateway set {seen} vs {members}")
    return dict(info, address=addr, gateways=sorted(seen))


def check(args):
    host = args.host.lower()
    require(len(host) <= 253 and "." in host and all(
        re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
        for label in host.split(".")), "Use a DNS hostname")
    expected = {str(ip_address(s)) for s in args.address}
    members = set(args.gateway)
    testing = bool(args.ca or members or args.previous_leaf or args.expect_leaf)
    if testing:
        require(host not in ("locker.wiki", "www.locker.wiki"), "Use a dedicated test hostname")
        require(expected and members and args.ca, "Specify --address, --gateway and --ca together")
    report = resolve(host, expected)
    report["staging_nonce_status"] = directory()
    print(json.dumps(report), flush=True)
    if args.dns_only:
        return
    context = ssl.create_default_context(cafile=args.ca)
    errors = []
    leaves = set()
    addresses = report["addresses"]
    with ThreadPoolExecutor(6) as pool:
        jobs = {a: pool.submit(probe, host, a, context, members) for a in addresses}
        for addr, job in jobs.items():
            try:
                result = job.result()
                leaves.add(result["sha256"])
                print(json.dumps(result), flush=True)
            except (OSError, ValueError, KeyError, TypeError, HTTPException) as error:
                errors.append(f"{addr} {error}")
    require(not errors, "Probe failures\n" + "\n".join(errors))
    if testing:
        require(len(leaves) == 1, "Different certificates across addresses")
        leaf = leaves.pop()
        if args.previous_leaf:
            require(leaf != args.previous_leaf.lower(), "Certificate has not rotated")
        if args.expect_leaf:
            require(leaf == args.expect_leaf.lower(), "Unexpected certificate change")


def fingerprint(value):
    if not re.fullmatch("[0-9a-fA-F]{64}", value):
        raise argparse.ArgumentTypeError("Expected a SHA-256 fingerprint in hex")
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host")
    parser.add_argument("--address", action="append", default=[], help="Expected IP, repeat for each")
    parser.add_argument("--dns-only", action="store_true", help="Skip HTTP and TLS to the target")
    parser.add_argument("--gateway", action="append", default=[], help="Expected gateway, repeat for each")
    parser.add_argument("--ca", help="Dedicated local or staging roots PEM for the Night Shift probe only")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--previous-leaf", type=fingerprint, help="Require a new certificate")
    group.add_argument("--expect-leaf", type=fingerprint, help="Require an unchanged certificate")
    args = parser.parse_args()
    if args.dns_only and (args.ca or args.gateway or args.previous_leaf or args.expect_leaf):
        parser.error("--dns-only cannot check certificates or gateways")
    try:
        check(args)
    except (OSError, ValueError, KeyError, TypeError, HTTPException) as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
