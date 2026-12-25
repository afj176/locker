'use strict';

const provisionOps = new Set(['setupfleet','createfleet','nodelist','confirmnodes','provision','newnode','reviewadd','reviewremove','choosehost','reviewhost','submithost','watch','stopwatch']);
const remoteField = (label,id,extra='') => `<label class="remote-input">${escapeHTML(label)}<input id="${id}" autocomplete="off" ${extra}></label>`;
const pairList = pairs => '<div class="remote-diff">'+pairs.map(([name,value])=>
  `<div class="item"><b>${escapeHTML(name)}</b><small>${escapeHTML(value)}</small></div>`).join('')+'</div>';

async function listNodes(index,directory){
  const data=await request('nodelist',{index,revision:remote.list.revision});
  const peers=Object.entries(data.peers).filter(([name])=>index!==remote.index ||
    !remote.data?.nodes.some(n=>n.name===name && n.online));
  remote.invite={index,peers,revision:data.revision_id};
  const saved=directory?remoteNote('Keep this private credential folder backed up · '+directory):'';
  dialog('Start nodes · '+remote.list.profiles[index].name,saved+(peers.length?
    '<p>Enter a trusted SSH alias for each Linux machine. Leave a field blank to skip it. Use the original machine when restarting a node.</p>'+
    '<div class="remote-diff">'+peers.map(([name,address],j)=>remoteField(name+' · '+address,'dest-'+j,'maxlength="128" placeholder="SSH alias"')).join('')+'</div>':
    remoteNote('Every listed node is online.')),peers.length?'confirmnodes':null,'Review destinations');
}
function reviewMachine(plan){
  const p=remoteProfile(), blocked=plan.blockers.length>0;
  remote.intent={index:remote.index,revision:plan.revision_id};
  const changes=plan.changes.map(c=>[cap(c.action)+' · '+c.service,
    [remoteCount(c.replicas,'replica'),...(c.reasons||[])].join(' · ')]);
  dialog('Deploy '+plan.project+' to '+p.name,remoteNote('Only this machine will change.')+pairList(changes)+
    plan.blockers.map(remoteNote).join('')+
    (plan.changes.some(c=>['replace','remove','scale'].includes(c.action))?
    remoteNote('Replaced or removed instances lose their writable layers. Named volumes stay on the machine.'):''),
    blocked?null:'submithost','Deploy project');
}
function stopWatch(){
  if(!remote.watch)return;
  remote.watch=null;
  resetTools();
  resetFilters();
  live=undefined;
  logged.clear();rows.length=0;historyByName.clear();
  lines.replaceChildren();
  expanded=paused=false;
  drawer();
}
async function refreshWatch(token){
  const watch=remote.watch;
  if (!watch || collapsed || paused) return;
  const args={index:remote.index,revision:remote.data.revision_id,...watch.args};
  try{
    const packet=await request('remotelogs',args);
    if(token!==generation || remote.watch!==watch)return;
    if(watch.session!=null && watch.session!==packet.revision_id)throw Error('Container restarted. Select it again.');
    watch.session=packet.revision_id;
    const row={...packet,name:watch.instance,ports:[],volumes:[],pid:packet.revision_id,tools:packet.shell?packet.revision_id:null};
    ingest({active:true,instances:[row],sample_ms:Date.now()});
    syncTools([row]);
    drawer();
  }catch(e){
    if(token!==generation || remote.watch!==watch)return;
    stopWatch();
    notice('Remote tools disconnected. '+e.message,true);
    operationError=true;
  }
}
function provisionAction(op,i,target){
  const d=remote.data, p=remoteProfile();
  if(op==='stopwatch')return stopWatch();
  if(op==='setupfleet')return perform('Checking cluster configuration…',async()=>{
    const data=await request('setupfleet');
    if(!data)return;
    remote.intent={revision:data.revision_id};
    dialog('Create '+data.project+'?',remoteNote('Locker will create a private operator identity and a ticket for each node. Next, choose the SSH destinations. Deploy services once the nodes are online.')+
      pairList(Object.entries(data.peers).map(([name,addr])=>[name,addr+' · '+remoteCount(data.slots[name],'slot')])),
      'createfleet','Create cluster');
  });
  if(op==='createfleet')return perform('Creating identities…',async token=>{
    const list=await request('createfleet',remote.intent);
    await openRemotes(token,list);
    await listNodes(0,list.directory);
  });
  if(op==='nodelist')return perform('Reading node addresses…',()=>listNodes(i));
  if(op==='confirmnodes'){
    const invite=remote.invite;
    const pairs=invite.peers.map(([name,addr],j)=>({name,addr,alias:$('#dest-'+j).value.trim()})).filter(a=>a.alias);
    if(!pairs.length || new Set(pairs.map(a=>a.alias)).size!==pairs.length || pairs.some(a=>!/^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$/.test(a.alias)))
      return dialog('Check SSH destinations',remoteNote('Use one distinct SSH alias per node. Choose Start nodes to try again.'));
    invite.pairs=pairs;
    return dialog('Start nodes · '+remote.list.profiles[invite.index].name,
      remoteNote('Verify these aliases point to the intended machines. Each will receive its own private identity and start a background voter. Locker remembers the alias to stop its voter after removal. Never send the same identity to two machines.')+
      pairList(pairs.map(a=>[a.name+' · '+a.addr,'SSH → '+a.alias]))+
      '<label class="runtime-install"><input type="checkbox" id="install-missing" checked> Install signed Locker packages where missing</label>','provision','Send tickets and start');
  }
  if(op==='provision')return perform('Starting nodes…',async()=>{
    const {index,pairs,revision}=remote.invite;
    const install=$('#install-missing').checked;
    remote.invite=null;
    const results=[];
    for(const {name,alias} of pairs){
      try{
        await request('provision',{index,revision,instance:name,value:alias,install});
        results.push([name,'Started on '+alias]);
      }catch(e){results.push([name,e.message]);}
    }
    dialog('Node startup',pairList(results)+remoteNote('Check Nodes for the voting majority. Retry failed machines with Start nodes. When the leader is ready, open Runtime for startup and updates or Deploy project to place services.'));
  });
  if(!d || remote.stale)return;
  if(op==='watch')return perform('Opening remote logs…',async token=>{
    const host=p.kind==='host', row=host?d.instances[i]:d.tasks[i];
    stopWatch();
    resetTools();resetFilters();
    rows.length=0; logged.clear(); historyByName.clear(); lines.replaceChildren();live=undefined;
    remote.watch={instance:host?row.name:row.service+'-'+row.number,label:host?p.name+' / '+row.project+' / '+row.name:p.name+' / '+row.node+' / '+row.service+'-'+row.number,
      args:host?{project:row.project,instance:row.name}:{instance:row.service,replicas:row.number,value:row.node}};
    collapsed=paused=expanded=false;
    drawer();
    await refreshWatch(token);
  });
  if(op==='choosehost'){
    remote.intent=target;
    return dialog('Deploy to '+p.name,remoteNote('Select a locker.toml or Compose project with published images. Preview sends resolved settings, including environment values, and declared project files over SSH. Local builds and bind mounts are excluded.')+
      remoteNote('Check the preview before applying. A project with the same name will be updated.'),'reviewhost','Choose file and preview');
  }
  if(op==='reviewhost')return perform('Checking the remote plan…',async()=>{
    const plan=await request('reviewhost',remote.intent);
    if(plan)reviewMachine(plan);
  });
  if(op==='submithost')return perform('Deploying to '+p.name+'…',async token=>{
    await request('submithost',remote.intent);
    stopWatch();
    await pollRemote(token);
  });
  if(op==='newnode'){
    remote.intent=target;
    dialog('Add a node',remoteField('Node name','peer-name','maxlength="63" placeholder="dune"')+
      remoteField('Peer address','peer-address','placeholder="192.0.2.14:7444"')+
      remoteField('Replica slots','peer-slots','type="number" min="1" max="64" value="3"')+
      remoteNote('Use a stable IP and port. Apply the invitation, then choose Start nodes to deliver its ticket.'),'reviewadd','Preview invitation');
    $('#peer-name').focus();
    return;
  }
  if(op==='reviewadd'||op==='reviewremove')return perform('Planning membership…',async()=>{
    const args={...remote.intent};
    if(op==='reviewadd'){
      args.instance=$('#peer-name').value.trim();
      args.value=$('#peer-address').value.trim();
      args.replicas=Number($('#peer-slots').value);
      if(!args.value||!Number.isInteger(args.replicas)||args.replicas<1||args.replicas>64)throw Error('Enter an address and 1–64 slots.');
    }
    reviewRemote(await request('reviewnode',args));
  });
}
