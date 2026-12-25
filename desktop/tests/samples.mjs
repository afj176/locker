import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {runInNewContext} from 'node:vm';

const api = {};
runInNewContext(readFileSync(new URL('../ui/samples.js',import.meta.url),'utf8'),api);
const {sampleUsage,projectSeries,logRow,logMatcher} = api;
const app = {pid:4,tools:'a',name:'web',cpu_us:100,tasks:3,memory_bytes:120,volumes:[]};
const line = text=>logRow(1000,'10:04:10',app,text);

test('per-core CPU, replica totals and missing readings',()=>{
  const history = new Map();
  const worker = {...app,name:'db',tools:'b',memory_bytes:null};
  for (const row of [app,worker]) {
    sampleUsage(history,1000,undefined,2000,row);
    sampleUsage(history,3000,1000,2000,{...row,cpu_us:3000100},row);
  }
  const points = projectSeries(history,[app,worker],3000,60000);
  assert.equal(points[0].cpu,null);
  assert.equal(points[1].cpu,300);
  assert.equal(points[1].memory,null);
  assert.equal(points[1].tasks,6);
  assert.equal(projectSeries(history,[app],3000,60000)[1].memory,120);
});

test('gaps, bounded history and launch changes even with reused PIDs',()=>{
  const history = new Map();
  for (let i=1;i<=600;i++) sampleUsage(history,i*1000,(i-1)*1000,1000,app,app);
  assert.equal(history.get('web').length,301);
  assert.equal(projectSeries(history,[app],600000,60000).length,61);
  sampleUsage(history,620000,600000,1000,app,app);
  assert.equal(history.get('web').at(-1).gap,true);
  sampleUsage(history,621000,620000,1000,{...app,tools:'c'},app);
  assert.equal(history.get('web').length,1);
  assert.equal(history.get('web')[0].cpu,null);
  sampleUsage(history,622000,621000,1000,{...app,pid:null},app);
  assert.equal(history.size,0);
});

test('classify structured, HTTP and plain logs even with malformed fields',()=>{
  assert.equal(line('{"severity":"FATAL","msg":"db"}').kind,'error');
  assert.equal(line('GET / HTTP/1.1" 404 0').kind,'warn');
  assert.equal(line('{"status":503}').kind,'error');
  assert.equal(line('DEBUG worker').kind,'debug');
  assert.equal(line('{"level":{"toString":true},"status":{"toString":false}}').kind,'other');
  assert.equal(line('{bad json').kind,'other');
  assert.equal(line('a'.repeat(6000)).text.length,4097);
});

test('literal alternatives, case and nested scalar fields',()=>{
  const row = line('{"request":{"id":72},"host":"API","ready":false}');
  assert.ok(logMatcher('worker | request.id=72',false)(row));
  assert.ok(!logMatcher('request.id=7',false)(row));
  assert.ok(logMatcher('host=api',false)(row));
  assert.ok(!logMatcher('host=api',true)(row));
  assert.ok(logMatcher('ready=false',false)(row));
  assert.ok(!logMatcher('constructor=Object',false)(row));
  assert.ok(logMatcher('a.*',false)(line('a.*')));
  assert.ok(!logMatcher('a.*',false)(line('abc')));
  assert.equal(logMatcher(' | ',false),null);
});
