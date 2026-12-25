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
export function home() {
  return `<header class="site-head">
      ${logo('./')}
      <button class="menu" aria-controls="nav" aria-expanded="false" aria-label="Menu">${icon('list')}</button>
      <nav id="nav" aria-label="Main"><a href="./docs/">Docs</a><a href="./docs/examples/">Examples</a><a href="${repo}/releases">Releases</a>${gitLink}</nav>
    </header>
    <main id="main">
      <section class="hero">
        <div class="pitch">
          <h1>Tiny crew.<br>Real <span>containers.<img alt="" width="468" height="38" src="./assets/stroke.webp"></span></h1>
          <p>Locker is a lightweight container runtime. Preview changes and update only the services that need it.</p>
          <div class="actions"><a class="install" href="./docs/installation/">${icon('download-simple')}Install Locker</a>
          <a href="./docs/">Read the docs ${icon('arrow-right')}</a></div>
        </div>
        <img class="conveyor" src="./assets/conveyor.webp" alt="Pip riding a mint shipping container on a yellow conveyor." width="1458" height="960" fetchpriority="high">
      </section>
      <section class="formats">
        <div><h2>One command. Either file.</h2>
          <p>Bring your Docker Compose file or start fresh with <code>locker.toml</code>. Either way, run <code>locker up</code>.</p>
          <a href="./docs/compose/">Docker Compose compatibility ${icon('arrow-right')}</a>
        </div>
        ${examples(true)}
      </section>
    </main>
    <footer><a href="./docs/examples/">Explore examples ${icon('arrow-right')}</a><a href="${repo}/releases/latest">Latest release</a></footer>`
}
