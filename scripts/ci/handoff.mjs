// Private manual rehearsals only. Release signing keys are never used for transport.
import {createCipheriv, createDecipheriv, randomBytes} from 'node:crypto'
import {lstatSync, mkdirSync, readFileSync, writeFileSync} from 'node:fs'
import {dirname, join} from 'node:path'
import {pathToFileURL} from 'node:url'

export function files(kind, version) {
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw Error('Missing release version')
  const cpus = ['x86_64', 'aarch64']
  const installers = ['locker-desktop-windows-x86_64.exe',
    ...cpus.flatMap(cpu => ['linux', 'macos'].map(os => 'locker-desktop-'+os+'-'+cpu+'.run'))]
  if (kind === 'mac') return cpus.flatMap(cpu => [
    cpu+'/locker', ...['MacOS/locker-desktop', 'Info.plist', 'Resources/Locker.icns',
      'Resources/Licenses.txt', '_CodeSignature/CodeResources', 'CodeResources']
      .map(path => cpu+'/Locker Desktop.app/Contents/'+path)])
  if (kind === 'installers') return [
    ...installers.map(name => 'desktop-dist/'+name), 'desktop-stage/locker-desktop.exe',
    'x86_64-pc-windows-msvc/release/locker.exe', 'package/x86_64/windows.tgz',
    ...cpus.flatMap(cpu => ['package/'+cpu+'/linux.tgz', 'dist/locker-linux-'+cpu+'.run']),
    'desktop-licenses.txt']
  if (kind === 'cloud') return [
    'locker-desktop-v2.json', 'SHA256SUMS-desktop',
    ...[...installers, ...cpus.map(cpu => 'locker-node-'+version+'-linux-'+cpu+'.tgz')]
      .flatMap(name => [name, name+'.sig'])]
  throw Error('Unknown handoff')
}

function seal(key, aad, bytes) {
  const nonce = randomBytes(12)
  const cipher = createCipheriv('aes-256-gcm', key, nonce)
  cipher.setAAD(aad)
  return Buffer.concat([nonce, cipher.update(bytes), cipher.final(), cipher.getAuthTag()])
}

function open(key, aad, bytes) {
  if (bytes.length <= 28) throw Error('Truncated handoff')
  const cipher = createDecipheriv('aes-256-gcm', key, bytes.subarray(0,12), {authTagLength:16})
  cipher.setAAD(aad)
  cipher.setAuthTag(bytes.subarray(-16))
  return Buffer.concat([cipher.update(bytes.subarray(12,-16)), cipher.final()])
}

export function transfer(mode, kind, src, dest, env) {
  const {HANDOFF_KEY, GITHUB_RUN_ID, GITHUB_SHA, VERSION} = env
  if (!/^[a-f0-9]{64}$/.test(HANDOFF_KEY) || !/^\d+$/.test(GITHUB_RUN_ID) ||
      !/^[a-f0-9]{40}$/.test(GITHUB_SHA) || !['seal','open'].includes(mode)) {
    throw Error('Missing or invalid protected handoff configuration')
  }
  const names = files(kind, VERSION)
  const key = Buffer.from(HANDOFF_KEY, 'hex')
  // Read only the expected files. Never use a path supplied by an archive.
  const checked = names.map(name => {
    const path = join(src, mode === 'seal' ? name : name+'.gcm')
    if (!lstatSync(path).isFile()) throw Error('Unexpected file type')
    const data = readFileSync(path)
    if (!data.length) throw Error('Empty handoff file')
    const aad = Buffer.from(JSON.stringify(['afj176/locker', GITHUB_RUN_ID, GITHUB_SHA, VERSION, kind, name]))
    return [name, mode === 'seal' ? seal(key, aad, data) : open(key, aad, data)]
  })
  // No plaintext on disk until the entire set has authenticated.
  mkdirSync(dest, {mode:0o700})
  for (const [name, data] of checked) {
    const path = join(dest, mode === 'seal' ? name+'.gcm' : name)
    mkdirSync(dirname(path), {recursive:true, mode:0o700})
    writeFileSync(path, data, {flag:'wx', mode:0o600})
  }
  console.log('Completed', mode, 'for', names.length, kind, 'files')
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [mode, kind, src, dest] = process.argv.slice(2)
  transfer(mode, kind, src, dest, process.env)
}
