'use strict';
// A dialog selects indices in one reviewed inventory. Native code keeps the
// connection, filesystem destinations and storage fence out of the webview.
const storageOps=new Set(['openvolume','checkowners','volumehistory','recoverypoint','reviewvolume','applyvolume']);
function checkReplicas(s,volumes){
  const i=volumes.findIndex(([,v])=>v.vault===1);
  if(i<0)return '';
  const owners=s.target_owners||[];
  const checked=owners.filter(n=>s.nodes[n]?.metrics?.scrubbed_through>=s.scrub_request).length;
  const progress=s.scrub_request?'<span>Checked '+checked+' / '+owners.length+' owners</span>':'';
  return progress+remoteBtn('checkowners','Check &amp; repair','class="btn" data-index="'+i+'" '+(remote.stale?'disabled':''));
}
const pointDate=t=>t?new Date(t*1000).toLocaleString(undefined,{dateStyle:'medium',timeStyle:'short'}):'—';
function pointLabel(p){
  const title=p.version?'Version '+p.version:'Archive '+p.id.slice(0,10);
  return escapeHTML(title)+(p.damaged?' · Damaged':' · '+remoteBytes(p.bytes));
}
function frequency(seconds){
  for(const [unit,n] of [['day',86400],['hour',3600],['minute',60],['second',1]]){
    if(seconds%n===0)return seconds===n?'Every '+unit:'Every '+remoteCount(seconds/n,unit);
  }
}
function storageHistory(m,tab){
  const v=m.plan, s=v.schedule, esc=escapeHTML;
  m.tab=tab;
  m.point=null;
  const rows=v[tab], backups=tab==='backups';
  const total=(backups?v.total:v.totalSnapshots)??rows.length;
  const tools=remoteBtn('reviewvolume','Snapshot','class="btn" data-choice="snapshot" '+(v.pending?'disabled':''))+
    remoteBtn('reviewvolume','Back up now','class="btn" data-choice="backup"')+
    remoteBtn('reviewvolume','Schedule','class="btn" data-choice="schedule"');
  const tabs=['snapshots','backups'].map(key=>remoteBtn('volumehistory',cap(key)+' · '+v[key].length,
    'data-choice="'+key+'" aria-pressed="'+(key===tab)+'"')).join('');
  const points=rows.map((p,i)=>'<div class="vault-row"><div><b>'+pointLabel(p)+'</b>'+
    (p.time?'<small>'+pointDate(p.time)+'</small>':'')+'</div>'+
    remoteBtn('recoverypoint','Details','data-index="'+i+'" '+(p.damaged?'disabled':''))+'</div>').join('');
  const where=backups?'<details><summary>Backup location</summary><small>'+esc(v.directory)+'</small></details>':
    remoteNote(v.keep?'On the cluster · Keeps up to '+v.keep+' versions.':'On the remote machine · Compressed size shown.');
  const summary=(v.pending?'Changing':v.active?'Project running':'Project stopped')+(v.current?' · '+pointLabel(v.current)+(v.limit!=null?' of '+remoteBytes(v.limit):''):'');
  const status=s.seconds?frequency(s.seconds)+' · Next '+pointDate(s.next):'Schedule off';
  dialog(v.project+' / '+v.name,'<div class="vault"><small>'+summary+'</small><div class="vault-actions">'+tools+'</div>'+
    '<div class="vault-status">'+status+(s.success?'<small>Last backup · '+pointDate(s.success)+'</small>':'')+
    (s.result?'<small>'+esc(s.result)+'</small>':'')+'</div><div class="vault-tabs">'+tabs+'</div>'+
    '<div class="vault-points">'+(points||remoteNote('No '+tab+' yet.'))+'</div>'+
    (total>rows.length?remoteNote('Showing the newest '+rows.length+' of '+total+'.'):'')+where+'</div>');
}
function recoveryPoint(m,i){
  const v=m.plan, p=v[m.tab][i], backup=m.tab==='backups';
  if(!p||p.damaged)return;
  m.selected=p;
  m.point=(backup?'b-':'s-')+(p.id||p.version);
  const stop=v.active;
  const noLimit=!!v.current&&v.limit==null;
  const tooLarge=v.limit!=null&&p.bytes>v.limit;
  const disabled=v.pending||noLimit||tooLarge||v.blocked;
  const reason=v.blocked||(v.pending?'Wait for the deployment to finish.':noLimit?'Deploy the project to record a volume limit first.':
    tooLarge?'This recovery point exceeds the volume limit.':stop?'Stop the whole project before restoring. You can review the restore separately.':
    'Restoring replaces the contents of this volume and leaves the project stopped.');
  const actions=remoteBtn('reviewvolume','Verify','class="btn" data-choice="verify"')+
    (backup?'':remoteBtn('reviewvolume','Back up snapshot','class="btn" data-choice="backup"'));
  dialog((backup?'Backup':'Snapshot')+' · '+v.name,'<p>'+pointLabel(p)+(p.time?' · '+pointDate(p.time):'')+'</p>'+
    (p.id?'<small>'+escapeHTML(p.id)+'</small>':'')+'<div class="vault-actions">'+actions+'</div>'+
    '<p>'+escapeHTML(reason)+'</p>'+remoteBtn('reviewvolume',stop?'Stop project…':'Restore…','class="btn" data-choice="'+
    (stop?'stop':'restore')+'" '+(disabled?'disabled':''))+
    remoteBtn('volumehistory','Back to '+m.tab,'data-choice="'+m.tab+'"'));
}
function reviewVolume(m,op){
  const v=m.plan, s=v.schedule, esc=escapeHTML;
  const prune=v.keep&&v.snapshots.length>=v.keep?' The oldest snapshot may expire under the retention policy.':'';
  const target=v.project+'/'+v.name;
  const actions={
    snapshot:['Take snapshot',v.current?'Capture the latest committed version on the cluster.'+prune:
      'Save a compressed copy on the remote machine. If files change during capture, retry after stopping writes.'],
    backup:['Back up',m.point?'Copy this snapshot to this computer.':'Copy the latest volume data to this computer.'],
    stop:['Stop project','Stop every service in '+v.project+'. Traffic will be interrupted and writable layers discarded. Named volumes remain. Reopen the volume to restore, then deploy again to restart.'],
    restore:['Restore volume','Replace the contents of '+target+'. Locker saves the previous contents as a snapshot first.'+prune+' Deploy the project again when ready.'],
    verify:['Verify','Read the selected recovery point and check its contents. The current volume stays unchanged.'],
    scrub:['Check &amp; repair','Check every storage owner in the cluster. Locker repairs damaged blocks from healthy copies in the background. Check Replica health for progress.'],
    schedule:['Save schedule','The first backup is due immediately. Desktop runs backups while open, including in the tray. Missed runs resume at the next launch.'],
    pause:['Pause schedule','Leave existing backups on this computer.']
  };
  const [label,info]=actions[op];
  m.op=op;
  const phrase=op==='stop'?v.project:op==='restore'?target:null;
  let body='<p>'+esc(info)+'</p>';
  if(op==='stop'||op==='scrub')m.point=null;
  if(m.point)body='<p>'+pointLabel(m.selected)+'</p>'+body;
  if(op==='schedule'){
    const seconds=s.seconds||Math.min(2592000,Math.max(60,v.suggested||86400));
    body+='<label class="remote-input">Interval in seconds<input id="backup-interval" type="number" min="60" max="2592000" step="1" required value="'+seconds+'"></label>'+
      '<small>1 minute to 30 days · 86,400 seconds per day</small>'+
      (s.seconds?remoteBtn('reviewvolume','Pause schedule','data-choice="pause"'):'');
  }
  if(op==='schedule'||op==='backup')body+='<p>Backups stay on this computer until removed. Use an encrypted disk.</p><small>'+esc(v.directory)+'</small>';
  if(phrase)body+='<label class="remote-input">Type '+esc(phrase)+'<input id="volume-confirm" autocomplete="off" spellcheck="false"></label>';
  dialog((op==='scrub'?remoteProfile().name:target)+' · '+(op==='scrub'?'Replica health':cap(op)),body,'applyvolume',label);
  if(phrase||op==='schedule'){
    const input=$(phrase?'#volume-confirm':'#backup-interval'), submit=$('[data-act="applyvolume"]');
    input.oninput=()=>{submit.disabled=phrase?input.value!==phrase:!input.checkValidity()};
    input.oninput();
    input.focus();
  }
}
function storageAction(op,i,choice){
  const m=remote.volume;
  if(op==='openvolume'||op==='checkowners'){
    if(remote.stale||!remote.data)return;
    const d=remote.data, host=remoteProfile().kind==='host';
    const row=host?d.volume_rows[i]:{name:Object.keys(d.storage.volumes)[i]};
    return perform('Reading recovery points…',async token=>{
      const job=await request('storageprogress');
      if(job?.busy)return dialog('Storage activity',remoteNote(job.message)+remoteNote('Open the volume again when this operation finishes.'));
      const plan=await request('storageopen',{index:remote.index,revision:d.revision_id,instance:row.name,project:row.project});
      if(token!==generation)return;
      remote.volume={plan,index:remote.index};
      if(op==='checkowners')reviewVolume(remote.volume,'scrub');
      else storageHistory(remote.volume,'snapshots');
    });
  }
  if(!m||m.index!==remote.index||remote.stale)return;
  if(op==='volumehistory')return storageHistory(m,choice);
  if(op==='recoverypoint')return recoveryPoint(m,i);
  if(op==='reviewvolume')return reviewVolume(m,choice);
  const args={index:m.index,revision:m.plan.revision_id,value:m.op,point:m.point||undefined};
  if(m.op==='stop'||m.op==='restore')args.confirm=$('#volume-confirm').value;
  if(m.op==='schedule')args.seconds=Number($('#backup-interval').value);
  if(m.op==='pause'){args.seconds=0;args.value='schedule'}
  return perform('Checking storage…',async token=>{
    remote.volume=null;
    stopWatch();
    let result=await request('storageapply',args);
    while(result.busy){
      notice(result.message);
      await new Promise(resolve=>setTimeout(resolve,600));
      result=await request('storageprogress',{value:'foreground'});
    }
    if(token!==generation)return;
    await pollRemote(token);
    if(token===generation)dialog(result.failed?'Storage operation failed':m.plan.project+' / '+m.plan.name,remoteNote(result.message));
  });
}
