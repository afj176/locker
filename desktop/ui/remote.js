'use strict';
// One explicit connection at a time. Keep last-known state visible on network
// failures but revoke its controls until a fresh snapshot arrives.
const remote = {list:null, index:null, view:'nodes', data:null, stale:false, intent:null, submitted:null};
const remoteProfile = () => remote.list?.profiles[remote.index];
const remoteDelay = () => remote.stale ? 10000 : remote.watch && !paused && !collapsed ? Math.max(interval,1500) : remote.submitted || remote.data?.pending ? 1000 :
  remoteProfile()?.kind==='host' || remote.view==='storage' ? Math.max(5000,interval) : Math.max(2000,interval);
const remoteBtn = (op,label,attrs='') => `<button data-act="${op}" ${attrs}>${label}</button>`;
const remoteCell = (value,sub) => `<b title="${escapeHTML(value)}">${escapeHTML(value)}</b>${sub==null?'':`<small title="${escapeHTML(sub)}">${escapeHTML(sub)}</small>`}`;
const remoteTable = (labels,rows) => `<table><thead><tr>${labels.map(([key,w])=>`<th style="width:${w}%">${key}</th>`).join('')}</tr></thead><tbody>${rows.map(row=>`<tr>${row.map(cell=>`<td>${cell}</td>`).join('')}</tr>`).join('')}</tbody></table>`;
const remoteState = (label,kind='') => `<span class="state">${dot(kind)}${escapeHTML(label)}</span>`;
const remoteNote = message => `<p class="note">${escapeHTML(message)}</p>`;
// What a machine or a finished job said, one element for each paragraph. A
// paragraph indented by two spaces is a command to paste, as the locker
// command prints its own. It keeps its line and one click selects all of it.
const remoteText = (message,tag='p',attrs=' class="note"') => String(message??'').split(/\n{2,}/).map(part=>
  /^ {2}\S/.test(part)?`<pre class="command">${escapeHTML(part.trim())}</pre>`:`<${tag}${attrs}>${escapeHTML(part)}</${tag}>`).join('');
const remoteCount = (n,noun) => (n??'—')+' '+noun+(n===1?'':'s');
const remoteBand = (text,warn=false) => `<div class="remote-band${warn?' warn':''}">${text}</div>`;
const remoteSize = (n,unit=' MiB') => n==null?'—':Number(n).toLocaleString()+unit;
function remoteBytes(n) {
  if (n==null) return '—';
  if (n<1024) return n+' B';
  const i=Math.min(3,Math.floor(Math.log(n)/Math.log(1024)));
  return +(n/1024**i).toFixed(1)+' '+['B','KiB','MiB','GiB'][i];
}
function remoteList() {
  const profiles=remote.list?.profiles || [];
  if (!profiles.length) return `<div class="remote-empty"><img src="assets/pip-plug-in.webp" alt=""><div>
    <h2>Where’s your crew?</h2>
    <p>Create a cluster from locker.toml, import an existing operator file or add a Linux machine by SSH alias.</p>
    <p>Use Runtime to install Locker and choose which connections receive daily updates.</p></div></div>`;
  return remoteTable([['Connection',30],['Type',18],['Access',18],['',34]],profiles.map((p,i)=>[
    remoteCell(p.name,p.kind==='host'?'Standalone machine':'Operator · '+p.fingerprint),
    p.kind==='host'?'Linux host':'Cluster',p.kind==='host'?'OpenSSH':p.listening?remoteBtn('offgateway','Stop here',`data-index="${i}" title="Stop this computer’s gateway"`):'Mutual TLS',
    (p.kind==='fleet'?remoteBtn('nodelist','Start nodes',`data-index="${i}"`):remoteBtn('runtime','Runtime',`data-index="${i}"`))+remoteBtn('forgetremote','Forget',`data-index="${i}"`)+remoteBtn('connectremote','Open',`data-index="${i}"`)
  ]))+remoteNote('Forgetting a connection keeps the credentials, remote projects and data intact.');
}
function remoteNodes(d) {
  const offline=d.nodes.filter(n=>!n.online).length;
  return remoteBand(`${remoteState(d.live_voters+' of '+d.voters+' voters online',offline?'amber':'')}
    <span>Majority ${Math.floor(d.voters/2)+1}</span><span>Term ${d.term}</span><span>Commit ${d.commit}</span>
    ${remoteBtn('nodelist','Start nodes',`class="btn" data-index="${remote.index}" ${remote.stale?'disabled':''}`)}
    ${remoteBtn('newnode','Add node',`class="btn" ${!d.services.length||d.pending||remote.stale||remote.submitted||d.nodes.length>=32?'disabled':''}`)}`,offline>0)+
    remoteTable([['Machine',28],['Role',18],['Placements',17],['CPU',15],['Free memory',22]],d.nodes.map((n,i)=>{
      const assigned=d.tasks.filter(t=>t.node===n.name).length;
      const state=!n.online?'Offline':n.pressure?'Disk pressure':n.integrity_alert?'Integrity alert':n.address;
      return [`<button class="node" data-act="nodeinfo" data-index="${i}">${dot(n.online?n.pressure||n.integrity_alert?'amber':'':'bad')}${escapeHTML(n.name)}</button><small>${escapeHTML(state)}</small>`,
        n.leader?'Leader':cap(escapeHTML(n.role)),assigned+' / '+(n.slots??'—'),
        n.budget?+(n.budget.cpu/1000).toFixed(2)+' cores':'—',remoteSize(n.budget?.free)];
    }))+remoteNote('Select a node to inspect or remove it. After inviting a new node, choose Start nodes to deliver its private ticket.');
}
function remoteServices(d) {
  if(!d.services.length) return remoteNote('No services deployed. Review a locker.toml to place the first replicas.');
  const esc=escapeHTML;
  return remoteTable([['Service',29],['Ready',13],['Target nodes',26],['Scaling',17],['',15]],d.services.map((s,i)=>{
    const counts=new Map();
    for(const t of d.tasks) if(t.service===s.name) counts.set(t.node,(counts.get(t.node)||0)+1);
    const nodes=Array.from(counts,([name,count])=>name+(count>1?' ×'+count:'')).join(', ');
    const mode=s.global?'Global':s.stateful?'Single writer':s.autoscale?'Auto '+s.autoscale.min+'–'+s.autoscale.max:'Manual';
    const empty=s.global&&!s.replicas;
    const health=remoteState(s.ready+' / '+s.replicas,empty?'muted':s.ready===s.replicas?'':'amber');
    return [remoteCell(s.name,s.image),health,
      `<span class="target-nodes" title="${esc(nodes)}">${empty?'No matches':esc(nodes)}</span>`,esc(mode),
      s.global||s.stateful||s.autoscale?'—':remoteBtn('scale','Scale',`data-index="${i}" ${d.pending||remote.stale||remote.submitted?'disabled':''}`)];
  }))+'<h2>Replicas</h2>'+remoteTable([['Instance',30],['Node',24],['State',20],['',26]],d.tasks.map((task,i)=>[
    remoteCell(task.service+'-'+task.number),escapeHTML(task.node),remoteState(task.ready?'Ready':'Waiting',task.ready?'':'amber'),
    remoteBtn('watch','Logs &amp; terminal',`data-index="${i}" ${remote.stale||!task.ready?'disabled':''}`)
  ]))+remoteNote('Scale changes the live replica count. Update locker.toml to keep it on the next deployment. Adjust automatic bounds in the file.');
}
function remoteStorage(d) {
  const storage=d.storage;
  if (!storage) return remoteNote('Checking storage replicas…');
  const esc=escapeHTML, volumes=Object.entries(storage.volumes);
  const band=remoteBand(`${remoteState(cap(storage.health),storage.health==='healthy'?'':storage.health==='degraded'?'bad':'amber')}
    <span>${storage.verified_owners} verified · ${storage.required_copies} required</span>
    <span>Verified at commit ${storage.verification_index}</span>${checkReplicas(storage,volumes)}`,storage.health!=='healthy');
  const table=volumes.length?remoteTable([['Volume',25],['Writer',21],['Standbys',21],['Data',16],['Snapshots',17]],volumes.map(([name,v],i)=>[
    (v.vault===1?remoteBtn('openvolume',esc(name),`class="node" data-index="${i}" ${remote.stale?'disabled':''}`):remoteCell(name))+'<small>Version '+v.version+'</small>',v.writer?remoteState(v.writer,v.writer_ready?'':'amber'):'Retained',
    esc(v.warm_standbys.join(', ')||'—'),remoteBytes(v.logical_bytes),v.snapshots
  ])):remoteNote('No distributed volumes or retained data.');
  return band+table+(volumes.length?remoteNote(volumes.some(([,v])=>v.vault===1)?'Select a volume to manage snapshots, backups and restores.':'Upgrade the cluster runtime to manage recovery points.'):'')+'<h2>Replica health</h2>'+remoteTable([['Node',23],['Status',23],['Stored',17],['Disk free',19],['Repaired',18]],
    Object.entries(storage.nodes).map(([name,node],i)=>{
      const m=node.metrics, state=node.status||'offline';
      return [remoteBtn('storageinfo',esc(name),`data-index="${i}"`)+`<small>${esc(node.role||'Unavailable')}</small>`,
        remoteState(state==='ok'?'Healthy':cap(state),['ok','checking'].includes(state)?'':['offline','damaged'].includes(state)?'bad':'amber'),
        remoteBytes(m?.stored_bytes),remoteSize(node.free_mib),m?.repairs??'—'];
    }))+remoteNote('Select a node to see integrity checks, unresolved faults and recovery progress.');
}
function remoteRollout(d) {
  const rolling=d.phase==='rolling';
  const progress=rolling?`<progress max="${d.tasks.length}" value="${d.promoted}"></progress><span>${d.promoted} of ${d.tasks.length} promoted</span>`:
    `<span>Revision ${d.revision}</span>`;
  return remoteBand(`${remoteState(cap(d.phase),d.pending?'amber':d.error?'bad':'')}${progress}
    ${d.cancel?remoteBtn('cancelrollout','Roll back',`class="btn" ${remote.stale?'disabled':''}`):''}`,!!d.error)+
    (d.phase==='joining'?remoteNote('Waiting for new nodes. Open Nodes → Start nodes to deliver the private tickets over SSH.'):'')+
    (d.tasks.length?remoteTable([['Replica',34],['Placement',24],['Step',21],['Readiness',21]],d.tasks.map(t=>[
      remoteCell(t.service+'-'+t.number),escapeHTML(t.node),escapeHTML(cap(t.step)),remoteState(t.ready?'Ready':'Pending',t.ready?'':'amber')
    ])):remoteNote('Review a cluster file to start a deployment.'))+
    remoteNote('The leader promotes one candidate at a time after readiness checks. A failed update restores the previous revision.');
}
function remoteHost(d) {
  const actions=d.instances.map((s,i)=>[
    remoteCell(s.name,s.project+' · '+s.image),remoteState(cap(s.state),stateColor(s.state)),
    remoteBytes(s.memory_bytes),escapeHTML(s.tasks??'—'),
    remoteBtn('watch','Logs',`data-index="${i}" title="View logs and terminal" ${remote.stale?'disabled':''}`)+(s.state==='stopped'?['start']:['restart','stop']).map(action=>remoteBtn('hostaction',cap(action),`data-index="${i}" data-choice="${action}" ${remote.stale?'disabled':''}`)).join('')
  ]);
  const busy=d.projects.filter(p=>p.legacy||p.unavailable).map(p=>p.name);
  return remoteBand(`<span>${remoteCount(d.projects.length,'project')}</span><span>${remoteCount(d.instances.length,'instance')}</span><span>${remoteCount(d.images,'image')}</span><span>${remoteCount(d.volumes,'volume')}</span>`)+
    (busy.length?remoteNote('Unavailable or older supervisors · '+busy.join(', ')):'')+
    (actions.length?remoteTable([['Instance',26],['State',17],['Memory',15],['Tasks',10],['',32]],actions):remoteNote('No visible service instances on this host.'))+
    (d.volume_rows?.length?'<h2>Named volumes</h2>'+remoteTable([['Volume',38],['Project',39],['',23]],d.volume_rows.map((v,i)=>[
      remoteCell(v.name),remoteCell(v.project),remoteBtn('openvolume','Manage',`data-index="${i}" ${remote.stale?'disabled':''}`)
    ])):'');
}

function renderRemote() {
  const p=remoteProfile(), d=remote.data, host=p?.kind==='host', esc=escapeHTML;
  const actions=$('#remote-actions'), tabs=$('#remote-tabs'), content=$('#remote-content');
  $('#connections').hidden=!p;
  $('#remote-name').textContent=p?.name||'Remotes';
  $('#remote-summary').textContent=!p?'Linux machines and native Locker clusters':
    (host?'Linux machine · SSH':'Cluster · '+p.fingerprint+(d?' · Leader '+d.leader:''))+
    (remote.stale?' · Disconnected':d?' · '+new Date(remote.updated).toLocaleTimeString():' · Connecting…');
  const set=(el,html)=>{if(el.source!==html){el.innerHTML=html;el.source=html;}};
  set(actions,!p?remoteBtn('newhost','Add machine','class="btn"')+remoteBtn('addfleet','Import cluster','class="btn"')+remoteBtn('setupfleet','Create cluster','class="primary btn"'):
    remoteBtn('runtime','Runtime',`class="btn" data-index="${remote.index}"`)+
    remoteBtn('refreshremote',icon('arrow-clockwise'),'title="Refresh remote" aria-label="Refresh remote"')+
    (remoteBtn(host?'choosehost':'reviewfleet','Deploy project',`class="primary btn" ${!d||remote.stale||d.pending||remote.submitted?'disabled':''}`)));
  set(tabs,p&&!host&&d?[['nodes','fleet'],['services','cube'],['traffic','network'],['storage','database'],['rollout','pulse']].map(([name,img])=>
    remoteBtn('remoteview',icon(img)+cap(name)+(name==='rollout' && d.pending?dot('amber'):''),
      `data-choice="${name}" aria-pressed="${remote.view===name}"`)).join(''):'');
  const banner=message=>remoteBand(esc(message),true);
  let html=!p?remoteList():!d?remoteNote(remote.stale?'Unable to connect. Check the machine or cluster, then refresh.':'Contacting '+p.name+'…'):
    (remote.stale?banner('Disconnected. Showing the last reading. Changes are disabled.'):'')+
    (remote.submitted?remoteBand('Waiting for the leader to confirm the change…'):'')+
    (d.cleanup?banner(d.cleanup):'')+(d.error?banner(d.error):'')+(d.problem?banner(d.problem):'')+
    (host?remoteHost(d):({nodes:remoteNodes,services:remoteServices,traffic:remoteTraffic,storage:remoteStorage,rollout:remoteRollout})[remote.view](d));
  set(content,html);
  connection(!p?'Select one':remote.stale?'Offline':!d?'Checking…':'Connected',!p||!d?'muted':remote.stale?'amber':'');
  icons();
}
async function openRemotes(token,list) {
  stopWatch();
  const saved=list || await request('remotes');
  if(token!==generation)return;
  Object.assign(remote,{list:saved,index:null,view:'nodes',data:null,intent:null,stale:false,submitted:null});
  $('#remote-content').scrollTop=0;
  renderRemote();
}
async function pollRemote(token) {
  if(!remoteProfile())return;
  const {index,list,view}=remote;
  try{
    const result=await request('remoteview',{index,revision:list.revision,value:view});
    if(token!==generation)return;
    remote.data=result;
    remote.updated=Date.now();
    remote.stale=false;
    if(remote.watch)await refreshWatch(token);
    if(token!==generation)return;
    if(remote.submitted && (result.deployment===remote.submitted ||
      remote.submitted==='rollback'&&!result.pending)) remote.submitted=null;
    if(remote.submitted && Date.now()-remote.sentAt>15000){
      remote.submitted=null;
      notice('Change unconfirmed. Check the current revision before submitting again.',true);
      operationError=true;
    }
    if(problem&&!operationError)notice();
    renderRemote();
  } catch(e) {
    if(token!==generation)return;
    stopWatch();
    remote.stale=true;
    renderRemote();
    throw e;
  }
}
function remoteDetails(op,i) {
  const d=remote.data, esc=escapeHTML;
  const details=(title,items,action,label)=>dialog(title,items.map(([label,value])=>
    `<div class="item"><b>${esc(label)}</b><small>${esc(value??'—')}</small></div>`).join(''),action,label);
  if(op==='nodeinfo'){
    const n=d.nodes[i], b=n.budget, limits=n.limits;
    const removable=d.nodes.length>3 && d.services.length && !d.pending && !remote.stale && !remote.submitted;
    remote.intent={index:remote.index,revision:d.revision_id,instance:n.name};
    return details(n.name,[
      ['Peer',n.address+' · '+n.role+(n.leader?' · leader':'')],['Last applied',n.applied],
      ['CPU capacity',remoteSize(b?.cpu,' mCPU')],['Free / total memory',remoteSize(b?.free)+' / '+remoteSize(b?.ram)],
      ['Disk free',remoteSize(b?.disk_mib)],['Placement limits',limits?[remoteSize(limits.cpu_millis,' mCPU'),remoteSize(limits.memory_mb),...(limits.labels||[])].join(' · '):'Reported capacity'],
      ['Assigned replicas',d.tasks.filter(t=>t.node===n.name).map(t=>t.service+'-'+t.number).join(', ')||'None']
    ],removable?'reviewremove':null,'Preview removal');
  }
  const [name,n]=Object.entries(d.storage.nodes)[i], m=n.metrics;
  return details(name+' storage',!m?[['Status','Offline']]:[
    ['Status',n.status+' · '+n.role],['Verified through',n.synced_through],['Blocks checked',m.checked],
    ['Repairs',m.repairs+' repaired · '+m.unresolved+' unresolved'],['Recovered data',remoteBytes(m.copied_bytes)],
    ['Recovery',m.repairing?m.recovery_priority+' · '+m.recovery_rate_mib+' MiB/s':'Idle'],
    ['Integrity scan',m.scanning?m.scan_done+' / '+m.scan_total:'Idle'],['Reclaimed',remoteBytes(m.reclaimed_bytes)],
    ['Last error',m.last_error||'None']
  ]);
}
function reviewRemote(plan){
  const esc=escapeHTML, list=[...plan.replicas,...plan.removed].filter(t=>t.action!=='keep');
  const membership=Object.entries(plan.membership);
  const changes=membership.map(([name,action])=>`<div class="item"><b>${esc(cap(action))} · ${esc(name)}</b><small>${esc(plan.peers[name])}</small></div>`)
    .concat(list.map(t=>`<div class="item"><b>${esc(cap(t.action))} · ${esc(t.service)}-${t.number}</b><small>${esc(t.node)}${t.action==='remove'?'': ' · '+esc(plan.services[t.service]?.image)}</small></div>`));
  const caution=membership.length?'<p>New invitations require Start nodes. Removal drains replicas and revokes membership. Desktop stops managed voters over SSH after removal. Update locker.toml to keep this roster on the next deployment.</p>':'';
  const loss=list.some(t=>['remove','roll','restart','move'].includes(t.action))?
    '<p>Replacing or removing a replica discards its writable layer. A volume writer may pause while it changes hands.</p>':'';
  remote.intent={index:remote.index,revision:plan.revision_id};
  const counts=Object.entries(plan.services).flatMap(([name,s])=>{
    const old=remote.data.services.find(item=>item.name===name)?.replicas||0;
    return old===s.replicas?[]:[name+' '+old+' → '+s.replicas];
  });
  const summary=plan.changed?(!changes.length?'Configuration changed. Current placements will be kept.':
    counts.length?'Replicas · '+counts.join(' · '):'Review these changes before applying them.'):'Already up to date.';
  dialog('Review '+plan.project,`<p>Cluster ${esc(remoteProfile().fingerprint)} · revision ${plan.revision}</p><p>${esc(summary)}</p>
    <div class="remote-diff">${trafficDiff(plan)}${changes.join('')}</div>${caution}${loss}`,plan.changed?'submitfleet':null,'Apply changes');
}
function remoteAction(button,op) {
  const i=Number(button.dataset.index), choice=button.dataset.choice;
  const p=remoteProfile(), d=remote.data, esc=escapeHTML;
  const target={index:remote.index,revision:d?.revision_id};
  if(op==='runtime'||op==='enginechoice'||op==='applyengine')return runtimeAction(op,i,choice);
  if(trafficOps.has(op))return trafficAction(op,i,choice);
  if(storageOps.has(op))return storageAction(op,i,choice);
  if(provisionOps.has(op))return provisionAction(op,i,target);
  if(op==='connections' || (op==='retry'&&!p))return perform('',t=>openRemotes(t));
  if(op==='newhost'){
    dialog('Add a machine',`<p>Use a trusted OpenSSH alias for a regular Linux user. Verify the host key first. After saving, choose Runtime to install Locker.</p>
      <label class="remote-input">SSH alias<input id="remote-alias" maxlength="128" placeholder="build-box" autocomplete="off"></label>`,'addhost','Save machine');
    $('#remote-alias').focus();
    return;
  }
  if(op==='forgetremote'){
    remote.intent={index:i,revision:remote.list.revision};
    return dialog('Forget '+remote.list.profiles[i].name+'?',remoteNote('This only removes the saved connection. The credentials, services and data stay in place.'),'removeconnection','Forget');
  }
  if(['addfleet','addhost','removeconnection'].includes(op)){
    const args=op==='addhost'?{value:$('#remote-alias').value.trim()}:op==='removeconnection'?remote.intent:{};
    return perform('',async t=>{
      const list=await request(op==='removeconnection'?'forgetremote':op,args);
      if(list) await openRemotes(t,list);
    });
  }
  if(op==='connectremote'||op==='remoteview'){
    if(op==='connectremote')stopWatch();
    if(op==='connectremote') Object.assign(remote,{index:i,data:null,stale:false,view:'nodes',submitted:null});
    else remote.view=choice;
    $('#remote-content').scrollTop=0;
    renderRemote();
    return perform('',pollRemote);
  }
  if(op==='retry'||op==='refreshremote')return perform('Refreshing…',pollRemote);
  if(op==='nodeinfo'||op==='storageinfo')return remoteDetails(op,i);
  if(!d||remote.stale)return;
  if(op==='scale'){
    const s=d.services[i];
    if(!s||s.global||s.stateful||s.autoscale)return;
    remote.intent={...target,instance:s.name};
    dialog('Scale '+s.name,`<p>${esc(p.name)} · ${s.ready} of ${s.replicas} ready</p>
      <label class="remote-input">Desired replicas<input id="replicas" type="number" min="1" max="64" step="1" value="${s.replicas}"></label>
      <p>Uses the running configuration. Your locker.toml stays unchanged.</p>`,'reviewscale','Preview placement');
    $('#replicas').select();
    return;
  }
  if(op==='reviewscale'||op==='reviewfleet'){
    const args=op==='reviewfleet'?target:{...remote.intent,replicas:Number($('#replicas').value)};
    return perform('Planning placement…',async()=>{
      if(op==='reviewscale'&&(!Number.isInteger(args.replicas)||args.replicas<1||args.replicas>64))throw Error('Enter a whole number from 1 to 64.');
      const preview=await request(op,args);
      if(preview)reviewRemote(preview);
    });
  }
  if(op==='hostaction'){
    const s=d.instances[i];
    remote.intent={...target,project:s.project,instance:s.name,value:choice};
    return dialog(cap(choice)+' '+s.name+'?',`<p>${esc(p.name)} · ${esc(s.project)} · ${esc(s.image)}</p>
      <p>This will ${esc(choice)} the selected instance on the remote machine.</p>`,'hostservice',cap(choice));
  }
  if(op==='cancelrollout'){
    remote.intent=target;
    return dialog('Roll back '+p.name+'?',`<p>Restore the previous service revision on ${esc(p.name)}. This interrupts the current rollout and can briefly restart volume writers. Volumes keep their latest data.</p>`,'rollback','Roll back');
  }
  if(['hostservice','submitfleet','rollback'].includes(op)){
    const intent=remote.intent;
    remote.intent=null;
    return perform('Submitting change…',async t=>{
      const {traffic,...args}=intent;
      const reply=await request(op==='rollback'?'cancelrollout':op,args);
      if(reply?.submitted){
        remote.view=traffic?'traffic':'rollout';
        remote.submitted=reply.submitted;
        remote.sentAt=Date.now();
      }
      await pollRemote(t);
    });
  }
}
