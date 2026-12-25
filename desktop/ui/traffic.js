'use strict';
const trafficOps=new Set(['editroute','removeroute','balance','rotatecert','reviewtraffic','gateway','confirmgateway','backends','offgateway']);
const balanceNames={round_robin:'Round robin',least_connections:'Least connections',adaptive:'Adaptive'};
const trafficTLS=c=>!c?.https?'HTTP only':({local:'Local CA',staging:'ACME staging',lets_encrypt:'Let’s Encrypt'}[c.tls]||'TLS');
const routeKey=r=>r.host+r.path;
const routeLimit=r=>r.rate_per_second?r.rate_per_second+'/s · Burst '+(r.burst??r.rate_per_second):'Unlimited';
const routeSplit=r=>r.canary?r.canary+' · '+r.canary_percent+'%':'—';
const routePolicy=r=>r.service+(r.canary?' → '+routeSplit(r):'')+' · '+routeLimit(r);
const gatewayNames=c=>Object.keys(c?.gateways||{});
const domainNames=c=>[...new Set((c?.routes||[]).map(r=>r.host))].sort();
const trafficOption=(key,name,selected)=>'<option value="'+escapeHTML(key)+'" '+(key===selected?'selected':'')+'>'+escapeHTML(name)+'</option>';
function trafficDiff(plan){
  const old=plan.traffic_before, next=plan.traffic_after;
  if(!next)return '';
  const a=old?.ingress, b=next.ingress, rows=[];
  function row(title,from,to){
    if(from===to)return;
    rows.push('<div class="item"><b>'+escapeHTML(title)+'</b><small>'+escapeHTML(from||'Off')+' → '+escapeHTML(to||'Off')+'</small></div>');
  }
  row('Balancing',balanceNames[old?.balance||'round_robin'],balanceNames[next.balance]);
  const scope=c=>c?[c.http,c.https,trafficTLS(c),c.redirect_https?'Redirect HTTPS':'',...Object.entries(c.gateways||{}).map(([k,v])=>k+' '+v)].filter(Boolean).join(' · '):'';
  row('Gateway',scope(a),scope(b));
  const restart=!!a&&(scope(a)!==scope(b)||domainNames(a).join()!==domainNames(b).join());
  row('Certificate revision',String(a?.tls_revision||0),String(b?.tls_revision||0));
  const routes=c=>new Map((c?.routes||[]).map(r=>[routeKey(r),routePolicy(r)]));
  const before=routes(a), after=routes(b);
  for(const key of new Set([...before.keys(),...after.keys()]))row(key,before.get(key),after.get(key));
  if(!rows.length)return '';
  return rows.join('')+(restart?'<p>Domain or listener changes can withdraw current routes. Restart gateways with the updated configuration.</p>':'')+
    (b&&b.tls!=='local'?'<p>ACME uses public DNS and may request a certificate for these domains. Review the configured terms and listeners.</p>':'');
}
function remoteTraffic(d){
  const t=d.traffic, g=d.local_gateway, c=t?.ingress, esc=escapeHTML;
  const unavailable=remote.stale||d.pending||remote.submitted||t?.controls!==1;
  const disabled=unavailable?'disabled':'';
  const stop=g?.live?remoteBtn('gateway','Stop here','class="btn" data-choice="stop"'):'';
  if(!t)return remoteNote('Reading the active traffic policy…');
  const status=g?.live?(g.ready?'Listening here':'Starting here')+(g.member?' · '+g.member:''):'Local gateway off';
  const start=c?remoteBtn('gateway','Start here','class="btn" data-choice="start" '+disabled):'';
  const head=remoteBand(remoteState(status,g?.ready?'':'muted')+'<span>'+esc(trafficTLS(c))+'</span>'+
    (c?.https&&gatewayNames(c).length?'<span>Certificate generation '+Number(t.certificate_generation||0)+'</span>':'')+
    (stop||start),!!g?.error);
  const tls=c?.https&&gatewayNames(c).length?remoteBtn('rotatecert','Rotate TLS','class="btn" '+disabled):'';
  const controls='<div class="traffic-tools"><h2>HTTP routes</h2>'+tls+(c?remoteBtn('editroute','Add path','class="btn" '+disabled):'')+'</div>';
  const routes=c?remoteTable([['Domain &amp; path',32],['Service',17],['Canary',20],['Limit per client',31]],c.routes.map((r,i)=>[
    remoteBtn('editroute',esc(r.host),'class="node" data-index="'+i+'" '+disabled)+'<small>'+esc(r.path)+'</small>',
    esc(r.service),esc(routeSplit(r)),esc(routeLimit(r))
  ]))+remoteNote('Select a domain to edit a route. Add domains and listeners through Deploy project.'):
    remoteNote('Deploy a locker.toml with cluster.ingress to serve HTTP or HTTPS.');
  const services=Object.entries(t.services||{});
  const serviceTable=services.length?remoteTable([['Service',30],['Ready',17],['Active',16],['Demand',18],['Suggested',19]],services.map(([name,s],i)=>[
    remoteBtn('backends',esc(name),'data-index="'+i+'"'),s.ready+' / '+s.replicas,
    s.backends.reduce((n,b)=>n+(b.traffic?.active||0),0),(s.demand_milli/1000).toFixed(2),s.suggested
  ]))+remoteNote('Select a service for live connections and demand by replica.'):remoteNote('No services with published ports.');
  const listeners=c?[c.http&&'HTTP '+c.http,c.https&&'HTTPS '+c.https,c.redirect_https&&'HTTPS redirect',...gatewayNames(c).map(n=>n+' '+c.gateways[n])].filter(Boolean).join(' · '):'';
  return head+(g?.error?remoteNote(g.error):'')+(t.controls!==1?remoteNote('Upgrade the voters to manage traffic.'): '')+
    (listeners?'<div class="traffic-sockets">'+esc(listeners)+'</div>':'')+controls+routes+
    '<div class="traffic-tools"><h2>Service traffic</h2>'+remoteBtn('balance',balanceNames[t.balance]||'Balancing','class="btn" '+(!t.balance?'disabled':disabled))+'</div>'+serviceTable;
}
function editRoute(t,i){
  const c=t.ingress, r=c.routes[i], add=!r;
  const eligible=remote.data.services.filter(s=>s.ports?.length===1);
  const services=eligible.map(s=>trafficOption(s.name,s.name,r?.service)).join('');
  const candidates=eligible.filter(s=>s.probed&&!s.stateful).map(s=>trafficOption(s.name,s.name,r?.canary)).join('');
  const hosts=domainNames(c).map(h=>trafficOption(h,h,r?.host)).join('');
  const input=(text,id,value,max)=>'<label>'+text+'<input type="number" min="0" step="1" id="'+id+'" max="'+max+'" value="'+Number(value||0)+'"></label>';
  const removable=r&&c.routes.filter(v=>v.host===r.host).length>1;
  dialog(add?'Add path':'Edit route','<div class="traffic-form"><label>Domain<select id="route-domain">'+hosts+'</select></label>'+
    '<label>Path prefix<input id="route-path" maxlength="512" value="'+escapeHTML(r?.path||'/')+'"></label>'+
    '<label>Service<select id="route-service">'+services+'</select></label>'+
    '<label>Canary<select id="route-canary"><option value="">Off</option>'+candidates+'</select></label>'+
    input('Canary share (%)','route-percent',r?.canary_percent,100)+input('Requests per second','route-rate',r?.rate_per_second,100000)+
    input('Burst','route-burst',r?.burst,100000)+'</div><small>Zero rate means unlimited. Zero burst uses the rate. Both canary services need health checks and no volumes.</small>'+
    (removable?remoteBtn('removeroute','Remove path'):'')+'<small>Keep locker.toml in sync before redeploying.</small>','reviewtraffic','Preview');
}
function readRoute(i){
  const get=id=>$('#route-'+id).value;
  const canary=get('canary')||null;
  const number=id=>{
    const el=$('#route-'+id);
    if(!el.checkValidity())throw Error('Check the numeric limits.');
    return Number(el.value);
  };
  return {kind:'set',index:Number.isInteger(i)?i:null,route:{host:get('domain'),path:get('path'),service:get('service'),canary,
    canary_percent:canary?number('percent'):0,rate_per_second:number('rate')||null,burst:number('burst')||null}};
}

function gatewayDialog(m,start){
  const config=m.t.ingress, names=gatewayNames(config), esc=escapeHTML;
  const endpoints=start?[config.http,config.https].filter(Boolean).join(' · '):'';
  const select=start&&names.length?'<label class="remote-input">Gateway<select id="gateway-member">'+names.map(n=>trafficOption(n,n+' · '+config.gateways[n])).join('')+'</select></label>':'';
  const body=start?'<p>Open '+esc(endpoints)+' on this computer. Non-loopback addresses can accept external connections. Quitting Desktop closes these listeners.</p>'+
    '<div class="remote-diff"><b>'+esc(trafficTLS(config))+'</b><small>'+esc(domainNames(config).join(', '))+'</small></div>'+select+
    (config.tls!=='local'?'<p>This may request a public certificate through ACME using the terms accepted in locker.toml.</p>':''):
    '<p>Close the gateway started by this Desktop. Active connections here will end. Other gateways and workloads keep running.</p>';
  dialog(start?'Start a gateway here':'Stop the local gateway',body+'<label class="remote-input">Type '+esc(m.project)+'<input id="gateway-confirm" autocomplete="off" spellcheck="false"></label>',
    'confirmgateway',start?'Start gateway':'Stop gateway');
  const input=$('#gateway-confirm'), submit=$('[data-act="confirmgateway"]');
  input.oninput=()=>{submit.disabled=input.value!==m.project};
  input.oninput();
  input.focus();
}
function trafficAction(op,i,choice){
  if(op==='offgateway'){
    const p=remote.list.profiles[i];
    if(p?.listening){
      const m=remote.editor={project:p.name,index:i,revision:remote.list.revision,fromList:true,t:{}};
      return gatewayDialog(m,false);
    }
    return;
  }
  if(op==='confirmgateway'&&remote.editor?.fromList){
    const {index,revision}=remote.editor;
    remote.editor=null;
    const confirm=$('#gateway-confirm').value;
    return perform('Stopping gateway…',async token=>{
      await request('stopgateway',{index,revision,confirm});
      await openRemotes(token);
    });
  }
  const d=remote.data, t=d?.traffic;
  if(!t)return;
  if(op==='backends'){
    const [name,s]=Object.entries(t.services)[i];
    return dialog(name+' · Replicas',s.backends.map(b=>'<div class="item"><b>'+escapeHTML(b.node)+' · #'+b.replica+
      '</b><small>'+(b.ready?'Ready':'Waiting')+' · '+b.traffic.active+' active · '+(b.traffic.demand_milli/1000).toFixed(2)+' demand</small></div>').join(''));
  }
  if(['editroute','balance','rotatecert','gateway'].includes(op)){
    const start=choice==='start';
    if((op!=='gateway'||start)&&(remote.stale||remote.submitted||d.pending||t.controls!==1))return;
    const m=remote.editor={index:remote.index,revision:d.revision_id,project:d.project,t,op,i,start};
    if(op==='gateway')return gatewayDialog(m,start);
    if(op==='editroute')return editRoute(t,i);
    if(op==='balance')return dialog('Load balancing','<label class="remote-input">Strategy<select id="balance-mode">'+
      Object.entries(balanceNames).map(([key,label])=>trafficOption(key,label,t.balance)).join('')+
      '</select></label><p>Apply to all published services. Update cluster.balance in locker.toml to keep the change on redeploy.</p>','reviewtraffic','Preview');
    return dialog('Rotate shared TLS','<p>Request a new shared leaf certificate for '+escapeHTML(domainNames(t.ingress).join(', '))+
      '. The current certificate stays in use during renewal. Save the new tls_revision in locker.toml.</p>','reviewtraffic','Preview');
  }
  const m=remote.editor;
  if(!m||m.index!==remote.index||m.revision!==d.revision_id)return;
  remote.editor=null;
  if(op==='confirmgateway'){
    const confirm=$('#gateway-confirm').value, instance=$('#gateway-member')?.value;
    return perform('Updating gateway…',async token=>{
      await request(m.start?'startgateway':'stopgateway',{confirm,instance,index:m.index,revision:m.start?m.revision:remote.list.revision});
      await pollRemote(token);
    });
  }
  return perform('Reviewing traffic…',async()=>{
    const change=op==='removeroute'?{kind:'remove',index:m.i}:m.op==='editroute'?readRoute(m.i):
      m.op==='balance'?{kind:'balance',mode:$('#balance-mode').value}:{kind:'rotate'};
    const plan=await request('reviewtraffic',{index:m.index,revision:m.revision,change});
    reviewRemote(plan);
    remote.intent.traffic=true;
  });
}
