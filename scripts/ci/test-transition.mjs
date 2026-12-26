// Generate fixtures in memory. Only public keys, signatures and inert files leave this process.
import {constants, createHash, generateKeyPairSync, sign} from 'node:crypto'
import {mkdtempSync, writeFileSync, mkdirSync, rmSync} from 'node:fs'
import {tmpdir} from 'node:os'
import {join,dirname} from 'node:path'
import {execFileSync} from 'node:child_process'

const key=()=>generateKeyPairSync('rsa',{modulusLength:3072})
const legacy=key(), cloud=key(), foreign=key()
const der=k=>k.publicKey.export({type:'pkcs1',format:'der'})
const root=mkdtempSync(join(tmpdir(),'locker-transition-'))
const save=(p,data)=>{
  const path=join(root,p)
  mkdirSync(dirname(path),{recursive:true})
  writeFileSync(path,data)
}
const signature=(k,bytes)=>sign('sha256',Buffer.from(bytes),{
  key:k.privateKey,padding:constants.RSA_PKCS1_PSS_PADDING,saltLength:32
})
const info=data=>({size:data.length,sha256:createHash('sha256').update(data).digest('hex')})
function envelope(key, version, files={}, expires=100, product='locker-desktop-v1') {
  const payload=Buffer.from(JSON.stringify({product,version,files,expires}))
  return JSON.stringify({payload:payload.toString('base64'),signature:signature(key,payload).toString('base64')})
}
try {
  save('legacy.der',der(legacy))
  save('policy.json',JSON.stringify({bridge:'0.2.15',public_der:der(cloud).toString('base64')}))
  for (const [k,v,data] of [[legacy,'0.2.14','prior'],[legacy,'0.2.15','bridge'],[cloud,'0.3.1','latest']]) {
    const files={}, path='download/v'+v+'/'
    for(const arch of ['x86_64','aarch64']){
      const name='locker-node-'+v+'-linux-'+arch+'.tgz'
      files[name]=info(v)
      save(path+name,v)
      save(path+name+'.sig',signature(k,v))
    }
    for(const suffix of ['windows-x86_64.exe','linux-x86_64.run','linux-aarch64.run','macos-x86_64.run','macos-aarch64.run']){
      const name='locker-desktop-'+suffix
      if (k === cloud && suffix.startsWith('macos-')) files[name.replace('.run','.pkg')]=info('installer')
      files[name]=info(data)
      save(path+name,data)
    }
    const name=k===legacy?'locker-desktop-release.json':'locker-desktop-v2.json'
    const manifest=envelope(k,v,files,v==='0.2.14'?1:100)
    save(path+name,manifest)
    if(data!=='prior') save('latest/download/'+name,manifest)
  }
  save('latest/download/locker-release.json',envelope(legacy,'0.2.2',{},100,'locker-stable-v1'))
  save('cloud-cli.json',envelope(cloud,'0.3.1',{},100,'locker-stable-v1'))
  save('foreign.json',envelope(foreign,'0.3.1'))
  save('cloud-past.json',envelope(cloud,'0.2.15'))
  save('legacy-future.json',envelope(legacy,'0.3.1'))
  save('pre-bridge.json',envelope(legacy,'0.2.14'))
  save('expired.json',envelope(cloud,'0.3.1',10))
  execFileSync('cargo',['test','--locked','-p','locker','--bin','locker','release::feed::tests::two_step_migration','--','--ignored','--exact'],{stdio:'inherit',env:{...process.env,LOCKER_TEST_FEED:root}})
} finally {
  rmSync(root,{recursive:true,force:true})
}
