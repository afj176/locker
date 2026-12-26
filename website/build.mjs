import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { pages, group } from './src/handbook.mjs'
import { esc, gitLink, home, icon, logo } from './src/ui.mjs'

const base = dirname(fileURLToPath(import.meta.url))
const out = join(base,'dist')
const write = (name, body) => {
  mkdirSync(dirname(join(out,name)),{recursive:true})
  writeFileSync(join(out,name), body)
}
const url = p => 'docs/' + (p.slug ? p.slug + '/' : '')
const plain = html => html.replace(/<[^>]*>/g,' ').replaceAll('&quot;','"').replace(/\s+/g,' ').trim()
const catalog = pages.map(p => ({
  title:p.label, path:url(p), summary:plain(p.intro), keywords:p.tags,
  content:plain(p.body.replace(/<pre.*?<\/pre>/gs,'')).toLowerCase()
}))

// Pip does the page's job in its header. Pages without a pose keep the reader.
const poses = {
  '': ['rocket','Pip riding a rocket'],
  desktop: ['wave','Pip waving hello'],
  installation: ['coding','Pip typing on a laptop'],
  build: ['repair','Pip holding up a wrench'],
  compose: ['checklist','Pip ticking off a checklist'],
  networking: ['plug-in','Pip carrying a power plug'],
  volumes: ['guard','Pip standing behind a shield'],
  clusters: ['treasure-map','Pip reading a map'],
  cli: ['investigate','Pip looking through a magnifying glass'],
  examples: ['carry-container','Pip carrying a mint container'],
}
function pose(page, root) {
  const [name, alt] = poses[page.slug] || []
  return name ? `<img class="reading pose" src="${root}assets/pip-${name}.webp" width="480" height="480" alt="${alt}">` :
    `<img class="reading" src="${root}assets/reading.webp" width="432" height="402" alt="Pip reading the handbook">`
}

function handbook(page, root) {
  const link = p => root + url(p)
  const i = pages.indexOf(page)
  const quick = !page.slug
  return `<aside id="sidebar">
    ${logo(root)}
    <button class="search" aria-label="Search docs" aria-haspopup="dialog">${icon('magnifying-glass')} Search docs <kbd>/</kbd></button>
    <nav aria-label="Handbook">${group.map(title => `<h2>${title}</h2>${pages.filter(p=>p.group===title).map(p=>
      `<a href="${link(p)}"${page===p?' aria-current="page"':''}>${p.label}</a>`).join('')}`).join('')}</nav>
  </aside>
  <main id="main">
    <header class="docs-head">
      <button class="menu" aria-controls="sidebar" aria-expanded="false" aria-label="Handbook menu">${icon('list')}</button>
      <a class="handbook" href="${root}docs/">${icon('book-open')}Locker Handbook</a>
      <a class="examples" href="${root}docs/examples/">Examples</a>
      <button class="search mobile" aria-label="Search docs" aria-haspopup="dialog">${icon('magnifying-glass')}</button>${gitLink}
    </header>
    <article>
      <header class="intro">
        <div class="kicker">${quick ? 'Quickstart' : page.group}</div>
        <h1>${page.title}</h1>
        <p>${page.intro}</p>${quick ? `<a class="first" href="./desktop/">Get Locker Desktop ${icon('arrow-up-right')}</a>` : ''}
        ${pose(page, root)}
      </header>
      <div class="body">${page.body}</div>
    </article>
    <footer>${i>0?`<a href="${link(pages[i-1])}">${icon('caret-left')}${pages[i-1].label}</a>`:`<a href="${root}">${icon('caret-left')}Home</a>`}
      ${pages[i+1]?`<a href="${link(pages[i+1])}">${pages[i+1].label}${icon('caret-right')}</a>`:''}</footer>
  </main>
  <dialog aria-label="Search the Locker Handbook">
    <form method="dialog">${icon('magnifying-glass')}<input type="search" aria-label="Search docs" placeholder="Search the handbook" autocomplete="off"><button aria-label="Close search">${icon('x')}</button></form>
    <div id="results" aria-live="polite"></div>
  </dialog>`
}
function render(page) {
  const path = page ? url(page) : ''
  const root = page ? page.slug ? '../../' : '../' : './'
  const title = page ? page.label + ' · Locker Handbook' : 'Locker · Tiny crew. Real containers.'
  const description = page ? plain(page.intro) : 'Run containers on your machine with Locker’s own lightweight runtime. Download Locker Desktop for Windows, macOS and Linux. Use locker.toml or bring a Docker Compose file.'
  write(path+'index.html',`<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${esc(title)}</title>
  <meta name="description" content="${esc(description)}">
  <meta name="theme-color" content="#fffcf6">
  <link rel="icon" href="${root}assets/favicon.svg">
  <link rel="preload" as="font" href="${root}assets/fonts/${page?'source-serif-4':'fredoka'}.woff2" type="font/woff2" crossorigin>
  <link rel="stylesheet" href="${root}style.css">
  <script defer src="${root}site.js"></script>
</head>
<body class="${page?'docs':'home'}" data-root="${root}">
  <a class="skip" href="#main">Skip to content</a>
  ${page? handbook(page,root) : home()}
  <div id="notice" role="status"></div>
</body>
</html>
`)
}
render()
pages.forEach(render)
write('search.json', JSON.stringify(catalog))
write('CNAME','locker.wiki')
write('.nojekyll','')
cpSync(join(base,'assets'),join(out,'assets'),{recursive:true})
for (const file of ['site.js','style.css','install.ps1','install.sh']) write(file,readFileSync(join(base,'src',file)))
console.log(`Built the homepage and ${pages.length} handbook pages.`)
