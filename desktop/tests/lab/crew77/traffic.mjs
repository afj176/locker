// Run against the private crew77 fixture during upgrade_lab. No HTTP retries.
import http from 'node:http';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';

const seconds=Number(process.argv[2] || 90);
if (!Number.isInteger(seconds) || seconds < 1 || seconds > 900 || !process.env.LOCKER_FLEET_IDENTITY)
  throw Error('Set LOCKER_FLEET_IDENTITY to the crew77 operator file and choose 1–900 seconds.');
const file=fileURLToPath(new URL('locker.toml',import.meta.url));
const forward=spawn(process.env.LOCKER_TEST_CLI||'locker',['fleet','forward','-f',file],
  {windowsHide:true,stdio:['ignore','pipe','inherit']});
let pending=0;
const counts={}, times=[], failures=[];
async function sample(){
  const start=performance.now();
  pending++;
  try {
    const node=await new Promise((resolve,reject)=>{
      http.get('http://127.0.0.1:28799/',{agent:false,signal:AbortSignal.timeout(3000)},res=>{
        let body='';
        res.on('data',chunk=>{body+=chunk});
        res.on('error',reject);
        res.on('end',()=>{
          const match=/^crew77 (atlas|birch|cedar)$/.exec(body.trim());
          if (res.statusCode!==200 || !match) return reject(Error('Unexpected service or HTTP status'));
          resolve(match[1]);
        });
      }).on('error',reject);
    });
    times.push(performance.now()-start);
    counts[node]=(counts[node]||0)+1;
  } catch(e) {
    failures.push(e.message);
  } finally {
    pending--;
  }
}
try {
  await Promise.race([once(forward.stdout,'data'),once(forward,'exit').then(()=>{throw Error('Forwarder stopped')})]);
  await sample();
  if (!times.length) throw Error(failures[0]);
  console.log('crew77 ready · sampling for '+seconds+' s');
  const end=performance.now()+seconds*1000;
  while (performance.now()<end) {
    if(pending<8) void sample();
    await delay(50);
  }
  while (pending) await delay(50);
  times.sort((a,b)=>a-b);
  console.log(JSON.stringify({success:times.length,counts,failed:failures.length,errors:failures.slice(-5),
    p95_ms:Math.round(times[Math.ceil(times.length*0.95)-1]),max_ms:Math.round(times.at(-1))}));
  if(failures.length) process.exitCode=1;
} finally {
  forward.kill();
}
