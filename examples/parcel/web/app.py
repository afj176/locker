"""Parcel Desk checks this image's installed distributions against PyPI."""
import json
import socket
from datetime import datetime, timezone
from importlib.metadata import version
from urllib.request import Request, urlopen

from bottle import Bottle, abort, response, template
from packaging.version import Version
from waitress import serve

app = Bottle()
installed = {name: version(name) for name in ("bottle", "packaging", "waitress")}


@app.get("/health")
def health():
    # Local probes must keep passing during a package index outage.
    return {"ok": True, "installed": installed}


def lookup(name):
    if name not in installed:
        abort(404, "Choose an installed package.")
    response.set_header("Cache-Control", "no-store")
    try:
        address = socket.gethostbyname("pypi.org")
        request = Request(f"https://pypi.org/pypi/{name}/json",
                          headers={"User-Agent": "Locker-Parcel-Desk/1.0"})
        with urlopen(request, timeout=6) as result:
            data = json.loads(result.read(4 * 1024 * 1024))
            info = data["info"]
            latest = info["version"]
            return dict(name=name, installed=installed[name], latest=latest,
                        update=Version(latest) > Version(installed[name]),
                        summary=info["summary"], dns=address, status=result.status,
                        checked=datetime.now(timezone.utc).strftime("%H:%M:%S UTC"))
    except (OSError, ValueError, KeyError) as exc:
        print(f"PyPI lookup failed for {name}: {exc}")
        response.status = 502
        return dict(error="PyPI is unreachable. Try again in a moment.", name=name)


@app.get("/api/<name>")
def api(name):
    return lookup(name)


@app.get("/")
@app.get("/check/<name>")
def index(name="bottle"):
    return template("./index.tpl", packages=installed, item=lookup(name))


if __name__ == "__main__":
    serve(app, host="0.0.0.0", port=8000, threads=4)
