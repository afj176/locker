'use strict';
// These views share a single guest snapshot. A destructive confirmation captures
// its revision and row, never a name inferred from the visible table text.
const addLabels = {projects:'Open project',images:'Pull image',volumes:'Create volume'};
const emptyViews = {
  projects:'Open one or more locker.toml or Docker Compose files to get started.',
  images:'Pull a public image or build a service to add it here.',
  volumes:'Named volumes stay here after their projects stop. Bind mounts belong to their host folders.',
  networks:'Start a project to see its private network. Locker creates and releases bridges with the project.'
};
const emptyArt = {projects:'carry-container',images:'carry-container',volumes:'nap',networks:'plug-in'};
let pendingResource;
const find = $('#find');
find.oninput = renderInventory;

async function readCatalog(token) {
  const data = await request('catalog');
  if (token !== generation) return;
  inventory = data;
  lastCatalog = Date.now();
  renderProjects();
  if (page) {
    renderInventory();
    connection('Connected','');
    if (problem && !operationError) notice();
  }
}
async function openPage(token, next) {
  if(page==='remotes')stopWatch();
  resetTools();
  page = next;
  expanded = false;
  drawer();
  renderProjects();
  if (page==='remotes') return openRemotes(token);
  if (setupBlocks()) return renderSetup();
  $('#catalog-title').textContent = cap(page);
  $('#add').hidden = !addLabels[page];
  $('#add').textContent = addLabels[page] || '';
  find.value = '';
  find.placeholder = 'Search ' + page;
  find.setAttribute('aria-label',find.placeholder);
  $('#inventory').scrollTop = 0;
  $('#catalog-summary').textContent = 'Checking local runtime…';
  $('#inventory').replaceChildren();
  if (inventory) renderInventory();
  await readCatalog(token);
}
function networkRows() {
  const rows = [];
  inventory.projects.forEach((project,index) => {
    const groups = new Map();
    for (const s of project.instances) {
      if (s.isolated) continue;
      const nets = s.addresses ? Object.entries(s.addresses) :
        project.network_revision ? [['Project loopback','127.0.0.1']] : [];
      for (const [name,ip] of nets) {
        if (!groups.has(name)) groups.set(name,{name,index,project:project.project,
          bridge:!!s.addresses,paused:project.paused?.includes(name),members:[]});
        groups.get(name).members.push({name:s.name,ip,aliases:s.aliases?.[name] || [],state:s.state});
      }
    }
    rows.push(...groups.values());
  });
  return rows;
}
function renderInventory() {
  if (!page || !inventory) return;
  const {files, projects, images, volumes} = inventory;
  const esc = escapeHTML, query = find.value.toLowerCase().trim();
  const matches = (...values) => values.join(' ').toLowerCase().includes(query);
  const pair = (first,second,op,i) => {
    const body = `<b title="${esc(first)}">${esc(first)}</b><small title="${esc(second)}">${esc(second)}</small>`;
    return op ? `<button class="pair" data-act="${op}" data-index="${i}">${body}</button>` : `<div class="pair">${body}</div>`;
  };
  const state = (kind,label) => `<div class="state">${dot(kind)}${esc(label)}</div>`;
  const action = (op,i,text,disabled=false) => `<button data-act="${op}" data-index="${i}" ${disabled?'disabled':''}>${text}</button>`;
  const rows = [];
  let columns, summary, note = '';
  if (page==='projects') {
    columns = [['Project',39],['Source',19],['Status',18],['Services',12],['',12]];
    const count = projects.filter(p=>p.active).length;
    summary = `${count} active · ${paths.length} saved ${paths.length===1?'file':'files'}`;
    const add = (name,file,p,i) => {
      const source = file ? /\.toml$/i.test(paths[i]) ? 'Locker' : 'Compose' : 'Runtime';
      const status = file?.error ? state('bad',file.error) : p?.unavailable ? state('amber','Busy') :
        p?.legacy ? state('amber','Legacy') : !p ? state('muted','Stopped') :
        p.instances.some(s=>['unhealthy','exited','restarting'].includes(s.state)) ? state('amber','Attention') :
        p.instances.every(s=>s.state==='stopped') ? state('muted','Parked') : state('','Active');
      if (!matches(name,source,file ? paths[i] : '',p?.active?'active':'stopped')) return;
      const services = p?.active && !p.legacy ? p.instances.length : file?.services ?? '—';
      rows.push(`<tr><td>${pair(name,file?shortPath(paths[i]):'No saved file')}</td><td>${source}</td><td>${status}</td><td>${services}</td>
        <td>${action(file?'select':'attach',i,'Open',!file && !p.active)}</td></tr>`);
    };
    files.forEach((f,i) => add(f.project||folder(paths[i]),f,projects.find(p=>p.project===f.project),i));
    projects.forEach((p,i) => {if(!files.some(f=>f.project===p.project)) add(p.project,null,p,i)});
    note = 'Open locker.toml or Docker Compose files. Files with the same project name share one supervisor.';
  } else if (page==='images') {
    columns = [['Image',45],['Source',15],['Status',17],['',23]];
    summary = `${images.length} ${images.length===1?'reference':'references'} · ${images.filter(r=>r.busy).length} in use`;
    images.forEach((r,i) => {
      if (!matches(r.name,r.manifest,r.local?'build':'registry')) return;
      rows.push(`<tr><td>${pair(r.name.replace(/^docker\.io\/(library\/)?/,''),r.manifest,'imageinfo',i)}</td>
        <td>${r.local?'Build':'Registry'}</td><td>${r.busy==null?state('bad','Missing'):r.busy?state('','In use'):state('muted','Idle')}</td>
        <td>${action('verify',i,'Verify')}${action('untag',i,'Untag',r.busy!==false)}</td></tr>`);
    });
    note = 'Verify checks the cached image offline. Untag removes the reference and keeps shared layers.';
  } else if (page==='volumes') {
    columns = [['Volume',28],['Project',26],['Usage',30],['',16]];
    summary = `${volumes.length} local named ${volumes.length===1?'volume':'volumes'}`;
    volumes.forEach((r,i)=>{
      const owner = projects.find(p=>p.project===r.project);
      const mounts = owner?.instances.flatMap(s=>s.volumes.filter(v=>v.name===r.name).map(v=>s.name+' '+v.target)) ?? [];
      if (!matches(r.name,r.project,...mounts)) return;
      rows.push(`<tr><td>${pair(r.name,'Named','volumeinfo',i)}</td><td class="truncate">${esc(r.project)}</td>
        <td>${mounts.length?pair('Attached',mounts.join(', ')):owner?state('amber','Protected'):state('muted','Retained')}</td>
        <td>${action('removevolume',i,'Delete',!!owner)}</td></tr>`);
    });
    note = 'Stop the owning project before changing named volumes. Host bind mounts and cluster storage are excluded.';
  } else {
    const nets = networkRows();
    columns = [['Network',26],['Project',23],['Members',20],['Status',16],['',15]];
    summary = `${nets.length} project ${nets.length===1?'network':'networks'} · ${nets.filter(r=>r.paused).length} paused`;
    nets.forEach((r,i) => {
      if (!matches(r.name,r.project,...r.members.map(s=>s.name+' '+s.ip+' '+s.aliases.join(' ')))) return;
      rows.push(`<tr><td>${pair(r.name,r.bridge?'Bridge':'Shared')}</td><td class="truncate">${esc(r.project)}</td>
        <td>${action('members',i,r.members.length+' '+(r.members.length===1?'service':'services'))}</td>
        <td>${r.paused?state('amber','Paused'):state('','Active')}</td>
        <td>${r.bridge?action(r.paused?'resumebridge':'pausebridge',i,r.paused?'Resume':'Pause'):'—'}</td></tr>`);
    });
    note = 'Edit the project file and review changes to add or remove networks. Only private bridges can be paused.';
    if (projects.some(p=>!p.network_revision)) note += ' Some supervisors cannot report networks. Check the Projects view.';
  }
  $('#catalog-summary').textContent = summary;
  const body = rows.length ? `<table><thead><tr>${columns.map(([label,w])=>`<th style="width:${w}%">${label}</th>`).join('')}</tr></thead><tbody>${rows.join('')}</tbody></table>` :
    `<div class="empty">${query?'<img src="assets/pip-investigate.webp" alt="">No matching '+page+'.':'<img src="assets/pip-'+emptyArt[page]+'.webp" alt=""><h2>No '+page+' yet</h2>'+emptyViews[page]}</div>`;
  const html = body + ((rows.length || page==='networks') ? `<p class="note">${note}</p>` : '');
  const panel = $('#inventory');
  if (panel.innerHTML !== html) {
    const focused = panel.contains(document.activeElement) ? document.activeElement.dataset : null;
    panel.innerHTML = html;
    if (focused) panel.querySelector(`[data-act="${focused.act}"][data-index="${focused.index}"]`)?.focus({preventScroll:true});
  }
}
function libraryAction(button, op) {
  if (button.dataset.page) return perform('',t=>openPage(t,button.dataset.page));
  if (op==='retry' || op==='refreshlist') return perform('Refreshing…',readCatalog);
  if (op==='add' && page==='projects') return $('#open').click();
  if (!inventory) return;
  if (op==='submitresource') {
    const {action,args} = pendingResource;
    if ($('#value')) args.value = $('#value').value.trim();
    if ($('#project')) args.project = $('#project').value.trim();
    return runResource(action,args);
  }
  const index = Number(button.dataset.index);
  const args = {revision:inventory.revision,index:Number.isInteger(index)?index:undefined};
  const confirm = (action,title,body,label) => {
    pendingResource = {action,args};
    dialog(title,body,'submitresource',label);
    $('#content input')?.focus();
  };
  const input = (label,id,placeholder) => `<label class="field">${label}<input id="${id}" autocomplete="off" spellcheck="false" placeholder="${placeholder}"></label>`;
  if (op==='add' && page==='images') return confirm('pull','Pull image',
    input('Public Docker Hub reference','value','alpine:3.22')+'<p>Locker verifies the downloaded layers. Running services keep their current image.</p>','Pull image');
  if (op==='add' && page==='volumes') return confirm('createvolume','Create volume',
    input('Stopped project name','project','mailroom')+input('Volume name','value','data')+'<p>Mount this name in the project file to use it.</p>','Create volume');
  if (op==='verify') return runResource(op,args);
  const esc = escapeHTML;
  if (op==='imageinfo') {
    const r = inventory.images[index];
    const names = inventory.images.filter(other=>other.manifest===r.manifest).map(other=>other.name);
    const uses = inventory.projects.flatMap(p=>p.instances.filter(s=>s.manifest===r.manifest).map(s=>p.project+' / '+s.name));
    return dialog('Image details',`<b>${esc(r.name)}</b>
      <div class="item">Platform manifest<small>${esc(r.manifest)}</small></div>
      <div class="item">Source digest<small>${esc(r.source)}</small></div>
      <div class="item">Local references<small>${esc(names.join(', '))}</small></div>
      <div class="item">Used by<small>${esc(uses.join(', ') || (r.busy?'Active lease':'No reported services'))}</small></div>`);
  }
  if (op==='volumeinfo') {
    const r = inventory.volumes[index];
    const owner = inventory.projects.find(p=>p.project===r.project);
    const mounts = owner?.instances.flatMap(s=>s.volumes.filter(v=>v.name===r.name).map(v=>
      `<div class="item"><b>${esc(s.name)}</b> · ${v.read_only?'Read only':'Read/write'}<small>${esc(v.target)}</small></div>`));
    return dialog(r.project+' / '+r.name,mounts?.join('') ||
      (owner?'No mounts reported. The project still holds this volume.':'Retained on disk. Refer to this name in the project file to mount it again.'));
  }
  if (op==='untag') {
    const row = inventory.images[index];
    return confirm(op,'Remove image reference?',`<p><b>${esc(row.name)}</b></p><p>${esc(row.manifest)}</p><p>Shared layers stay cached. The next start may need a pull or rebuild.</p>`,'Untag');
  }
  if (op==='removevolume') {
    const row = inventory.volumes[index], target = row.project+'/'+row.name;
    confirm(op,'Delete volume permanently?',`<p class="danger">All data in <b>${esc(target)}</b> will be lost.</p>`+input('Type '+esc(target)+' to confirm','value','project/volume'),'Delete volume');
    const submit = $('[data-act=submitresource]');
    submit.disabled = true;
    $('#value').oninput = e => {submit.disabled = e.target.value !== target};
    return;
  }
  if (['members','pausebridge','resumebridge'].includes(op)) {
    const row = networkRows()[index];
    args.index = row.index;
    args.value = row.name;
    const title = row.project+' / '+row.name;
    const members = row.members.map(s=>`<div class="item"><b>${esc(s.name)}</b> · ${esc(s.state)}<small>${esc([s.ip,...s.aliases].join(' · '))}</small></div>`).join('');
    if (op==='members') return dialog(title,members);
    if (op==='resumebridge') return runResource(op,args);
    confirm(op,'Pause '+title+'?',members+'<p>This interrupts traffic on this bridge. Other networks and separate outbound links stay available. Resume it before applying project changes.</p>','Pause network');
  }
}
function runResource(op,args) {
  const labels = {verify:['Verifying image…','Image verified'],pull:['Pulling image…','Image ready'],
    untag:['Removing reference…','Reference removed'],createvolume:['Creating volume…','Volume created'],
    removevolume:['Deleting volume…','Volume deleted'],pausebridge:['Pausing bridge…','Bridge paused'],resumebridge:['Resuming bridge…','Bridge resumed']};
  return perform(labels[op][0],async token=>{
    await request(op,args);
    await readCatalog(token);
    $('#catalog-summary').textContent = labels[op][1]+' · '+$('#catalog-summary').textContent;
  });
}
