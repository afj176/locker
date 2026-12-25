import assert from 'node:assert/strict'
import { readFileSync, statSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { test } from 'node:test'
import { sample, compose } from './src/ui.mjs'

const base = new URL('https://afj176.github.io/locker/')
const dist = new URL('./dist/', import.meta.url)
const load = path => readFileSync(new URL(path,dist),'utf8')
const docs = JSON.parse(load('search.json'))
const pages = ['', ...docs.map(p=>p.path)]
test('the Pages build preserves the custom domain', () => {
  assert.equal(load('CNAME').trim(), 'locker.wiki')
  assert.ok(statSync(new URL('.nojekyll',dist)).isFile())
})
test('all local links, snippets, search results and assets work on a project subpath', () => {
  assert.equal(new Set(pages).size,12)
  for (const page of pages) {
    const html = load(page+'index.html')
    const ids = [...html.matchAll(/ id="([^"]+)"/g)].map(([,id])=>id)
    assert.equal(ids.length,new Set(ids).size,page)
    assert.equal(html.match(/<h1>/g)?.length,1)
    assert.ok(!html.includes('without Docker'))
    for (const [,path] of html.matchAll(/(?:src|href)="([^"]+)"/g)) {
      const url = new URL(path,new URL(page,base))
      if(url.host !== base.host) continue
      assert.ok(url.href.startsWith(base.href),path)
      const file = url.pathname.slice(base.pathname.length) + (url.pathname.endsWith('/')?'index.html':'')
      assert.ok(statSync(new URL(file,dist)).isFile())
      if(url.hash) assert.ok(load(file).includes('id="'+url.hash.slice(1)+'"'),path)
    }
  }
  for (const [,path] of load('style.css').matchAll(/url\(([^)]+)\)/g)) assert.ok(statSync(new URL(path,dist)).isFile())
  for (const file of readdirSync(fileURLToPath(dist),{recursive:true})) {
    assert.match(file, /^(assets[\\/]|docs[\\/]|style\.css$|site\.js$|search\.json$|index\.html$|\.nojekyll$|CNAME$|assets$|docs$)/)
  }
})
test('both formats have identical copy text on the homepage and quickstart', () => {
  for (const page of ['', 'docs/']) {
    const html = load(page+'index.html')
    const texts = [...html.matchAll(/<pre[^>]*><code>([\s\S]*?)<\/code><\/pre>/g)]
      .map(([,snippet])=>snippet.replace(/<[^>]*>/g,'').replaceAll('&quot;','"'))
    assert.deepEqual(texts.slice(0,2),[sample,compose])
  }
})
test('each platform uses a verified download and only installs the tools', () => {
  const html = load('docs/installation/index.html')
  assert.equal(html.match(/install --install-only/g)?.length,5)
  assert.equal(html.match(/[0-9a-f]{64}/ig)?.length,5)
  assert.equal(html.match(/https:\/\/github.com\/afj176\/locker\/releases\/download\/v[\d.]+\/locker-bootstrap-/g)?.length,5)
})
