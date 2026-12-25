import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';

const script=readFileSync(new URL('../ui/remote.js',import.meta.url),'utf8');
const app=readFileSync(new URL('../ui/app.js',import.meta.url),'utf8');
function harness(){
  const globals={stateColor:()=>'',dialog:(...args)=>{globals.review=args}};
  runInNewContext(app.slice(0,app.indexOf('function icons()'))+script+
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
