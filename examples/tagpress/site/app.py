"""Tag Press. Render printable QR labels without sending data off the machine."""
from html import escape
from pathlib import Path

import segno
from bottle import Bottle, abort, request, response
from waitress import serve

VERSION = "1.0.0"
COLORS = {"citrus": "#c8f45a", "sky": "#99ccff", "coral": "#ff926c", "paper": "#faf8ee"}
site = Bottle()
page = Path("index.html").read_text(encoding="utf-8")


def label(title, number, payload, color):
    qr = segno.make_qr(payload, error="m", encoding="utf-8")
    cells = "".join(
        f"M{x+4} {y+4}h1v1h-1z"
        for y, row in enumerate(qr.matrix)
        for x, dark in enumerate(row) if dark
    )
    width = len(qr.matrix) + 8
    ink = "#18251e"
    title = title.upper()
    size = min(47, 404 / max(1, len(title)))
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="760" height="356" viewBox="0 0 760 356">
    <rect x="0" y="0" width="760" height="356" rx="25" fill="{COLORS[color]}"/>
    <g fill="none" stroke="{ink}" stroke-width="2">
      <rect x="16" y="16" width="728" height="324" rx="14"/>
      <path d="M16 90H744M16 277H461M461 90V340"/>
      <circle cx="54" cy="53" r="13" stroke-width="5"/>
      <path d="M48 53H60M54 47V59" stroke-width="4"/>
    </g>
    <g fill="{ink}" font-family="monospace" font-weight="bold">
      <text x="82" y="61" font-size="23" letter-spacing="3">LOCKER / INVENTORY</text>
      <text x="716" y="61" font-size="23" text-anchor="end">NO. {escape(number)}</text>
      <text x="42" y="147" font-size="18" letter-spacing="3">CONTENTS</text>
      <text x="40" y="220" font-size="{size:.1f}" font-family="Arial,sans-serif" font-weight="900">{escape(title)}</text>
      <text x="42" y="318" font-size="20" letter-spacing="2">SCAN FOR DETAILS</text>
      <path d="M376 309h52m-13-13 13 13-13 13" fill="none" stroke="{ink}" stroke-width="4"/>
    </g>
    <svg x="493" y="106" width="218" height="218" viewBox="0 0 {width} {width}" shape-rendering="crispEdges">
      <rect width="100%" height="100%" fill="white"/><path d="{cells}" fill="black"/>
    </svg>
    </svg>'''


def smoke_test():
    return "Tag Press" in page and "A &amp; B" in label("a & b", "01", "locker", "sky")


@site.get("/")
def index():
    response.content_type = "text/html; charset=utf-8"
    return page


@site.get("/health")
def health():
    return {"status": "ready", "version": VERSION}


@site.post("/label")
def sticker():
    fields = request.json
    if not isinstance(fields, dict):
        abort(400)
    keys = ("title", "number", "payload", "color")
    if any(not isinstance(fields.get(k), str) for k in keys):
        abort(400)
    title, number, payload, color = (fields[k].strip() for k in keys)
    if not (0 < len(title) <= 18 and 0 < len(number) <= 8 and 0 < len(payload) <= 240
            and color in COLORS and title.isprintable() and number.isprintable()):
        abort(400)
    response.content_type = "image/svg+xml; charset=utf-8"
    response.set_header("Cache-Control", "no-store")
    response.set_header("Content-Security-Policy", "default-src 'none'; sandbox")
    return label(title, number, payload, color)


if __name__ == "__main__":
    serve(site, host="0.0.0.0", port=8000, threads=3, max_request_body_size=8192)
