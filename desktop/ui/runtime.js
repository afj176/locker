'use strict';

function runtimeRows(plan,mode='update'){
  return '<div class="runtime-nodes">'+plan.targets.map(t=>{
    const host=t.state==='host', legacy=t.state==='legacy';
    const label=host?t.alias:t.name+' · '+t.alias;
    const from=t.installed==='none'?'Missing':t.installed;
    const to=mode==='rollback'?t.previous:plan.release;
    const change=mode==='rollback'||(['daily','update'].includes(mode) && plan.update && t.upgrade);
    return '<div><span><b>'+escapeHTML(label)+'</b><small>'+escapeHTML((t.cpu==='aarch64'?'ARM64':'x64')+
      (t.packaged?' · System package':'')+(legacy?' · Legacy voter':'')+(t.boot==='on'?' · Starts at boot':''))+'</small></span>'+
      '<strong>'+escapeHTML(from+(change?' → '+to:''))+'</strong></div>';
  }).join('')+'</div>';
}

function runtimeDialog(index,plan){
  const p=remote.list.profiles[index], fleet=p.kind==='fleet';
  const action=(title,detail,label,choice,disabled=false)=>
    '<div class="runtime-option"><span><b>'+escapeHTML(title)+'</b><small>'+escapeHTML(detail)+'</small></span>'+
      remoteBtn('enginechoice',label,'class="btn" data-choice="'+choice+'" '+(disabled?'disabled':''))+'</div>';
  const missing=plan.targets.some(t=>t.installed==='none');
  const boot=plan.targets.every(t=>t.boot==='on');
  const unavailable=plan.targets.some(t=>t.boot==='unavailable');
  const blocked=!!plan.block;
  // A package manager updates its own copy. Desktop has no schedule for one.
  const packaged=plan.targets.some(t=>t.packaged);
  const bootText=boot?'Enabled for all managed targets.':unavailable?'Requires a systemd user session with lingering enabled.':
    missing?'Install Locker first.':fleet?'Restart managed voters after reboot.':'Restore future Desktop deployments on reboot.';
  const go=plan.update&&!blocked&&!plan.feedError;
  const label=missing?'Install Locker':fleet?'Review upgrade':'Review update';
  const info=plan.feedError?'Release check failed · '+plan.feedError:plan.update?'Signed release '+plan.release+' available.':
    'Up to date · signed release '+plan.release;
  dialog('Runtime · '+p.name,
    '<p>'+escapeHTML(info)+'</p>'+runtimeRows(plan)+
    (blocked?remoteNote(plan.block):'')+
    action('Daily updates',plan.daily?'Checks while Desktop is running, including in the tray.':
      packaged?'A system package is updated by its package manager.':'Automatic updates are off for this connection.',
      plan.daily?'Pause':'Enable',plan.daily?'manual':'daily',!plan.daily&&(blocked||missing||packaged||!!plan.feedError))+
    action('Start at boot',bootText,boot?'Disable':'Enable',boot?'disable':'boot',!boot&&(unavailable||missing))+
    (plan.rollback?action('Previous release','Keep project data and pause daily updates.','Roll back','rollback',blocked):'')+
    (plan.last?remoteText(plan.last):''),go?'enginechoice':null,label);
}

function runtimeAction(op,index,choice){
  if(op==='runtime')return perform('Checking signed packages and remote versions…',async()=>{
    const status=await request('runtimeprogress');
    if(status?.busy)return dialog('Runtime · '+status.target,remoteNote(status.message));
    const plan=await request('runtimeplan',{index,revision:remote.list.revision});
    remote.maintenance={index,plan};
    runtimeDialog(index,plan);
  });
  const m=remote.maintenance;
  if(!m)return;
  const {plan}=m, profile=remote.list.profiles[m.index], fleet=profile.kind==='fleet';
  if(op==='enginechoice'){
    m.mode=choice||'update';
    const actions={
      daily:['Enable daily updates','Desktop checks for signed releases when due while running, including in the tray. It will install eligible updates automatically. A failed upgrade pauses the schedule.'],
      manual:['Pause daily updates','Only this connection will stop receiving automatic updates.'],
      boot:['Enable startup',fleet?'Enable a systemd user service on each SSH account. The original node identity and journal will be reused.':
        'Enable a systemd user service. Future Desktop deployments save project files and environment values, including secrets, in a private file on this host. Deploy existing projects again to register them.'],
      disable:['Disable startup','Leave running services in place. If you re-enable startup, redeploy standalone projects to register them again.'],
      update:[plan.targets.some(t=>t.installed==='none')?'Install Locker':fleet?'Upgrade cluster':'Update Locker',fleet?
        'Stage every package first. Restart one voter at a time, with the original leader last. Wait for ready replicas between steps.':
        'Install in the SSH account. Running supervisors keep their current binaries until restarted. Projects and volumes stay in place.'],
      rollback:['Roll back','Install the previous runtime on each machine. Daily updates will pause. Workload and volume changes are preserved.']
    };
    const [title,body]=actions[m.mode];
    const switches=['update','daily','rollback'].includes(m.mode);
    const warning=fleet&&switches?remoteNote('Use a redundant ingress or fleet forwarder. Direct connections and terminals on a restarting node can close. Replaced instances lose their writable layers.')+
      (plan.targets.some(t=>t.state==='legacy')?remoteNote('Older nodes cannot drain active requests. Choose a quiet window for their first upgrade.'):''):'';
    return dialog(title+' · '+profile.name,'<p>'+escapeHTML(body)+'</p>'+runtimeRows(plan,m.mode)+warning,'applyengine',title);
  }
  return perform('Applying runtime settings…',async token=>{
    remote.maintenance=null;
    stopWatch();
    let result=await request('runtimeapply',{index:m.index,revision:plan.revision_id,value:m.mode});
    while(result.busy){
      notice(result.message);
      await new Promise(resolve=>setTimeout(resolve,700));
      result=await request('runtimeprogress');
    }
    if(token!==generation)return;
    dialog(result.failed?'Maintenance stopped':'Runtime · '+profile.name,remoteText(result.message));
  });
}
