import test from 'node:test'
import assert from 'node:assert/strict'
import {randomBytes} from 'node:crypto'
import {existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs'
import {tmpdir} from 'node:os'
import {dirname, join} from 'node:path'
import {files, transfer} from './handoff.mjs'

for (const [kind, count] of [['mac',4], ['installers',19], ['cloud',28]]) {
  test('authenticated '+kind+' handoff', t => {
    const root = mkdtempSync(join(tmpdir(), 'locker handoff '))
    t.after(() => rmSync(root, {recursive:true, force:true}))
    const env = {HANDOFF_KEY:randomBytes(32).toString('hex'), GITHUB_RUN_ID:'123',
      GITHUB_SHA:'a'.repeat(40), VERSION:'0.2.16'}
    const names = files(kind, env.VERSION)
    assert.equal(names.length, count)
    for (const cpu of ['x86_64','aarch64']) {
      const name = (kind === 'installers' ? 'desktop-dist/' : '')+'locker-desktop-macos-'+cpu
      for (const suffix of ['.run','.pkg']) {
        assert.ok(names.includes(name+suffix))
        if (kind === 'cloud') assert.ok(names.includes(name+suffix+'.sig'))
      }
      const linux = (kind === 'installers' ? 'desktop-dist/' : '')+'locker-desktop-linux-'+cpu
      for (const suffix of ['.run','.deb','.rpm']) {
        assert.equal(names.includes(linux+suffix), kind !== 'mac')
        if (kind === 'cloud') assert.ok(names.includes(linux+suffix+'.sig'))
      }
    }
    const src = join(root,'source'), sealed = join(root,'sealed'), dest = join(root,'dest')
    for (const name of [...names,'unrelated']) {
      const file = join(src,name)
      mkdirSync(dirname(file), {recursive:true})
      writeFileSync(file,randomBytes(50))
    }
    assert.throws(() => transfer('seal',kind,src,sealed,{...env,HANDOFF_KEY:''}))
    transfer('seal',kind,src,sealed,env)
    assert.ok(!existsSync(join(sealed,'unrelated.gcm')))
    for (const other of [{GITHUB_RUN_ID:'124'},{GITHUB_SHA:'b'.repeat(40)},
      {HANDOFF_KEY:randomBytes(32).toString('hex')},{VERSION:'0.2.17'}]) {
      assert.throws(() => transfer('open',kind,sealed,dest,{...env,...other}))
    }
    const last = join(sealed,names.at(-1)+'.gcm')
    const good = readFileSync(last)
    for (const invalid of [good.subarray(0,10),readFileSync(join(sealed,names[0]+'.gcm')),
        Buffer.concat([good.subarray(0,-1),Buffer.of(good.at(-1)^1)])]) {
      writeFileSync(last,invalid)
      assert.throws(() => transfer('open',kind,sealed,dest,env))
      assert.ok(!existsSync(dest))
    }
    writeFileSync(last,good)
    transfer('open',kind,sealed,dest,env)
    for (const name of names) assert.deepEqual(readFileSync(join(dest,name)),readFileSync(join(src,name)))
    assert.throws(() => transfer('open',kind,sealed,dest,env))
  })
}
