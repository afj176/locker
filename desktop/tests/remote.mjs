import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';

const script=readFileSync(new URL('../ui/remote.js',import.meta.url),'utf8');
const traffic=readFileSync(new URL('../ui/traffic.js',import.meta.url),'utf8');
const storage=readFileSync(new URL('../ui/storage.js',import.meta.url),'utf8');
const runtime=readFileSync(new URL('../ui/runtime.js',import.meta.url),'utf8');
const provision=readFileSync(new URL('../ui/provision.js',import.meta.url),'utf8');
const app=readFileSync(new URL('../ui/app.js',import.meta.url),'utf8');
function harness(){
  const globals={stateColor:()=>'',dialog:(...args)=>{globals.review=args}};
  runInNewContext(app.slice(0,app.indexOf('function icons()'))+script+provision+runtime+storage+traffic+
    '\nglobalThis.state=remote;',globals);
  globals.state.list={profiles:[{name:'sample',kind:'fleet',fingerprint:'abc'}]};
  globals.state.index=0;
  globals.state.data={
    pending:false, services:[
      {name:'web',replicas:2,ready:2,image:'sample'},
      {name:'db',replicas:1,ready:1,stateful:true,image:'image'},
      {name:'api',replicas:2,ready:1,autoscale:{min:1,max:4},image:'api'}
    ],
    tasks:[{node:'a',service:'web',number:1,step:'promoted',ready:true},
      {node:'a',service:'web',number:2,step:'checking',ready:false}]
  };
  return globals;
}

test('scale is restricted to manual stateless workloads and disabled on stale reads',()=>{
  const h=harness();
  const html=h.remoteServices(h.state.data);
  assert.equal(html.match(/data-act="scale"/g).length,1);
  assert.match(html,/a ×2/);
  assert.match(html,/Single writer/);
  assert.match(html,/Auto 1–4/);
  h.state.stale=true;
  assert.match(h.remoteServices(h.state.data),/data-act="scale"[^>]*disabled/);
});

test('placement review shows both counts and removal, pins approval to the review',()=>{
  const h=harness();
  const plan={revision_id:18,project:'sample',revision:7,services:{web:{replicas:1}},changed:true,
    membership:{},replicas:[],removed:[{service:'web',number:2,action:'remove',node:'a'}]};
  h.reviewRemote(plan);
  assert.match(h.review[1],/web 2 → 1/);
  assert.match(h.review[1],/Remove · web-2/);
  assert.equal(h.review[2],'submitfleet');
  assert.equal(h.state.intent.revision,18);
  assert.equal(h.state.intent.index,0);
  h.reviewRemote({...plan,removed:[],changed:false});
  assert.equal(h.review[2],null);
});

test('render remote labels as text and gate rollback on leader eligibility',()=>{
  const h=harness();
  const host={instances:[{name:'app',project:'first',image:'<script>',state:'running',tasks:'<svg>'}],projects:[]};
  assert.doesNotMatch(h.remoteHost(host),/<script>|<svg>/);
  const d={...h.state.data,phase:'rolling',pending:true,promoted:1};
  assert.doesNotMatch(h.remoteRollout(d),/data-act="cancelrollout"/);
  assert.match(h.remoteRollout({...d,cancel:true}),/data-act="cancelrollout"/);
  h.state.stale=true;
  assert.match(h.remoteRollout({...d,cancel:true}),/data-act="cancelrollout"[^>]*disabled/);
});

test('show a replica target only while ready and connected',()=>{
  const h=harness();
  h.state.data.tasks[1].ready=false;
  let list=h.remoteServices(h.state.data);
  assert.match(list,/data-act="watch" data-index="0" >/);
  assert.match(list,/data-act="watch" data-index="1" disabled/);
  h.state.stale=true;
  list=h.remoteServices(h.state.data);
  assert.equal(list.match(/data-act="watch"[^>]*disabled/g).length,2);
});

test('membership control preserves the minimum three nodes and rejects stale edits',()=>{
  const h=harness(), d=h.state.data;
  d.nodes=['a','b','c'].map(name=>({name,address:'127.0.0.1:7441',role:'voter',online:true}));
  h.remoteDetails('nodeinfo',0);
  assert.equal(h.review[2],null);
  d.nodes.push({...d.nodes[0],name:'d'});
  h.remoteDetails('nodeinfo',3);
  assert.equal(h.review[2],'reviewremove');
  assert.equal(h.state.intent.instance,'d');
  d.pending=true;
  h.remoteDetails('nodeinfo',3);
  assert.equal(h.review[2],null);
  assert.match(h.remoteNodes(d),/data-act="newnode"[^>]*disabled/);
});

test('machine preview escapes remote text and withholds apply for blocked changes',()=>{
  const h=harness();
  const plan={project:'sample',revision_id:41,changes:[{action:'replace',service:'<script>',replicas:1,reasons:['<danger>']}],blockers:['<busy>']};
  h.reviewMachine(plan);
  assert.equal(h.review[2],null);
  assert.doesNotMatch(h.review[1],/<script>|<danger>|<busy>/);
  h.reviewMachine({...plan,blockers:[]});
  assert.equal(h.review[2],'submithost');
  assert.equal(h.state.intent.revision,41);
});

test('a runtime preview escapes SSH labels and blocks unsafe updates',()=>{
  const h=harness();
  const plan={targets:[{alias:'<test>',name:'atlas',cpu:'aarch64',installed:'0.2.9',previous:'0.2.8',state:'legacy',boot:'off',upgrade:true}],
    release:'0.2.10',update:true,rollback:true,block:'Need <another> voter'};
  h.runtimeDialog(0,plan);
  assert.equal(h.review[2],null);
  assert.doesNotMatch(h.review[1],/<test>|<another>/);
  assert.match(h.review[1],/data-choice="rollback" disabled/);
  assert.match(h.review[1],/data-choice="daily" disabled/);
  h.runtimeDialog(0,{...plan,block:null});
  assert.equal(h.review[2],'enginechoice');
  assert.match(h.review[1],/0.2.9 → 0.2.10/);
  assert.match(h.runtimeRows(plan,'rollback'),/0.2.9 → 0.2.8/);
});

test('a clean host offers installation and explains unavailable startup',()=>{
  const h=harness();
  h.state.list.profiles=[{name:'edge',kind:'host'}];
  h.runtimeDialog(0,{update:true,release:'0.2.10',targets:[
    {name:'edge',alias:'edge',state:'host',boot:'unavailable',installed:'none',upgrade:true}
  ]});
  assert.equal(h.review[3],'Install Locker');
  assert.match(h.review[1],/lingering/);
  assert.match(h.review[1],/data-choice="boot" disabled/);
  assert.match(h.remoteList(),/data-act="runtime"/);
});

test('recovery controls show owner progress and lock stale machines',()=>{
  const h=harness();
  const storage={health:'healthy',volumes:{data:{version:4,warm_standbys:['b'],logical_bytes:512,snapshots:1,vault:1}},
    target_owners:['a','b'],scrub_request:5,nodes:{a:{status:'ok',metrics:{scrubbed_through:5}},b:{status:'checking'}}};
  const html=h.remoteStorage({storage});
  assert.match(html,/Checked 1 \/ 2 owners/);
  assert.match(html,/data-act="openvolume"/);
  h.state.stale=true;
  assert.match(h.remoteStorage({storage}),/data-act="checkowners"[^>]*disabled/);
  assert.match(h.remoteHost({instances:[],projects:[],volume_rows:[{name:'data',project:'app'}]}),/data-act="openvolume"[^>]*disabled/);
  delete storage.volumes.data.vault;
  assert.doesNotMatch(h.remoteStorage({storage}),/data-act="openvolume"/);
});

test('live restore is split from stopping and only selected snapshots are exported',()=>{
  const h=harness();
  const plan={name:'data',project:'app',active:true,keep:3,current:{version:'8',bytes:12},limit:1024,
    snapshots:[{version:'7',bytes:12}],backups:[{id:'abc',bytes:22,time:100}],schedule:{seconds:3600,result:'<b>offline</b>'}};
  const m={plan};
  h.storageHistory(m,'snapshots');
  assert.match(h.review[1],/Every hour/);
  assert.match(h.review[1],/&lt;b&gt;offline/);
  h.recoveryPoint(m,0);
  assert.equal(m.point,'s-7');
  assert.match(h.review[1],/Back up snapshot/);
  assert.match(h.review[1],/data-choice="stop"/);
  assert.doesNotMatch(h.review[1],/data-choice="restore"/);
  plan.active=false;
  h.storageHistory(m,'backups');
  h.recoveryPoint(m,0);
  assert.equal(m.point,'b-abc');
  assert.doesNotMatch(h.review[1],/Back up snapshot/);
  assert.match(h.review[1],/data-choice="restore"/);
  plan.limit=1;
  h.recoveryPoint(m,0);
  assert.match(h.review[1],/data-choice="restore" disabled/);
});

test('traffic previews include host, split, rate and listener changes',()=>{
  const h=harness();
  const a={host:'api.localhost',path:'/',service:'blue',canary:'green',canary_percent:0};
  const ingress={http:'127.0.0.1:9000',tls:'local',routes:[a]};
  const before={balance:'adaptive',ingress};
  const after={balance:'round_robin',ingress:{...ingress,http:'127.0.0.1:9001',routes:[{...a,canary_percent:25,rate_per_second:3}]}};
  const diff=h.trafficDiff({traffic_before:before,traffic_after:after});
  for(const text of ['api.localhost','green · 25%','Burst 3','127.0.0.1:9001','Restart gateways','Round robin'])assert.ok(diff.includes(text),text);
  assert.equal(h.trafficDiff({traffic_before:before,traffic_after:before}),'');
});
test('traffic edits fail closed while a disconnected gateway can still be stopped',()=>{
  const h=harness();
  const d={traffic:{controls:1,balance:'adaptive',ingress:{http:'127.0.0.1:8080',tls:'local',
    routes:[{host:'example.test',path:'/',service:'blue'}]}},local_gateway:{live:true,ready:true}};
  assert.match(h.remoteTraffic(d),/Listening here/);
  h.state.stale=true;
  const html=h.remoteTraffic(d);
  assert.match(html,/data-act="editroute"[^>]*disabled/);
  assert.match(html,/data-choice="stop">Stop here/);
  assert.doesNotMatch(html,/Rotate TLS/);
});

test('the connection list retains a local stop control without a cluster read',()=>{
  const h=harness();
  assert.doesNotMatch(h.remoteList(),/offgateway/);
  h.state.list.profiles[0].listening=true;
  h.state.data=null;
  h.state.stale=true;
  assert.match(h.remoteList(),/data-act="offgateway" data-index="0"/);
});

test('global services show per-node placement and have no scale control',()=>{
  const h=harness(), d=h.state.data;
  d.services[0].global=true;
  d.tasks[1].node='b';
  const html=h.remoteServices(d);
  assert.match(html, /Global/);
  assert.match(html, /a, b/);
  d.services[0].replicas=0;
  d.services[0].ready=0;
  d.tasks=[];
  assert.match(h.remoteServices(d), /No matches/);
  assert.doesNotMatch(html, /data-act="scale"/);
});
