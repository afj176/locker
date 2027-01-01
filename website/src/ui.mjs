export const repo = 'https://github.com/afj176/locker'
export const esc = text => text.replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;')
export const icon = name => `<i aria-hidden="true" class="icon i-${name}"></i>`
export const gitLink = `<a class="git" href="${repo}">${icon('github')}GitHub${icon('arrow-up-right')}</a>`
export const logo = root => `<a class="logo" href="${root}" aria-label="Locker home"><img src="${root}assets/locker.svg" alt="Locker" width="637" height="144"></a>`
export const sample = `[web]
image = "nginxinc/nginx-unprivileged:alpine"
ports = ["8080:8080"]`
export const compose = `services:
  web:
    image: nginxinc/nginx-unprivileged:alpine
    ports: ["8080:8080"]`

function highlight(text, lang) {
  if (lang === 'sh') return text.split('\n').map(line =>
    `<span class="prompt" aria-hidden="true">$ </span>${esc(line)}`).join('\n')
  if (lang === 'plain') return esc(text)
  return text.split('\n').map(line => {
    const tokens = line.match(/^(\s*)([\w.-]+)(\s*[=:])(.*)$/)
    if (!tokens) return /^\[[^"]+\]$/.test(line) ? `<b>${esc(line)}</b>` : esc(line)
    const [, indent, key, separator, value] = tokens
    const colored = value.replace(/"[^"]*"|[^"]+/g, part => part.startsWith('"') ?
      `<em>${esc(part)}</em>` : esc(part))
    return `${indent}<strong>${esc(key)}</strong>${separator}${colored}`
  }).join('\n')
}

const copy = `<button type="button" class="copy" aria-label="Copy code" title="Copy code">${icon('copy-simple')}</button>`
export function snippet(text, language = 'sh') {
  return `<div class="snippet ${language}">${copy}<pre tabindex="0"><code>${highlight(text, language)}</code></pre></div>`
}

// Plain anchors and both examples stay usable when scripting is disabled.
export function tabs(items, label, compact = false) {
  return `<div class="switcher${compact ? ' compact' : ''}">
    <div class="tabs" aria-label="${label}">${items.map(([id, name]) =>
      `<a id="tab-${id}" href="#${id}">${name}</a>`).join('')}${compact ? copy : ''}</div>
    ${items.map(([id, name, html]) => `<section class="panel" id="${id}"><h2 class="fallback">${name}</h2>${html}</section>`).join('')}
  </div>`
}
export function examples(compact = false) {
  return tabs([['toml', 'locker.toml',sample],['compose','compose.yaml',compose]].map(([id,file,text]) =>
    [id, file, compact ? `<pre tabindex="0"><code>${highlight(text, id)}</code></pre>` :
      `<div class="step"><span>01</span><div><h2>Create a <code>${file}</code> file</h2>${snippet(text, id)}</div></div>`]
  ), 'Project format', compact)
}
export const desktopVersion = '0.2.24'
const platforms = [
  ['windows', 'Windows', 'exe', [['x86_64','x64']]],
  ['macos', 'macOS', 'pkg', [['aarch64','Apple silicon'],['x86_64','Intel']]],
  ['linux', 'Linux', 'run', [['x86_64','x64'],['aarch64','ARM64']]],
]
export function downloads() {
  return `<div class="systems">${platforms.map(([os,name,extension,cpus])=>
    `<div id="${os}"><b>${name}</b>${cpus.map(([cpu,label])=>{
      const file=`locker-desktop-${os}-${cpu}.${extension}`
      return `<a href="${repo}/releases/download/v${desktopVersion}/${file}" data-cpu="${cpu}" aria-label="Download Locker Desktop for ${name} ${label}">${label} ${icon('download-simple')}</a>`
    }).join('')}</div>`).join('')}</div>`
}
// Two more ways to get Locker Desktop on Windows. Both run a release's own
// signed setup program with --install-only. The winget id is the one
// scripts/ci/winget.ps1 publishes.
export const stores = {
  microsoft: 'https://apps.microsoft.com/detail/XPFC24JH0166DB',
  winget: 'winget install Locker.LockerDesktop',
}
// Locker Remote, the phone app. Each way to get it shows on the site once it is
// switched on here: `play` when Google Play lists the app for everyone, `apk`
// when the latest release carries locker-remote-android.apk.
export const remote = { play: false, apk: true }
const remoteId = 'wiki.locker.remote'
export const remoteLinks = {
  group: 'https://groups.google.com/g/locker-remote-testers',
  test: `https://play.google.com/apps/testing/${remoteId}`,
  play: `https://play.google.com/store/apps/details?id=${remoteId}`,
  apk: `${repo}/releases/latest/download/locker-remote-android.apk`,
}
export function home(state = remote) {
  return `<a class="news" href="./docs/remote/">${state.play ?
      '<b>New</b><span>Locker Remote for Android is on Google&nbsp;Play' :
      '<b>Testers wanted</b><span>Try Locker Remote for Android before it reaches Google&nbsp;Play'}&nbsp;${icon('arrow-right')}</span></a>
    <header class="site-head">
      ${logo('./')}
      <button class="menu" aria-controls="nav" aria-expanded="false" aria-label="Menu">${icon('list')}</button>
      <nav id="nav" aria-label="Main"><a href="./docs/">Docs</a><a href="#downloads">Downloads</a><a href="./docs/installation/">CLI</a>${gitLink}</nav>
    </header>
    <main id="main">
      <section class="hero">
        <div class="pitch">
          <h1>Tiny crew.<br>Real <span>containers.<img alt="" width="468" height="38" src="./assets/stroke.webp"></span></h1>
          <p>Run containers on your machine with Locker’s own lightweight runtime. See what will change before you start your project.</p>
          <div class="actions"><a class="install" href="#downloads">${icon('download-simple')}<span>Get Locker Desktop</span></a>
          <a href="#downloads">All platforms ${icon('arrow-right')}</a></div>
        </div>
        <img class="conveyor" src="./assets/conveyor.webp" alt="Pip riding a mint shipping container on a yellow conveyor." width="1458" height="960" fetchpriority="high">
      </section>
      <section class="get" id="downloads">
        <div class="get-copy">
          <h2>Get Locker Desktop</h2>
          <p>Version ${desktopVersion} · <a href="${repo}/releases/tag/v${desktopVersion}">Release notes</a></p>
          ${downloads()}
          <p class="also">On Windows, also in the <a href="${stores.microsoft}">Microsoft Store</a> and on winget: <code>${stores.winget}</code></p>
          <div class="links"><a href="./docs/desktop/">Setup guide ${icon('arrow-right')}</a><a href="./docs/installation/">Prefer the CLI?</a></div>
        </div>
        <div class="frame"><div aria-hidden="true"><i></i><i></i><i></i></div>
          <img src="./assets/desktop.webp" width="2120" height="1272" alt="Locker Desktop showing live resource graphs and service logs for a sample project.">
        </div>
      </section>
      <section class="formats">
        <div><h2>Two formats. One runtime.</h2>
          <p>Bring your Docker Compose file or start fresh with <code>locker.toml</code>. Choose <strong>Open project</strong> in Desktop or run <code>locker up</code> in your terminal.</p>
          <a href="./docs/compose/">Docker Compose compatibility ${icon('arrow-right')}</a>
        </div>
        ${examples(true)}
      </section>
    </main>
    <footer><a href="./docs/examples/">Explore examples ${icon('arrow-right')}</a>
      <img class="bye" src="./assets/pip-wave.webp" width="480" height="480" alt="Pip waving" loading="lazy">
      <a href="${repo}/releases/latest">Latest release</a>
      <nav class="legal" aria-label="Legal"><a href="./docs/privacy/">Privacy</a><a href="./docs/terms/">Terms</a></nav></footer>`
}
