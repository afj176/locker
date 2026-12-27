// Run the store scripts against stand-ins for GitHub, the Microsoft Store and
// Google Play, and check every request they make. No real service is contacted.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { createHash, createVerify, generateKeyPairSync } from 'node:crypto'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const here = fileURLToPath(new URL('.', import.meta.url))
const missing = { status: 404, body: { message: 'Not Found' } }

// `answer` gets each request and returns { status, body }. Anything it does not
// know fails the script, so an unexpected request cannot pass unnoticed.
async function stub(answer) {
  const seen = []
  const server = createServer((request, response) => {
    const parts = []
    request.on('data', part => parts.push(part)).on('end', () => {
      const raw = Buffer.concat(parts)
      const call = { method: request.method, path: request.url, headers: request.headers, raw,
        get json() { return JSON.parse(raw.toString('utf8')) },
        get form() { return Object.fromEntries(new URLSearchParams(raw.toString('utf8'))) } }
      seen.push(call)
      let reply
      try { reply = answer(call, seen) } catch (error) { reply = { status: 500, body: { message: String(error) } } }
      reply ??= { status: 501, body: { message: `Unexpected ${call.method} ${call.path}` } }
      response.writeHead(reply.status ?? 200, { 'content-type': 'application/json' })
      response.end(JSON.stringify(reply.body ?? {}))
    })
  })
  await new Promise(ready => server.listen(0, '127.0.0.1', ready))
  return { url: `http://127.0.0.1:${server.address().port}`, seen,
    calls: () => seen.map(call => `${call.method} ${call.path}`),
    close: () => new Promise(done => server.close(done)) }
}

// Runs a script the way a GitHub step does: the step dot-sources it and then
// exits with the last program's exit code, so a script that finishes can still
// fail its step.
function run(script, args, env = {}) {
  const quote = text => `'${String(text).replaceAll("'", "''")}'`
  const words = args.map(arg => /^-[A-Za-z]/.test(arg) ? arg : quote(arg)).join(' ')
  const step = `$ErrorActionPreference='stop'; . ${quote(join(here, script))} ${words}; ` +
    'if (Test-Path -LiteralPath variable:\\LASTEXITCODE) { exit $LASTEXITCODE }'
  return new Promise(done => {
    const child = spawn('pwsh', ['-NoProfile', '-NonInteractive', '-Command', step],
      { env: { ...process.env, ...env } })
    let output = ''
    child.stdout.on('data', text => { output += text })
    child.stderr.on('data', text => { output += text })
    child.on('close', code => done({ code, output }))
  })
}

function scratch(t) {
  const folder = mkdtempSync(join(tmpdir(), 'locker-stores-'))
  t.after(() => rmSync(folder, { recursive: true, force: true }))
  return folder
}

const pkg = 'manifests/l/Locker/LockerDesktop'
function github(extra = () => undefined) {
  return call => extra(call) ?? ({
    'GET /user': { body: { login: 'pat' } },
    'GET /repos/microsoft/winget-pkgs': { body: { default_branch: 'master' } },
    'GET /repos/pat/winget-pkgs': { body: { name: 'winget-pkgs' } },
    'POST /repos/pat/winget-pkgs/merge-upstream': { body: {} },
    'GET /repos/pat/winget-pkgs/git/ref/heads/master': { body: { object: { sha: 'head1' } } },
    'GET /repos/pat/winget-pkgs/git/commits/head1': { body: { tree: { sha: 'tree1' } } },
    'POST /repos/pat/winget-pkgs/git/trees': { status: 201, body: { sha: 'tree2' } },
    'POST /repos/pat/winget-pkgs/git/commits': { status: 201, body: { sha: 'commit2' } },
    'POST /repos/pat/winget-pkgs/git/refs': { status: 201, body: {} },
    'POST /repos/microsoft/winget-pkgs/pulls': { status: 201, body: { html_url: 'https://github.test/pull/7' } },
  })[`${call.method} ${call.path}`] ?? (call.path.startsWith('/search/issues?') ? { body: { items: [] } } :
    call.method === 'GET' ? missing : undefined)
}

test('winget: a first release opens one pull request with three manifest files', async t => {
  const folder = scratch(t)
  const installer = join(folder, 'setup.exe')
  writeFileSync(installer, 'not a real installer')
  const hash = createHash('sha256').update('not a real installer').digest('hex').toUpperCase()
  const summary = join(folder, 'summary.md')
  const hub = await stub(github())
  t.after(hub.close)
  const result = await run('winget.ps1', ['-Version', '0.2.18', '-Installer', installer, '-Api', hub.url],
    { WINGET_TOKEN: 'test-token', GITHUB_STEP_SUMMARY: summary })
  assert.equal(result.code, 0, result.output)
  for (const call of hub.seen) assert.equal(call.headers.authorization, 'Bearer test-token')

  const tree = hub.seen.find(call => call.path === '/repos/pat/winget-pkgs/git/trees').json
  assert.equal(tree.base_tree, 'tree1')
  assert.deepEqual(tree.tree.map(entry => entry.path), [
    `${pkg}/0.2.18/Locker.LockerDesktop.installer.yaml`,
    `${pkg}/0.2.18/Locker.LockerDesktop.locale.en-US.yaml`,
    `${pkg}/0.2.18/Locker.LockerDesktop.yaml`])
  const installerFile = tree.tree[0].content
  assert.ok(installerFile.includes(`InstallerSha256: ${hash}`))
  assert.ok(installerFile.includes('/download/v0.2.18/locker-desktop-windows-x86_64.exe'))
  assert.ok(installerFile.includes('Silent: --install-only'))
  for (const entry of tree.tree) {
    assert.ok(entry.content.includes('PackageVersion: 0.2.18') && entry.content.includes('ManifestVersion: 1.28.0'))
    assert.ok(!entry.content.includes('\r'))
  }

  const commit = hub.seen.find(call => call.path === '/repos/pat/winget-pkgs/git/commits' && call.method === 'POST').json
  assert.deepEqual([commit.tree, commit.parents], ['tree2', ['head1']])
  assert.deepEqual(hub.seen.find(call => call.path === '/repos/pat/winget-pkgs/git/refs').json,
    { ref: 'refs/heads/Locker.LockerDesktop-0.2.18', sha: 'commit2' })
  const pull = hub.seen.at(-1)
  assert.equal(`${pull.method} ${pull.path}`, 'POST /repos/microsoft/winget-pkgs/pulls')
  assert.equal(pull.json.title, 'New package: Locker.LockerDesktop version 0.2.18')
  assert.equal(pull.json.head, 'pat:Locker.LockerDesktop-0.2.18')
  assert.equal(pull.json.base, 'master')
  // A first pull request cannot claim the agreement or an install test it did not run.
  assert.ok(pull.json.body.includes('- [ ] Signed the [Contributor License Agreement]'))
  assert.ok(pull.json.body.includes('- [ ] Tested manifest locally'))
  assert.ok(pull.json.body.includes('- [x] This PR only modifies one (1) manifest'))
  assert.ok(readFileSync(summary, 'utf8').includes('https://github.test/pull/7'))
})

// The release runner's winget can be older than the manifest schema. It then
// passes the manifests with a warning and its own exit code, 0x8A150028, which
// must neither stop the script nor become the exit code of its step.
test('winget: a warning from an older winget passes and a refusal stops the script',
  { skip: process.platform !== 'win32' && 'winget only runs on Windows' }, async t => {
  const folder = scratch(t)
  writeFileSync(join(folder, 'setup.exe'), 'x')
  writeFileSync(join(folder, 'winget.cmd'), '@echo %FAKE_WINGET_SAYS%\r\n@exit /b %FAKE_WINGET_EXIT%\r\n')
  const check = (code, says) => run('winget.ps1', ['-Version', '0.2.18', '-Installer', join(folder, 'setup.exe'), '-DryRun'],
    { PATH: `${folder};${process.env.PATH}`, FAKE_WINGET_EXIT: String(code), FAKE_WINGET_SAYS: says })
  const warned = await check(-1978335192, 'Manifest validation succeeded with warnings.')
  assert.equal(warned.code, 0, warned.output)
  assert.ok(warned.output.includes('succeeded with warnings') && warned.output.includes('Dry run.'))
  const refused = await check(-1978335191, 'Manifest validation failed.')
  assert.notEqual(refused.code, 0)
  assert.ok(refused.output.includes('winget refused the manifests') && !refused.output.includes('Dry run.'))
})

test('winget: a later release is titled as an update and reuses an existing branch', async t => {
  const folder = scratch(t)
  writeFileSync(join(folder, 'setup.exe'), 'x')
  const hub = await stub(github(call => ({
    [`GET /repos/microsoft/winget-pkgs/contents/${pkg}?ref=master`]: { body: [{ name: '0.2.18' }] },
    'GET /repos/pat/winget-pkgs/git/ref/heads/Locker.LockerDesktop-0.2.19': { body: { object: { sha: 'old' } } },
    'PATCH /repos/pat/winget-pkgs/git/refs/heads/Locker.LockerDesktop-0.2.19': { body: {} },
  })[`${call.method} ${call.path}`]))
  t.after(hub.close)
  const result = await run('winget.ps1', ['-Version', '0.2.19', '-Installer', join(folder, 'setup.exe'), '-Api', hub.url],
    { WINGET_TOKEN: 'test-token', GITHUB_STEP_SUMMARY: join(folder, 'summary.md') })
  assert.equal(result.code, 0, result.output)
  const moved = hub.seen.find(call => call.method === 'PATCH')
  assert.deepEqual(moved.json, { sha: 'commit2', force: true })
  assert.ok(!hub.calls().includes('POST /repos/pat/winget-pkgs/git/refs'))
  const pull = hub.seen.at(-1).json
  assert.equal(pull.title, 'Update: Locker.LockerDesktop to 0.2.19')
  assert.ok(pull.body.includes('- [x] Signed the [Contributor License Agreement]'))
})

test('winget: nothing is sent twice, and never for a release without the Installed apps entry', async t => {
  const folder = scratch(t)
  writeFileSync(join(folder, 'setup.exe'), 'x')
  const args = version => ['-Version', version, '-Installer', join(folder, 'setup.exe')]
  const env = { WINGET_TOKEN: 'test-token', GITHUB_STEP_SUMMARY: join(folder, 'summary.md') }

  const listed = await stub(github(call => call.path === `/repos/microsoft/winget-pkgs/contents/${pkg}/0.2.18?ref=master` ?
    { body: [{ name: 'Locker.LockerDesktop.yaml' }] } : undefined))
  t.after(listed.close)
  let result = await run('winget.ps1', [...args('0.2.18'), '-Api', listed.url], env)
  assert.equal(result.code, 0, result.output)
  assert.ok(result.output.includes('already lists'))
  assert.ok(listed.seen.every(call => call.method === 'GET'))

  const open = await stub(github(call => call.path.startsWith('/search/issues?') ?
    { body: { items: [{ title: 'New package: Locker.LockerDesktop version 0.2.18', html_url: 'https://github.test/pull/7' }] } } : undefined))
  t.after(open.close)
  result = await run('winget.ps1', [...args('0.2.18'), '-Api', open.url], env)
  assert.equal(result.code, 0, result.output)
  assert.ok(result.output.includes('already open: https://github.test/pull/7'))
  assert.ok(open.seen.every(call => call.method === 'GET'))
  assert.ok(decodeURIComponent(open.seen.at(-1).path).includes('repo:microsoft/winget-pkgs is:pr is:open in:title Locker.LockerDesktop'))

  // An older version still waiting for review holds back the next one instead of piling up.
  // That is not a failure of the release: the run says what was left out and how to send it.
  const before = open.seen.length
  result = await run('winget.ps1', [...args('0.2.19'), '-Api', open.url], { ...env, GITHUB_ACTIONS: 'true' })
  assert.equal(result.code, 0, result.output)
  assert.ok(result.output.includes('::warning title=winget::winget is still reviewing https://github.test/pull/7'))
  assert.ok(result.output.includes('0.2.19 was not sent'))
  assert.ok(open.seen.slice(before).every(call => call.method === 'GET'))
  assert.ok(readFileSync(env.GITHUB_STEP_SUMMARY, 'utf8').includes('Run Publish to stores for 0.2.19'))

  const quiet = await stub(() => undefined)
  t.after(quiet.close)
  result = await run('winget.ps1', [...args('0.2.17'), '-Api', quiet.url], env)
  assert.notEqual(result.code, 0)
  assert.equal(quiet.seen.length, 0)
  result = await run('winget.ps1', [...args('0.2.18'), '-Api', quiet.url], { ...env, WINGET_TOKEN: '' })
  assert.notEqual(result.code, 0)
  assert.equal(quiet.seen.length, 0)
})

test('phone build numbers grow with the version and the attempt, and match on both phones', async () => {
  const number = async (...args) => (await run('build-number.ps1', args)).output.trim()
  assert.equal(await number('-Version', '0.2.18'), '201801')
  assert.equal(await number('-Version', '0.2.18', '-Attempt', '3'), '201803')
  assert.equal(await number('-Version', '0.3.0'), '300001')
  assert.equal(await number('-Version', '1.0.0'), '100000001')
  // Google Play accepts nothing above 2,100,000,000.
  assert.equal(await number('-Version', '20.999.999', '-Attempt', '99'), '2099999999')
  assert.notEqual((await run('build-number.ps1', ['-Version', '21.0.0'])).code, 0)
  assert.notEqual((await run('build-number.ps1', ['-Version', '0.2.18', '-Attempt', '100'])).code, 0)
  // The iOS script works the number out in bash: keep its formula the same.
  const ios = readFileSync(join(here, 'testflight.sh'), 'utf8')
  assert.ok(ios.includes('build=$(( (10#$major * 1000000 + 10#$minor * 1000 + 10#$patch) * 100 + ${ATTEMPT:-1} ))'))
})

const product = '/submission/v1/product/prod-9'
// The job's GitHub identity stands in for a stored secret: GitHub hands the job a
// signed token, and Microsoft swaps it for a Store token.
const proof = 'GET /idtoken?api-version=2.0&audience=api%3A%2F%2FAzureADTokenExchange'
const signIn = { [proof]: { body: { value: 'github-jwt' } },
  'POST /tenant-1/oauth2/v2.0/token': { body: { access_token: 'store-token' } } }
const storeEnv = url => ({ MSSTORE_TENANT_ID: 'tenant-1', MSSTORE_CLIENT_ID: 'client-2',
  MSSTORE_SELLER_ID: 'seller-4', MSSTORE_PRODUCT_ID: 'prod-9',
  ACTIONS_ID_TOKEN_REQUEST_URL: `${url}/idtoken?api-version=2.0`, ACTIONS_ID_TOKEN_REQUEST_TOKEN: 'runner-token' })
const ok = responseData => ({ body: { isSuccess: true, errors: [], responseData } })
// The Store's stand-in also plays the website, which serves the installer itself.
const hosted = version => `/download/v${version}/locker-desktop-windows-x86_64.exe`
const served = { [`HEAD ${hosted('0.2.19')}`]: {} }
const site = call => `http://${call.headers.host}`
const listing = (version, origin) => ({ packageId: 'pack1', packageUrl: origin + hosted(version), languages: ['en-us'], architectures: ['X64'],
  isSilentInstall: false, installerParameters: '--install-only', genericDocUrl: 'https://locker.wiki/docs/desktop/',
  errorDetails: null, packageType: 'exe' })

test('Microsoft Store: replaces only the installer address, waits, then submits', async t => {
  let checks = 0
  const store = await stub((call, seen) => {
    // Not ready on the first look after the commit.
    if (`${call.method} ${call.path}` === `GET ${product}/status`) {
      return ok({ ongoingSubmissionId: '', isReady: seen.some(c => c.path.endsWith('/commit')) ? ++checks > 1 : true })
    }
    return ({
      ...signIn, ...served,
      [`GET ${product}/packages`]: ok({ packages: [listing('0.2.18', site(call))] }),
      [`PUT ${product}/packages`]: ok({}),
      [`POST ${product}/packages/commit`]: ok({ pollingUrl: `${product}/status` }),
      [`POST ${product}/submit`]: ok({ submissionId: '777' }),
      [`GET ${product}/submission/777/status`]: ok({ publishingStatus: 'INPROGRESS', hasFailed: false }),
    })[`${call.method} ${call.path}`]
  })
  t.after(store.close)
  const summary = join(scratch(t), 'summary.md')
  const result = await run('microsoft-store.ps1',
    ['-Version', '0.2.19', '-PollSeconds', '0', '-Api', store.url, '-Login', store.url, '-Site', store.url],
    { ...storeEnv(store.url), GITHUB_STEP_SUMMARY: summary })
  assert.equal(result.code, 0, result.output)
  assert.deepEqual(store.calls(), [
    `HEAD ${hosted('0.2.19')}`, proof, 'POST /tenant-1/oauth2/v2.0/token', `GET ${product}/status`, `GET ${product}/packages`, `PUT ${product}/packages`,
    `POST ${product}/packages/commit`, `GET ${product}/status`, `GET ${product}/status`, `POST ${product}/submit`,
    `GET ${product}/submission/777/status`])
  assert.equal(store.seen[1].headers.authorization, 'Bearer runner-token')
  assert.deepEqual(store.seen[2].form, { grant_type: 'client_credentials', client_id: 'client-2',
    client_assertion_type: 'urn:ietf:params:oauth:client-assertion-type:jwt-bearer', client_assertion: 'github-jwt',
    scope: 'https://api.store.microsoft.com/.default' })
  for (const call of store.seen.slice(3)) {
    assert.equal(call.headers.authorization, 'Bearer store-token')
    assert.equal(call.headers['x-seller-account-id'], 'seller-4')
  }
  // The website was asked without any of the tokens.
  assert.equal(store.seen[0].headers.authorization, undefined)
  const { packageId, errorDetails, ...kept } = listing('0.2.19', store.url)
  assert.deepEqual(store.seen[5].json, { packages: [kept] })
  assert.ok(readFileSync(summary, 'utf8').includes('submission 777'))
  for (const hidden of ['runner-token', 'github-jwt', 'store-token']) assert.ok(!result.output.includes(hidden))
})

test('Microsoft Store: stops rather than disturb a submission in certification', async t => {
  const busy = version => stub(call => ({
    ...signIn, ...served,
    [`GET ${product}/status`]: ok({ isReady: false, ongoingSubmissionId: '555' }),
    [`GET ${product}/packages`]: ok({ packages: [listing(version, site(call))] }),
  })[`${call.method} ${call.path}`])
  const args = url => ['-Version', '0.2.19', '-PollSeconds', '0', '-Api', url, '-Login', url, '-Site', url]

  const other = await busy('0.2.18')
  t.after(other.close)
  let result = await run('microsoft-store.ps1', args(other.url), storeEnv(other.url))
  assert.notEqual(result.code, 0)
  assert.ok(result.output.includes('Submission 555 is still in certification'))
  assert.ok(other.seen.slice(3).every(call => call.method === 'GET'))

  const same = await busy('0.2.19')
  t.after(same.close)
  result = await run('microsoft-store.ps1', args(same.url), { ...storeEnv(same.url), GITHUB_STEP_SUMMARY: join(scratch(t), 's.md') })
  assert.equal(result.code, 0, result.output)
  assert.ok(result.output.includes('already in certification'))
})

test('Microsoft Store: reports a refusal and a listing that was never submitted by hand', async t => {
  const answers = versions => stub(call => ({
    ...signIn, ...served,
    [`GET ${product}/status`]: ok({ isReady: true, ongoingSubmissionId: '' }),
    [`GET ${product}/packages`]: ok({ packages: versions.map(version => listing(version, site(call))) }),
    [`PUT ${product}/packages`]: { body: { isSuccess: false, responseData: {},
      errors: [{ code: 'badrequest', message: 'The installer address is not reachable', target: 'packages' }] } },
  })[`${call.method} ${call.path}`])
  const args = url => ['-Version', '0.2.19', '-PollSeconds', '0', '-Api', url, '-Login', url, '-Site', url]

  const refused = await answers(['0.2.18'])
  t.after(refused.close)
  let result = await run('microsoft-store.ps1', args(refused.url), storeEnv(refused.url))
  assert.notEqual(result.code, 0)
  assert.ok(result.output.includes('The installer address is not reachable'))
  assert.ok(!refused.calls().includes(`POST ${product}/submit`))

  const empty = await answers([])
  t.after(empty.close)
  result = await run('microsoft-store.ps1', args(empty.url), storeEnv(empty.url))
  assert.notEqual(result.code, 0)
  assert.ok(result.output.includes('first submission by hand'))

  result = await run('microsoft-store.ps1', args(empty.url), { ...storeEnv(empty.url), MSSTORE_SELLER_ID: '' })
  assert.notEqual(result.code, 0)
  assert.ok(result.output.includes('Set MSSTORE_SELLER_ID'))

  // Outside a job that may ask GitHub for its identity there is nothing to sign in with.
  const before = empty.seen.length
  result = await run('microsoft-store.ps1', args(empty.url), { ...storeEnv(empty.url), ACTIONS_ID_TOKEN_REQUEST_TOKEN: '' })
  assert.notEqual(result.code, 0)
  assert.ok(result.output.includes('id-token: write'))
  assert.equal(empty.seen.length, before)
})

// The Store refuses an address that redirects, which every GitHub release download does.
test('Microsoft Store: signs in nowhere while the website does not serve the installer itself', async t => {
  for (const reply of [missing, { status: 302 }]) {
    const store = await stub(call => call.method === 'HEAD' ? reply : undefined)
    t.after(store.close)
    const result = await run('microsoft-store.ps1',
      ['-Version', '0.2.19', '-PollSeconds', '0', '-Api', store.url, '-Login', store.url, '-Site', store.url], storeEnv(store.url))
    assert.notEqual(result.code, 0)
    assert.ok(result.output.includes('does not serve'), result.output)
    assert.deepEqual(store.calls(), [`HEAD ${hosted('0.2.19')}`])
  }
})

// What the release puts on the website, built in a scratch repository.
test('website: a publish is one commit that carries the newest installers, byte for byte', async t => {
  const folder = scratch(t)
  const [origin, pages, dist, installer] = ['origin.git', 'pages', 'dist', 'setup.exe'].map(name => join(folder, name))
  // The release runs on Windows, where git rewrites line endings unless a file is binary.
  const who = { GIT_AUTHOR_NAME: 'test', GIT_AUTHOR_EMAIL: 'test@example.com', GIT_COMMITTER_NAME: 'test', GIT_COMMITTER_EMAIL: 'test@example.com',
    GIT_CONFIG_COUNT: '1', GIT_CONFIG_KEY_0: 'core.autocrlf', GIT_CONFIG_VALUE_0: 'true' }
  const git = (cwd, ...args) => execFileSync('git', args,
    { cwd, encoding: 'utf8', env: { ...process.env, ...who }, stdio: ['ignore', 'pipe', 'pipe'] }).trim()
  const file = 'locker-desktop-windows-x86_64.exe'
  // An installer is binary and may hold line endings that git must not touch.
  const bytes = version => Buffer.concat([Buffer.from([77, 90, 0, 13, 10, 0, 10]), Buffer.from(`installer ${version}\r\n`)])

  git(folder, 'init', '-q', '--bare', origin)
  git(folder, 'init', '-q', pages)
  writeFileSync(join(pages, 'index.html'), 'the site before\n')
  writeFileSync(join(pages, 'gone.html'), 'a page the new site no longer has\n')
  for (const version of ['0.2.9', '0.2.10', '0.2.16', '0.2.17', '0.2.18']) {
    mkdirSync(join(pages, 'download', `v${version}`), { recursive: true })
    writeFileSync(join(pages, 'download', `v${version}`, file), bytes(version))
  }
  writeFileSync(join(pages, 'download', 'v0.2.18', 'notes.txt'), 'not an installer\n')
  git(pages, 'add', '-A')
  git(pages, 'commit', '-q', '-m', 'Earlier site')
  const before = git(pages, 'rev-parse', 'HEAD')
  git(pages, 'push', '-q', origin, 'HEAD:refs/heads/gh-pages')
  mkdirSync(dist)
  writeFileSync(join(dist, 'index.html'), 'the new site\n')
  writeFileSync(join(dist, 'CNAME'), 'locker.wiki\n')
  writeFileSync(installer, bytes('0.2.19'))

  const result = await run('site-commit.ps1',
    ['-Site', pages, '-Dist', dist, '-Version', '0.2.19', '-Installer', installer, '-Keep', '3'], who)
  assert.equal(result.code, 0, result.output)
  const commit = result.output.trim().split(/\s+/).at(-1)
  assert.match(commit, /^[0-9a-f]{40,64}$/)
  // No parent: the earlier commit, and every installer it alone held, is left behind.
  assert.equal(git(pages, 'rev-list', '--count', commit), '1')
  assert.deepEqual(git(pages, 'ls-tree', '-r', '--name-only', commit).split('\n'), ['CNAME',
    `download/v0.2.17/${file}`, `download/v0.2.18/${file}`, `download/v0.2.19/${file}`, 'index.html'])
  assert.equal(git(pages, 'show', `${commit}:index.html`), 'the new site')
  for (const version of ['0.2.17', '0.2.18', '0.2.19']) {
    assert.deepEqual(execFileSync('git', ['cat-file', 'blob', `${commit}:download/v${version}/${file}`], { cwd: pages }), bytes(version))
  }
  // The script moved no branch. The release pushes with a lease on the commit it started from.
  assert.equal(git(pages, 'rev-parse', 'HEAD'), before)
  const push = (from, to) => git(pages, 'push', '-q', `--force-with-lease=refs/heads/gh-pages:${from}`, origin, `${to}:refs/heads/gh-pages`)
  push(before, commit)
  assert.equal(git(origin, 'rev-parse', 'refs/heads/gh-pages'), commit)
  // A second publish that started from the same commit is refused.
  assert.throws(() => push(before, before))
  assert.equal(git(origin, 'rev-parse', 'refs/heads/gh-pages'), commit)

  // A website build that already has a download folder would be overwritten, so it is refused.
  mkdirSync(join(dist, 'download'))
  const clash = await run('site-commit.ps1', ['-Site', pages, '-Dist', dist, '-Version', '0.2.20', '-Installer', installer], who)
  assert.notEqual(clash.code, 0)
  assert.ok(clash.output.includes('already has a download folder'))
})

test('Google Play: signs in with the service account, uploads the bundle and releases it to a track', async t => {
  const folder = scratch(t)
  const bundle = join(folder, 'app-release.aab')
  writeFileSync(bundle, Buffer.from([80, 75, 3, 4, 0, 255, 1, 2]))
  const { publicKey, privateKey } = generateKeyPairSync('rsa', { modulusLength: 2048 })
  const app = '/androidpublisher/v3/applications/wiki.locker.remote'
  let claims
  const play = await stub(call => {
    if (`${call.method} ${call.path}` === 'POST /token') {
      const [header, payload, signature] = call.form.assertion.split('.')
      const valid = createVerify('RSA-SHA256').update(`${header}.${payload}`).verify(publicKey, signature, 'base64url')
      claims = JSON.parse(Buffer.from(payload, 'base64url'))
      return valid && call.form.grant_type === 'urn:ietf:params:oauth:grant-type:jwt-bearer' ?
        { body: { access_token: 'play-token' } } : { status: 401, body: { error: 'invalid_grant' } }
    }
    return ({
      [`POST ${app}/edits`]: { body: { id: 'edit1' } },
      [`POST /upload${app}/edits/edit1/bundles?uploadType=media`]: { body: { versionCode: 201801 } },
      [`PUT ${app}/edits/edit1/tracks/internal`]: { body: {} },
      [`POST ${app}/edits/edit1:commit`]: { body: { id: 'edit1' } },
    })[`${call.method} ${call.path}`]
  })
  t.after(play.close)
  const account = { type: 'service_account', client_email: 'release@locker.test', token_uri: `${play.url}/token`,
    private_key: privateKey.export({ type: 'pkcs8', format: 'pem' }) }
  const result = await run('play.ps1', ['-Bundle', bundle, '-Status', 'draft', '-Api', play.url],
    { PLAY_SERVICE_ACCOUNT_JSON: JSON.stringify(account), GITHUB_STEP_SUMMARY: join(folder, 'summary.md') })
  assert.equal(result.code, 0, result.output)
  assert.deepEqual(play.calls(), ['POST /token', `POST ${app}/edits`,
    `POST /upload${app}/edits/edit1/bundles?uploadType=media`, `PUT ${app}/edits/edit1/tracks/internal`,
    `POST ${app}/edits/edit1:commit`])
  assert.equal(claims.iss, 'release@locker.test')
  assert.equal(claims.scope, 'https://www.googleapis.com/auth/androidpublisher')
  assert.equal(claims.aud, `${play.url}/token`)
  assert.ok(claims.exp > claims.iat && claims.exp - claims.iat <= 3600)
  for (const call of play.seen.slice(1)) assert.equal(call.headers.authorization, 'Bearer play-token')
  assert.deepEqual(play.seen[2].raw, readFileSync(bundle))
  assert.equal(play.seen[2].headers['content-type'], 'application/octet-stream')
  assert.deepEqual(play.seen[3].json, { track: 'internal', releases: [{ versionCodes: ['201801'], status: 'draft' }] })
  assert.ok(!result.output.includes('PRIVATE KEY'))

  // A refused upload stops before anything is released.
  const closed = await stub(call => call.path === '/token' ? { body: { access_token: 'play-token' } } :
    call.path === `${app}/edits` ? { body: { id: 'edit1' } } :
    { status: 403, body: { error: { message: 'The caller does not have permission' } } })
  t.after(closed.close)
  const refused = await run('play.ps1', ['-Bundle', bundle, '-Api', closed.url],
    { PLAY_SERVICE_ACCOUNT_JSON: JSON.stringify({ ...account, token_uri: `${closed.url}/token` }) })
  assert.notEqual(refused.code, 0)
  assert.ok(refused.output.includes('The caller does not have permission'))
  assert.ok(!closed.calls().some(line => line.includes(':commit') || line.startsWith('PUT')))
})
