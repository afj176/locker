import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';

const script=readFileSync(new URL('../ui/setup.js',import.meta.url),'utf8');
function harness(state, replies=[]){
  const screen={innerHTML:''}, calls=[];
  const globals={page:'projects', generation:1, $:()=>screen,
    notice:text=>calls.push(['notice',text]), drawer:()=>calls.push(['drawer']),
    openProjects:(token,op)=>calls.push(['open',token,op]),
    request:async op=>{calls.push(['request',op]); return replies.shift()}};
  runInNewContext(script+'\nglobalThis.set=value=>{setup=value};globalThis.get=()=>setup;'+
    'globalThis.blocks=setupBlocks;globalThis.render=renderSetup;globalThis.finish=finishSetup;',globals);
  globals.set(state);
  return {globals, screen, calls};
}

test('each waiting state says what is left and offers one action',()=>{
  const expect={wsl:['Turn on WSL2 to finish','Turn on WSL2'],
    restart:['Restart Windows to finish','already restarted'],
    runtime:['One step left','Set up the runtime'], other:['Turn on WSL2 to finish','Turn on WSL2']};
  for (const [state,[title,action]] of Object.entries(expect)) {
    const {globals, screen}=harness(state);
    globals.render();
    assert.ok(screen.innerHTML.includes(`<h2>${title}</h2>`),state);
    assert.equal(screen.innerHTML.match(/data-act="finishsetup"/g).length,1,state);
    assert.ok(screen.innerHTML.includes(action),state);
    assert.ok(screen.innerHTML.includes('Remote machines and clusters work'),state);
  }
});

test('a pending runtime blocks local pages and leaves remotes alone',()=>{
  const {globals}=harness('wsl');
  assert.equal(globals.blocks(),true);
  globals.page='';
  assert.equal(globals.blocks(),true);
  globals.page='remotes';
  assert.equal(globals.blocks(),false);
  globals.set(null);
  globals.page='projects';
  assert.equal(globals.blocks(),false);
});

test('finishing reloads the app once the runtime is ready',async()=>{
  const {globals, calls}=harness('runtime',[{setup:null}]);
  await globals.finish(1);
  assert.equal(globals.get(),null);
  assert.deepEqual(calls,[['notice','Setting up the runtime…'],['request','finishsetup'],['open',1,'init']]);
});

test('a needed restart is shown instead of reloading',async()=>{
  const {globals, screen, calls}=harness('wsl',[{setup:'restart'}]);
  await globals.finish(1);
  assert.equal(globals.get(),'restart');
  assert.ok(screen.innerHTML.includes('Restart Windows to finish'));
  assert.ok(!calls.some(call=>call[0]==='open'));
});

test('a result for an older view changes the state but draws nothing',async()=>{
  const {globals, screen, calls}=harness('wsl',[{setup:'restart'}]);
  globals.generation=2;
  await globals.finish(1);
  assert.equal(screen.innerHTML,'');
  assert.ok(!calls.some(call=>call[0]==='drawer'));
});
