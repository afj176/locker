import assert from 'node:assert/strict'
import { readFileSync, statSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import { sample, compose, desktopVersion, home, remote, remoteLinks, stores } from './src/ui.mjs'
import { remotePage } from './src/handbook.mjs'

const base = new URL('https://afj176.github.io/locker/')
const dist = new URL('./dist/', import.meta.url)
const load = path => readFileSync(new URL(path,dist),'utf8')
const docs = JSON.parse(load('search.json'))
const pages = ['', ...docs.map(p=>p.path)]
test('the Pages build preserves the custom domain', () => {
  assert.equal(load('CNAME').trim(), 'locker.wiki')
  assert.ok(statSync(new URL('.nojekyll',dist)).isFile())
})
test('the homepage leads with Locker and the handbook covers container tools', () => {
  const html=load('index.html')
  assert.ok(html.includes('Run containers on your machine with Locker’s own lightweight runtime. See what will change before you start your project.'))
  assert.ok(html.includes('Bring your Docker Compose file'))
  const desktop=docs.find(p=>p.path==='docs/desktop/')
  for (const phrase of ['terminal','files','request.id=72','task graphs','named volumes']) {
    assert.ok(desktop.content.includes(phrase), phrase)
  }
})
test('Remotes has searchable setup guidance and signed node packages matching Desktop', () => {
  const desktop=docs.find(p=>p.path==='docs/desktop/')
  assert.ok(desktop.content.includes('operator.locker-id') && desktop.content.includes('openssh'))
  assert.ok(load('docs/desktop/index.html').includes('id="traffic"'))
  assert.ok(load('docs/desktop/index.html').includes('id="global-services"'))
  assert.ok(load('docs/desktop/index.html').includes('examples/lookout/locker.toml'))
  assert.ok(desktop.content.includes('global services') && desktop.content.includes('target nodes'))
  assert.ok(load('docs/desktop/index.html').includes('id="recovery"'))
  for (const phrase of ['canary','least connections','stop here','shared tls']) assert.ok(desktop.content.includes(phrase),phrase)
  const clusters=docs.find(p=>p.path==='docs/clusters/')
  for(const word of ['verified copies','preview placement','roll back','remotes','create cluster','preview removal','deploy project','start nodes','terminal']) assert.ok(clusters.content.includes(word),word)
  for (const phrase of ['daily updates','start at boot','install locker','roll back','safety snapshot','scheduled backups','named volumes']) assert.ok(desktop.content.includes(phrase),phrase)
  for (const phrase of ['review upgrade','install signed locker packages','ready replicas','protecting quorum','repair damaged blocks']) assert.ok(clusters.content.includes(phrase),phrase)
  const page=load('docs/clusters/index.html')
  assert.ok(page.includes('../desktop/#verify'))
  assert.ok(load('docs/desktop/index.html').includes('id="verify"'))
  assert.ok(page.includes('id="storage-verification"'))
  for (const built of [page, load('docs/desktop/index.html'), load('docs/installation/index.html')]) assert.ok(!built.includes('/blob/main/docs/'))
  assert.ok(clusters.content.includes('storage verification during writes'))
  assert.ok(clusters.content.includes('upgrade every linux voter'))
  assert.ok(load('docs/desktop/index.html').includes('../clusters/#storage-verification'))
  assert.ok(load('docs/desktop/index.html').includes('before 0.2.13'))
  assert.ok(desktop.content.includes('import cluster') && desktop.content.includes('compose'))
  assert.ok(!page.includes('Review locker.toml') && !page.includes('Add cluster'))
  for(const cpu of ['aarch64','x86_64']) for(const ext of ['.tgz','.tgz.sig']){
    assert.ok(page.includes('/download/v'+desktopVersion+'/locker-node-'+desktopVersion+'-linux-'+cpu+ext+'"'))
  }
})
test('the AppArmor profile for remote machines is the one Desktop\'s failed install writes', () => {
  // desktop/src/runtime.sh prints one command that writes the profile. The
  // handbook gives the same profile to add by hand, with the shell filling in
  // the same two values: the account's home folder and its user number.
  const script=readFileSync(new URL('../desktop/src/runtime.sh',import.meta.url),'utf8').replaceAll('\r','')
  const command=script.split('\n').find(line=>line.startsWith("  printf '%s\\n' "))
  assert.ok(command && script.includes('file=/etc/apparmor.d/locker-remote-$(id -u)\n'))
  const [,quoted,file]=command.match(/^  printf '%s\\n' (.+) \| sudo tee (\$file) > \/dev\/null && sudo apparmor_parser -r \$file$/)
  const lines=[...quoted.matchAll(/'([^']*)'/g)].map(([,line])=>line.replace('${file##*/}','locker-remote-$(id -u)'))
  assert.equal(lines.length,4)
  const name='/etc/apparmor.d/locker-remote-$(id -u)'
  assert.equal(file,'$file')
  const page=load('docs/desktop/index.html').replaceAll('&lt;','<').replaceAll('&gt;','>').replaceAll('&quot;','"').replaceAll('&amp;','&')
  assert.ok(page.includes(`sudo tee ${name} > /dev/null <<EOF\n${lines.join('\n')}\nEOF\nsudo apparmor_parser -r ${name}</code>`))
  assert.ok(lines[1].includes('"$HOME/.locker/{engine,fleets/*/*/engine}/releases/*/locker{,-project,-images,-runtime-v1}"'))
  // The address the script gives for a home folder its command cannot carry.
  assert.ok(script.includes('https://locker.wiki/docs/desktop/#runtime'))
  assert.ok(load('docs/desktop/index.html').includes('id="runtime"'))
  const desktop=docs.find(p=>p.path==='docs/desktop/')
  for (const phrase of ['shows one command','system package','apparmor_parser -r']) assert.ok(desktop.content.includes(phrase),phrase)
  // Locker Remote finds a packaged copy too.
  assert.ok(docs.find(p=>p.path==='docs/remote/').content.includes('.deb'))
})
test('all local links, snippets, search results and assets work on a project subpath', () => {
  assert.equal(new Set(pages).size,16)
  assert.ok(pages.includes('docs/privacy/') && pages.includes('docs/terms/'))
  assert.ok(load('index.html').includes('./docs/privacy/') && load('index.html').includes('./docs/terms/'))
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
    assert.match(file, /^(assets[\\/]|docs[\\/]|install\.(ps1|sh)$|style\.css$|site\.js$|search\.json$|index\.html$|\.nojekyll$|CNAME$|assets$|docs$)/)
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
test('the two CLI commands install the signed Desktop package without the app', () => {
  const html = load('docs/installation/index.html')
  assert.ok(html.includes('id="earlier"') && !html.includes('bootstrap'))
  for (const [file,packages] of [['install.ps1',['windows-x86_64.exe']],['install.sh',['linux-x86_64.run','linux-aarch64.run','macos-aarch64.run','macos-x86_64.run']]]) {
    assert.ok(html.includes('https://locker.wiki/'+file))
    const script = load(file)
    assert.ok(!script.includes('\r') && !script.includes('bootstrap'))
    // One release, fetched by its tag, and one digest for each of its packages.
    const versions = [...script.matchAll(/^\s*\$?version ?= ?'?(\d+\.\d+\.\d+)'?$/gm)].map(m=>m[1])
    assert.equal(versions.length,1)
    assert.ok(script.includes('https://github.com/afj176/locker/releases/download/v$version/locker-desktop-'))
    const digests = script.match(/[0-9a-f]{64}/g)
    assert.equal(digests?.length,packages.length)
    for (const name of packages) assert.ok(script.includes(name.replace(/\.\w+$/,'')),name)
    // The release pipeline writes both. Before its first release the script names none.
    const blank = digests.filter(d=>/^0+$/.test(d)).length
    assert.equal(blank, versions[0]==='0.0.0' ? packages.length : 0)
    if (blank===0) assert.equal(new Set(digests).size,packages.length)
    // The package holds the app too. The script asks it for the command alone.
    assert.match(script,/LOCKER_CLI_ONLY ?= ?'?1'?[\s\S]*--install-only/)
  }
})
test('one link per signed desktop package on the homepage and setup page', () => {
  const desktop = readFileSync(new URL('../desktop/Cargo.toml', import.meta.url),'utf8')
  assert.equal(desktopVersion, desktop.match(/^version = "([^"]+)"/m)[1])
  assert.ok(load('index.html').includes(`Version ${desktopVersion} · <a href="https://github.com/afj176/locker/releases/tag/v${desktopVersion}">Release notes</a>`))
  assert.match(load('docs/desktop/index.html'), /Double-click the downloaded <code>\.pkg<\/code>/)
  assert.doesNotMatch(load('docs/desktop/index.html'), /locker-desktop-macos-\w+\.run/)
  assert.doesNotMatch(load('index.html'), /Fixed in \d+\.\d+\.\d+/)
  const installers = ['linux-aarch64.run','linux-x86_64.run','macos-aarch64.pkg','macos-x86_64.pkg','windows-x86_64.exe']
  // The setup page also links the four packages for Linux package managers.
  const packages = ['linux-aarch64.deb','linux-aarch64.rpm','linux-x86_64.deb','linux-x86_64.rpm']
  for (const [page, expected] of [['index.html',installers],['docs/desktop/index.html',[...installers,...packages]]]) {
    assert.equal(load(page).split('/releases/download/v'+desktopVersion+'/locker-desktop-').length-1,expected.length)
    const files = [...load(page).matchAll(/href="https:\/\/github.com\/afj176\/locker\/releases\/download\/v[\d.]+\/locker-desktop-([^"]+)"/g)].map(m=>m[1])
    assert.deepEqual(files.sort(),[...expected].sort())
  }
})
test('Windows can also get Desktop from the Microsoft Store and winget', () => {
  // The site names the package the release pipeline publishes to winget.
  const id = readFileSync(new URL('../scripts/ci/winget.ps1', import.meta.url),'utf8').match(/^\$id='([^']+)'/m)[1]
  assert.equal(stores.winget, `winget install ${id}`)
  assert.match(stores.microsoft, /^https:\/\/apps\.microsoft\.com\/detail\/[A-Z0-9]+$/)
  for (const page of ['index.html','docs/desktop/index.html']) {
    assert.ok(load(page).includes(`href="${stores.microsoft}"`), page)
    assert.ok(load(page).includes(stores.winget), page)
  }
  const readme = readFileSync(new URL('../README.md', import.meta.url),'utf8')
  assert.ok(readme.includes(`(${stores.microsoft})`) && readme.includes('`'+stores.winget+'`'))
  // A store trails a release while it reviews it, and the page says so.
  assert.ok(docs.find(p=>p.path==='docs/desktop/').content.includes('earlier release'))
})
test('Locker Remote asks for testers and shows each way to get the app once it exists', () => {
  const page = load('docs/remote/index.html')
  assert.deepEqual(remote, { play: false, apk: true })
  for (const link of [remoteLinks.group, remoteLinks.test, remoteLinks.play, remoteLinks.apk]) assert.ok(page.includes(`href="${link}"`), link)
  assert.ok(page.includes('id="test"') && page.includes('id="download"') && !page.includes('id="get"'))
  const [, testing] = remotePage({ play: false, apk: false })
  assert.ok(testing.includes('id="test"') && !testing.includes('.apk'))
  assert.ok(load('index.html').includes('<a class="news" href="./docs/remote/"><b>Testers wanted</b>'))
  assert.ok(load('docs/desktop/index.html').includes('href="../remote/"'))
  assert.ok(docs.find(p=>p.path==='docs/remote/').content.includes('become a tester'))
  const [, direct] = remotePage({ play: false, apk: true })
  assert.ok(direct.includes('id="test"') && direct.includes('does not count toward the 12 testers'))
  assert.ok(direct.includes('href="https://github.com/afj176/locker/releases/latest/download/locker-remote-android.apk"'))
  const [intro, open] = remotePage({ play: true, apk: true })
  assert.ok(open.includes('id="get"') && open.includes('id="download"') && open.includes(`href="${remoteLinks.play}"`))
  for (const text of [intro, open]) assert.doesNotMatch(text, /tester|groups\.google|apps\/testing/)
  // Someone without a machine is told how to open the sample one, whichever way they got the app.
  for (const text of [testing, direct, open]) assert.ok(text.includes('<strong>Try the demo</strong>') && text.includes('connects to nothing'))
  assert.ok(home({ play: true, apk: true }).includes('<b>New</b>') && !home({ play: true, apk: true }).includes('Testers wanted'))
})
test('suggest a matching download and handle masked CPUs and mobile browsers',()=>{
  const source=load('site.js')
  const detect=runInNewContext('('+source.slice(source.indexOf('function desktopTarget'),source.indexOf('const primary ='))+')')
  for (const [platform,ua,arch,os,cpu] of [
    ['Win32','Windows NT 10.0; Win64; x64','','windows','x86_64'],
    ['Linux x86_64','Linux','','linux','x86_64'],['Linux aarch64','Linux','','linux','aarch64'],
    ['MacIntel','Intel Mac OS X','arm','macos','aarch64'],['MacIntel','Intel Mac OS X','x86','macos','x86_64'],
    ['MacIntel','Intel Mac OS X','','macos',''], ['Linux','Linux','','linux','']
  ]) {
    const result=detect({platform,userAgent:ua},{architecture:arch,bitness:'64'})
    assert.equal(result.os,os)
    assert.equal(result.cpu,cpu)
  }
  assert.equal(detect({platform:'MacIntel',maxTouchPoints:5}),null)
  assert.equal(detect({platform:'Linux armv8',userAgent:'Android'}),null)
})
