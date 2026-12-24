<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Parcel Desk · Locker</title>
<style>
* {box-sizing:border-box}
body {margin:0; color:#192c2b; font:16px/1.5 system-ui,sans-serif; background:#f5f4e9}
main {margin:auto; max-width:880px; padding:clamp(22px,6vw,66px) 24px}
header,footer,nav,.line {display:flex; align-items:center; justify-content:space-between; gap:14px; flex-wrap:wrap}
header {border-bottom:2px solid; padding-bottom:16px}
strong {display:flex; align-items:center; gap:10px; font-size:22px; letter-spacing:-.8px}
small,footer,.tag {font:600 13px/1.6 ui-monospace,monospace; letter-spacing:.035em}
h1 {margin:36px 0 0; font-size:clamp(44px,8vw,76px); letter-spacing:-.065em; line-height:1.1}
p {margin:10px 0 28px; color:#4a5e59}
nav {gap:10px}
a {color:inherit;text-underline-offset:4px}
nav a {display:block;flex:1; min-width:125px; text-decoration:none; padding:14px 17px; border:1.5px solid #81928a; border-radius:12px; font-weight:700}
nav small {display:block; font-weight:500}
nav a:hover {border-color:#192c2b; background:#e5eddd}
nav a[aria-current] {background:#193f38; color:white}
article {margin:20px 0; padding:clamp(20px,4vw,36px); background:#fffef9; border:2px solid; border-radius:18px; box-shadow:0 5px #193f38}
h2 {font-size:32px; letter-spacing:-1px; margin:0}
.tag {background:#cff380; padding:5px 12px; border-radius:24px}
dl {display:flex;gap:32px; flex-wrap:wrap; margin:0 0 26px}
dt {color:#4a5e59;font-size:14px}
dd {font:600 22px/1.6 ui-monospace,monospace; margin:0}
.line {border-top:1px dashed #99aaa0;padding-top:20px}
button {background:#ffae6c;color:inherit; border:1.5px solid; border-radius:8px; padding:10px 18px; font:inherit; font-weight:650;cursor:pointer}
button:hover {background:#ffc292}
footer {margin-top:28px; color:#4a5e59}
</style>
<main>
<header>
<strong>
<svg width="34" height="43" viewBox="0 0 34 43" fill="none" stroke="#192c2b" stroke-width="2" stroke-linecap="round" aria-hidden="true">
<path d="M7 36v5m20-5v5"/><rect x="2" y="2" width="30" height="36" rx="5" fill="#ffae6c"/>
<path d="M11 8h12m-12 4h12m-11 9v2m10-2v2m-9 5q4 5 8 0"/>
</svg>Locker</strong>
<small>01 / PACKAGE CHECK</small>
</header>
<h1>Parcel Desk</h1>
<p>Pick a package to compare this container’s installed version with the latest release on PyPI.</p>
<nav aria-label="Installed packages">
% for name, number in packages.items():
<a href="/check/{{name}}" {{'aria-current=page' if name == item['name'] else ''}}>{{name}}<small>v{{number}}</small></a>
% end
</nav>
<article>
% if 'error' in item:
<h2>{{item['name']}}</h2>
<p>{{item['error']}}</p>
% else:
<div class="line" style="border:0;padding:0">
<h2>{{item['name']}}</h2>
<span class="tag">{{'Update available' if item['update'] else 'Up to date'}}</span>
</div>
<p>{{item['summary']}}</p>
<dl>
<div><dt>Installed</dt><dd>{{item['installed']}}</dd></div>
<div><dt>Latest on PyPI</dt><dd>{{item['latest']}}</dd></div>
</dl>
% end
<div class="line">
<small>
% if 'error' not in item:
pypi.org → {{item['dns']}}<br>HTTPS {{item['status']}} · {{item['checked']}}
% else:
Lookup failed
% end
</small>
<form action="/check/{{item['name']}}"><button>Check again ↗</button></form>
</div>
</article>
<footer><span>LOCKER / 4.6</span><span><a href="/api/{{item['name']}}">View JSON</a> · <a href="/health">Health</a></span></footer>
</main>
</html>
