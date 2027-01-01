'use strict';
const $ = selector => document.querySelector(selector);
const all = selector => document.querySelectorAll(selector);
const escapeHTML = value => String(value ?? '').replace(/[&<>"']/g, c =>
  ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'}[c]));
const cap = s => s.charAt(0).toUpperCase() + s.slice(1);
const icon = name => `<i data-icon="${name}"></i>`;
const dot = (kind = '') => `<span class="dot ${kind}"></span>`;
function icons() {
  for (const i of all('i[data-icon]:not([style])')) {
    i.style.setProperty('--image', `url("assets/${i.dataset.icon}.svg")`);
    i.setAttribute('aria-hidden', 'true');
  }
}

let sequence = 0;
const waiting = new Map();
function request(op, args = {}) {
  return new Promise((resolve, reject) => {
    const id = ++sequence;
    waiting.set(id, {resolve, reject});
    window.ipc.postMessage(JSON.stringify({id, op, ...args}));
  });
}
window.reply = ({id, error, result}) => {
  const callback = waiting.get(id);
  if (!callback) return;
  waiting.delete(id);
  if (error) callback.reject(new Error(error));
  else callback.resolve(result);
};

let paths = [], plan, preview, live, view = 'services', working = false, polling = false;
let page = 'projects', inventory, detached = false, lastCatalog = 0;
let generation = 0, lastRefresh = 0, timer, interval = Number(localStorage.interval) || 2000;
let operationError = false;
let historyByName = new Map(), panelHTML = '', problem = '';
const logged = new Map(), rows = [];
const modal = $('dialog'), logs = $('#logs'), lines = $('#lines');
const changes = () => (preview?.changes ?? []).filter(s => s.action !== 'keep');
const folder = path => path.split(/[/\\]/).at(-2) || 'Project';
const shortPath = path => path.split(/[/\\]/).slice(-3).join('/');
const formatMiB = bytes => bytes == null ? '—' : String(Math.round(bytes / 1048576 * 10) / 10);
const stateColor = state => ['running','healthy'].includes(state) ? '' :
  ['stopped','exited','completed','unknown'].includes(state) ? 'muted' : state === 'unhealthy' ? 'bad' : 'amber';
const projectInstances = () => (live?.active && !live.legacy ? live.instances : (plan?.steps.flat() ?? []))
  .slice().sort((a,b) => b.ports.length - a.ports.length || a.name.localeCompare(b.name));
const inactive = () => live && !live.legacy ? 'stopped' : 'unknown';

function notice(message = '', retry = false) {
  problem = retry ? message : '';
  $('#notice').hidden = !message;
  $('#notice').innerHTML = message ? `${icon(retry ? 'warning' : 'pulse')}<span>${escapeHTML(message)}</span>${retry ?
    '<button data-act="retry">Retry</button><button data-act="dismiss" aria-label="Dismiss">'+icon('x')+'</button>' : ''}` : '';
  icons();
}
function connection(text, color) {
  const el = $('#connection');
  el.classList.toggle('online', color === '');
  el.innerHTML = dot(color) + text;
}
function renderProjects() {
  for (const b of all('[data-page]')) b.setAttribute('aria-current',String(page === b.dataset.page));
  $('#recent').innerHTML = paths.map((path, i) => {
    const current = !i && !page && !detached;
    const name = (current && plan?.project) || inventory?.files[i]?.project || folder(path);
    const status = current ? live : inventory?.projects.find(p => p.project === name);
    return `<button data-act="select" data-index="${i}" title="${escapeHTML(path)}" aria-current="${current}">${icon('folder')}<span>${escapeHTML(name)}</span>${status?.active ? dot(status.legacy?'amber':'') : ''}</button>`;
  }).join('');
  icons();
}
function renderHeader() {
  const count = changes().length;
  $('#name').textContent = plan?.project ?? folder(paths[0]);
  $('#file span').textContent = detached ? 'Runtime only' : shortPath(paths[0]);
  $('#file').title = 'Open folder • ' + paths[0];
  $('#file').disabled = !plan || detached;
  if (detached) $('#file').title = 'Open the project file to review changes';
  $('#legacy').hidden = !live?.legacy && !live?.paused?.length;
  if (live?.paused?.length) $('#legacy').textContent = 'Paused networks · '+live.paused.join(', ')+'. Resume in Networks before applying changes.';
  if (live?.legacy) $('#legacy').textContent = detached ?
    'This older supervisor cannot report service details. Open the project file before stopping it if you need to start it again.' :
    'This project uses an older supervisor. Services below come from the file. Stop and review the project before starting it again to enable live stats.';
  $('#review').hidden = detached || !!live?.legacy;
  $('#review').disabled = !plan;
  $('#review').innerHTML = (count ? dot('amber') : '') +
    (live && !live.active && count ? 'Review & start' : count === 1 ? 'Review change' : 'Review changes');
  $('#down').hidden = !live?.active;
}
function renderPanel() {
  const services = projectInstances();
  for (const tab of all('[data-tab]')) tab.setAttribute('aria-pressed', String(tab.dataset.tab === view));
  const table = (cols, cells) => `<table><thead><tr>${cols.map(([title,w]) =>
    `<th style="width:${w}%">${title}</th>`).join('')}</tr></thead><tbody>${cells.join('')}</tbody></table>`;
  const button = (action, label, graphic, name) => {
    const text = escapeHTML(label + ' ' + name);
    return `<button data-act="${action}" data-service="${escapeHTML(name)}" title="${text}" aria-label="${text}">${icon(graphic)}</button>`;
  };
  const service = s => `<div class="service">${icon(s.volumes.length ? 'database' : 'cube')}<span>
    <b>${escapeHTML(s.name)}</b>${changes().some(c => c.service === s.service) ? dot('amber') : ''}
    <small title="${escapeHTML(s.image)}">${escapeHTML(s.image)}</small></span></div>`;
  const cpu = s => {
    const n = historyByName.get(s.name)?.at(-1)?.cpu;
    return `<div class="cpu"><span>${n == null ? '—' : n.toFixed(1)+'%'}</span>
      <canvas aria-hidden="true" data-graph="${escapeHTML(s.name)}"></canvas></div>`;
  };
  const memory = s => `${formatMiB(s.memory_bytes)} / ${s.memory_mb ?? '—'} MiB`;
  let html = '';
  if (view === 'volumes') {
    const volumes = services.flatMap(s => s.volumes.map(v => [s,v]));
    html = volumes.length ? table([['Volume',29], ['Service',23], ['Mount path',30], ['Access',18]],
      volumes.map(([s,v]) => `<tr><td class="truncate">${icon('database')} ${escapeHTML(v.name)}</td><td>${escapeHTML(s.name)}</td>
        <td class="truncate" title="${escapeHTML(v.target)}"><code>${escapeHTML(v.target)}</code></td><td>${v.read_only ? 'Read only' : 'Read/write'}</td></tr>`)) :
      '<p class="summary">No volumes mounted in this project.</p>';
  } else if (view === 'resources') {
    html = table([['Service',30],['CPU',19],['Limit',12],['Memory',23],['Tasks',16]],
      services.map(s => `<tr><td>${service(s)}</td><td>${cpu(s)}</td><td>${s.cpus == null ? '—' : s.cpus+(s.cpus===1?' core':' cores')}</td><td>${memory(s)}</td>
        <td>${s.tasks ?? '—'} / ${s.pids ?? '—'}</td></tr>`)) +
      '<div class="summary">CPU is measured per logical core. Memory and tasks show usage against limits.</div>';
  } else if (services.length) {
    html = table([['Service',26.3],['Status',15],['Port',12.8],['CPU',17.5],['Memory',15.6],['',12.8]],
      services.map(s => {
        const state = s.state ?? inactive();
        const ports = s.ports.map(p => s.pid ?
          `<button data-act="visit" data-port="${p.host}" class="port" title="Open localhost:${p.host} → ${p.container}">${p.host}${icon('arrow-up-right')}</button>` :
          `<span>${p.host}</span>`).join(' ') || 'Private';
        const controls = !live?.active || live.legacy ? '' : s.pid || state === 'restarting' ?
          button('restart','Restart','arrow-clockwise',s.name) + button('stop','Stop','stop',s.name) : button('start','Start','play',s.name);
        return `<tr><td>${service(s)}</td><td><div class="state">${dot(stateColor(state))}${escapeHTML(cap(state))}</div></td>
          <td>${ports}</td><td>${cpu(s)}</td><td>${memory(s)}</td>
          <td><div class="buttons">${controls}${button('details','Details for','dots-three',s.name)}</div></td></tr>`;
      }));
  } else if (plan) html = '<p class="summary">No services defined in this project.</p>';
  if (html !== panelHTML) {
    const focused = document.activeElement;
    const panel = $('#table');
    const restore = panel.contains(focused);
    panel.innerHTML = panelHTML = html;
    icons();
    if (restore) [...panel.querySelectorAll('button')].find(b => b.title === focused.title)?.focus({preventScroll:true});
  }
  $('#graphs').hidden = view !== 'resources';
  syncTools(services);
  drawGraphs();
  const options = '<option value="">All services</option>' + [...new Set([...services.map(s=>s.name),...logged.keys()])].map(
    name => `<option>${escapeHTML(name)}</option>`).join('');
  if ($('#filter').innerHTML !== options) {
    const value = $('#filter').value;
    $('#filter').innerHTML = options;
    $('#filter').value = value;
  }
}
function drawGraphs() {
  if (view === 'resources') renderGraphs();
  for (const canvas of all('[data-graph]')) {
    const samples = (historyByName.get(canvas.dataset.graph) ?? []).slice(-32).map(p=>p.cpu).filter(n=>n!=null);
    const w = canvas.width = Math.round(canvas.clientWidth * devicePixelRatio);
    const h = canvas.height = Math.round(canvas.clientHeight * devicePixelRatio);
    if (samples.length < 2 || !w || !h) continue;
    const ctx = canvas.getContext('2d'), max = Math.max(1,...samples);
    ctx.beginPath();
    samples.forEach((value,i) => ctx.lineTo(w*i/(samples.length-1), h*(.88-.76*value/max)));
    ctx.lineJoin='round'; ctx.strokeStyle='#15842b'; ctx.lineWidth=1.8*devicePixelRatio; ctx.stroke();
    ctx.lineTo(w,h); ctx.lineTo(0,h); ctx.closePath();
    ctx.fillStyle='#36bf3525'; ctx.fill();
  }
}

let collapsed = localStorage.collapsed === 'true', expanded = false, paused = false;
let height = Number(localStorage.height);
function drawer() {
  logs.classList.toggle('collapsed', collapsed);
  logs.classList.toggle('max', expanded);
  $('#workspace').hidden = !!page || expanded;
  const watching = page==='remotes' && !!remote.watch;
  logs.hidden = !!page && !watching;
  $('#remote-target').hidden = $('[data-act=stopwatch]').hidden = !watching;
  $('[data-tool=files]').hidden = watching;
  if (watching) $('#remote-target').textContent = $('#remote-target').title = remote.watch.label;
  $('#catalog').hidden = !page || page === 'remotes';
  $('#remotes').hidden = page !== 'remotes' || expanded;
  $('#setup').hidden = !setupBlocks();
  if (setupBlocks()) $('#workspace').hidden = $('#catalog').hidden = logs.hidden = true;
  $('#runtime-label').textContent = page === 'remotes' ? 'Remote' : 'Local runtime';
  $('#toggle').setAttribute('aria-expanded', String(!collapsed));
  $('#toggle').innerHTML = icon(collapsed ? 'caret-up' : 'caret-down');
  showTool();
  const tool = (act, name, image) => {
    const el = $('button[data-act="'+act+'"]');
    el.title = name;
    el.setAttribute('aria-label', name);
    el.innerHTML = icon(image);
  };
  tool('expand', expanded ? 'Restore panel' : 'Expand panel', expanded ? 'arrows-in-simple' : 'arrows-out-simple');
  tool('pause', paused ? 'Resume logs' : 'Pause logs', paused ? 'play' : 'pause');
  $('[data-act=pause]').setAttribute('aria-pressed', String(paused));
  const size = Math.min(height || innerHeight*(toolView === 'logs' ? .275 : .41), innerHeight-245);
  logs.style.setProperty('--height', Math.max(95, size)+'px');
  $('#grip').hidden = expanded;
  $('#grip').setAttribute('aria-valuenow',Math.round(100*size/innerHeight));
  if (view === 'resources' && !expanded) requestAnimationFrame(drawGraphs);
  icons();
}
function resizeLogs(value) {
  height = Math.round(Math.min(innerHeight-245,Math.max(95,value)));
  drawer();
}
const grip = $('#grip');
grip.onpointerdown = event => {
  if (event.button !== 0) return;
  grip.setPointerCapture(event.pointerId);
  document.body.style.userSelect = 'none';
};
grip.onpointermove = e => { if (grip.hasPointerCapture(e.pointerId)) resizeLogs(innerHeight - e.clientY); };
grip.onlostpointercapture = () => { localStorage.height = height; document.body.style.userSelect = ''; };
grip.onkeydown = e => {
  if (['ArrowUp','ArrowDown'].includes(e.key)) {
    e.preventDefault();
    resizeLogs(logs.offsetHeight + (e.key === 'ArrowUp' ? 20 : -20));
    localStorage.height = height;
  }
};
window.onresize = () => { drawer(); drawGraphs(); };
function ingest(data) {
  const time = new Date(data.sample_ms).toTimeString().slice(0,8);
  let dirty = false;
  for (const s of data.instances) {
    const prev = live?.instances.find(v => v.name === s.name);
    sampleUsage(historyByName, data.sample_ms, live?.sample_ms, interval, s, prev);
    if (s.log_error) {
      if (prev?.log_error !== s.log_error) {
        rows.push(logRow(data.sample_ms,time,s,'Log unavailable • '+s.log_error));
        dirty = true;
      }
      continue;
    }
    if (s.log == null) continue;
    const tail = logged.get(s.name);
    const recreated = tail && s.pid && s.pid !== tail.pid && !s.restarts && !plan?.steps.flat().find(r=>r.name === s.name)?.rolling;
    const offset = recreated ? 0 : tail?.end ?? 0;
    logged.set(s.name, {end:s.log_end, pid:s.pid ?? tail?.pid});
    if (offset === s.log_end) continue;
    const fresh = s.log_end < offset ? s.log_end : s.log_end - offset;
    const bytes = new TextEncoder().encode(s.log);
    if (offset && fresh > bytes.length) rows.push(logRow(data.sample_ms,time,s,'… earlier output skipped …'));
    const output = new TextDecoder().decode(bytes.slice(-fresh || bytes.length));
    for (const text of output.replace(/\r?\n$/, '').split(/\r?\n/).slice(-1600)) {
      const clean = text.replace(/\x1b\[[0-9;]*m/g,'');
      rows.push(logRow(data.sample_ms,time,s,clean));
    }
    dirty = true;
  }
  if (!data.active) { logged.clear(); historyByName.clear(); }
  for (const key of historyByName.keys()) if (!data.instances.some(s=>s.name===key)) historyByName.delete(key);
  live = data;
  if (rows.length > 1600) rows.splice(0,rows.length-1600);
  if (dirty || !rows.length || +$('#age').value) renderLogs();
}
// Log display and filtering live in filters.js.

function dialog(title, body, action, label) {
  $('#dialog-title').textContent = title;
  $('#content').innerHTML = body;
  $('.dialog-actions').innerHTML = action ?
    `<button data-act="close">Cancel</button><button class="primary btn" data-act="${action}">${label}</button>` :
    '<button class="btn" data-act="close">Done</button>';
  modal.showModal();
  icons();
}
function describeChange(change) {
  const old = live.instances.filter(s => s.service === change.service);
  const next = plan.steps.flat().filter(s => s.service === change.service);
  const details = [];
  if (old.length && next.length) {
    for (const [key, label, units] of [['memory_mb','Memory',' MiB'], ['cpus','CPU',' cores'], ['pids','Tasks',''], ['image','Image','']]) {
      if (old[0][key] !== next[0][key]) details.push(`${label} ${old[0][key]} → ${next[0][key]}${units}`);
    }
    if (old.length !== next.length) details.push(`Replicas ${old.length} → ${next.length}`);
  }
  return [...change.reasons, ...details, change.unresolved, change.rolling && 'Rolling update',
    ['discard','replace'].includes(change.layer) && 'Discard writable layer'].filter(Boolean).join(' • ');
}
function reviewChanges() {
  const list = changes();
  const blockers = [...preview.blockers];
  if (live?.paused?.length && list.length) blockers.push('Resume paused bridges in Networks before applying changes.');
  const reasons = list.map(c => `<div class="item"><b>${escapeHTML(cap(c.action))} ${escapeHTML(c.service)}</b>
    <small>${escapeHTML(describeChange(c))}</small></div>`);
  const volumes = ['attach','detach','retain'].flatMap(k => preview.volumes[k].length ?
    [`<p>${cap(k)} volumes · ${escapeHTML(preview.volumes[k].join(', '))}</p>`] : []);
  const block = blockers.map(b => `<p class="danger">${escapeHTML(typeof b === 'string' ? b : JSON.stringify(b))}</p>`);
  const shared = inventory?.files.filter(f => f.project === plan.project).length > 1;
  const body = (shared ? '<p class="danger">Multiple saved files address this same runtime project. Applying this file affects all of them.</p>' : '') +
    `<p>Project <b>${escapeHTML(plan.project)}</b> · ${escapeHTML(shortPath(paths[0]))}</p>` + [...block,...reasons,...volumes].join('');
  dialog(blockers.length ? 'Resolve before applying' : list.length ? 'Review changes' : 'Project up to date',
    (list.length || blockers.length ? '' : '<p>All services match your file.</p>') + body,
    list.length && !blockers.length ? 'apply' : '', live?.active ? 'Apply changes' : 'Start project');
}
function serviceDetails(name) {
  const s = projectInstances().find(row=>row.name === name);
  if (!s) return;
  const info = {Image:s.image, Status:cap(s.state ?? inactive()), PID:s.pid ?? '—', Restarts:s.restarts ?? '—',
    Networks:s.isolated ? 'Isolated' : s.addresses ? Object.entries(s.addresses).map(([net,ip])=>net+' · '+ip).join(', ') :
      s.networks ? Object.keys(s.networks).join(', ') || 'Default' : live?.network_revision ? 'Project loopback' : '—',
    Ports:s.ports.map(p => p.host+' → '+p.container).join(', ') || 'Private',
    Memory:`${formatMiB(s.memory_bytes)} / ${s.memory_mb} MiB`, Tasks:`${s.tasks ?? '—'} / ${s.pids}`};
  dialog(name, '<dl>'+ Object.entries(info).map(([k,v]) => `<dt>${k}</dt><dd>${escapeHTML(v)}</dd>`).join('')+'</dl>',
    'showlogs','View logs');
  modal.dataset.service = name;
}
async function updates(op = 'updates') {
  const target = $('#updates');
  if (target) target.textContent = op === 'upgrade' ? 'Verifying the signed release…' : 'Checking installation…';
  try {
    const info = await request(op);
    if (!target || target !== $('#updates')) return;
    target.innerHTML = `<strong>Locker Desktop ${escapeHTML(info.running)}</strong>`;
    if (info.package) {
      target.innerHTML += '<small>Installed as a system package. Your package manager updates Locker.</small>';
      return;
    }
    if (!info.managed) {
      target.innerHTML += `<small>${escapeHTML(info.error)}. Updates require an installed Desktop bundle.</small>`;
      return;
    }
    target.innerHTML += `<small>${escapeHTML(info.result)}</small>
        ${info.installed !== info.running ? '<p>Quit Locker and reopen it to use version '+escapeHTML(info.installed)+'.</p>' : ''}
      <div class="update-controls"><label><input type="checkbox" id="automatic" ${info.automatic?'checked':''}> Daily updates</label>
      <button data-act="upgrade" class="btn">Update now</button></div>`;
    $('#automatic').onchange = event => updates(event.target.checked ? 'automatic' : 'manual');
  } catch (e) {
    if (target) target.innerHTML = '<small class="danger">'+escapeHTML(e.message)+'</small><button data-act="updates">Refresh status</button>';
  }
}
function settings() {
  dialog('Settings',`<label>Refresh usage every <select id="interval">${[1,2,5,10].map(n=>
    `<option value="${n*1000}" ${interval===n*1000?'selected':''}>${n} second${n===1?'':'s'}</option>`).join('')}</select></label>
    <p>Close to keep Locker in the tray or menu bar. Quitting Locker leaves your projects running.</p>
    <button class="btn" data-act="reset">Reset panel layout</button>
    <div class="item" id="updates" aria-live="polite"></div>
    <button class="btn" data-act="quit">Quit Locker</button>
    ${!page && !detached && paths.length ? '<p><button data-act="forget" class="danger">Remove current project from recents</button></p><small>Files, running services and volumes are kept.</small>' : ''}`);
  $('#interval').onchange = e => { interval = +e.target.value; localStorage.interval = interval; schedule(); };
  updates();
}

function schedule() {
  clearTimeout(timer);
  const delay = page==='remotes' ? remoteDelay() :
    !page && live?.active && !live.legacy ? interval : Math.max(interval, 8000);
  if (!document.hidden && !working) timer = setTimeout(poll, delay);
}
async function sync(token, refresh, review = false) {
  if (refresh && !detached) {
    const result = await request(review ? 'review' : 'refresh');
    if (token !== generation) return;
    ({plan,preview} = result);
    lastRefresh = Date.now();
    renderHeader();
    renderPanel();
  }
  const data = await request('inspect',{logs:!collapsed && !paused});
  if (token !== generation) return;
  if (detached && !data.active) return openPage(token,'projects');
  const activeChanged = live?.active !== data.active;
  ingest(data);
  renderHeader();
  renderPanel();
  if (activeChanged || refresh) renderProjects();
  if (refresh || Date.now() - lastCatalog > 15000) await readCatalog(token);
  connection('Connected','');
  if (problem && !operationError) notice();
}
async function poll() {
  if (working || polling || modal.open || document.hidden || setupBlocks()) return schedule();
  polling = true;
  const token = generation;
  try {
    if (page==='remotes') await pollRemote(token);
    else if (page) await readCatalog(token);
    else await sync(token, !plan || !detached && Date.now() - lastRefresh > 12000);
  } catch (e) {
    if (token === generation) showError(e);
  } finally {
    polling = false;
    schedule();
  }
}
function showError(e) {
  connection(page==='remotes' ? 'Check remote' : page ? 'Check runtime' : 'Check project','amber');
  notice(e.message,true);
}
async function perform(message, work) {
  if (working) return;
  working = true;
  operationError = false;
  const token = ++generation;
  clearTimeout(timer);
  notice(message);
  try {
    await work(token);
    if(!operationError)notice();
  } catch (e) {
    operationError = true;
    showError(e);
  } finally {
    working = false;
    schedule();
  }
}
async function openProjects(token, op, index) {
  const next = await request(op,{index,revision:inventory?.revision});
  if (!next) return;
  detached = op === 'attach';
  if (!detached) {
    paths = next.paths;
    inventory = undefined;
  }
  if (op === 'init') setup = next.setup || null;
  if(page==='remotes')stopWatch();
  page = next.remote ? 'remotes' : next.overview ? 'projects' : '';
  plan = preview = live = undefined;
  if (detached) plan = {project:next,steps:[]};
  view = 'services';
  expanded = paused = false;
  rows.length = 0;
  logged.clear();
  historyByName.clear();
  resetTools();
  resetFilters();
  $('#scope').value = '';
  lines.replaceChildren();
  drawer();
  renderProjects();
  renderPanel();
  if (setupBlocks()) {
    renderSetup();
    connection('Setup needed','amber');
    // WSL2 is on, so nothing here needs approval. Do it without being asked.
    if (setup === 'runtime' && op === 'init') await finishSetup(token);
    return;
  }
  if (page) return openPage(token,page);
  connection('Checking…','muted');
  renderHeader();
  renderLogs();
  await sync(token,true);
}
const messages = {apply:'Applying changes…', confirm:'Stopping project…', stop:'Stopping service…',
  start:'Starting service…', restart:'Restarting service…'};
document.addEventListener('click', event => {
  const b = event.target.closest('button');
  if (!b) return;
  const op = b.dataset.act;
  if (b.dataset.tool) return switchTool(b.dataset.tool);
  if (!op && !b.dataset.page && !b.dataset.tab) return;
  if (op === 'quit') return window.ipc.postMessage('quit-desktop');
  if (b.dataset.tab) {view = b.dataset.tab; renderPanel(); return}
  if (op === 'close') return modal.close();
  if (op === 'dismiss') return notice();
  if (op === 'settings') return settings();
  if (op === 'updates' || op === 'upgrade') return updates(op);
  if (op === 'details') return serviceDetails(b.dataset.service);
  if (['toggle','expand','search','pause','showlogs','reset'].includes(op)) {
    if (op === 'toggle') {collapsed = !collapsed; expanded = false}
    if (op === 'expand') {expanded = !expanded; collapsed = false}
    if (op === 'pause') paused = !paused;
    if (op === 'reset') {height = 0; localStorage.removeItem('height'); expanded = collapsed = false; modal.close()}
    if (op === 'showlogs') {modal.close(); toolView = 'logs'; collapsed = false; $('#filter').value = modal.dataset.service}
    if (op === 'search') {
      filtersOpen = !filtersOpen || collapsed || toolView !== 'logs';
      toolView = 'logs';
      collapsed = false;
    }
    localStorage.collapsed = collapsed;
    drawer();
    if (op === 'search' && filtersOpen) $('#search').focus();
    renderLogs(true);
    if ((!page || page==='remotes' && remote.watch) && !paused && !collapsed) poll();
    return;
  }
  if (working) return;
  if (op === 'down') return dialog('Stop '+plan.project+'?', '<p>All services will stop and their ports will be released. Writable layers will be discarded. Named volumes are kept.</p>', 'confirm', 'Stop project');
  if (modal.open) modal.close();
  if (op === 'finishsetup' || op === 'retry' && setupBlocks()) return perform('', finishSetup);
  if (['pick','select','forget','attach'].includes(op)) return perform('', t => openProjects(t,op,Number(b.dataset.index || 0)));
  if (page==='remotes' && !b.dataset.page) return remoteAction(b,op);
  if (b.dataset.page || page) return libraryAction(b,op);
  if (op === 'retry') return perform('Checking project…', t => sync(t,true));
  if (op === 'review') return perform('Checking changes…', async t => {await sync(t,true,true); reviewChanges()});
  if (op === 'visit' || op === 'reveal') return perform('',()=>request(op,op==='visit'?{port:+b.dataset.port}:{}));
  if (messages[op]) perform(messages[op], async t => {
    await request(op === 'confirm' ? 'down' : op,{instance:b.dataset.service});
    await sync(t,true);
  });
});
document.addEventListener('keydown', e => {
  if (modal.open || $('#console').contains(e.target)) return;
  if (!page && e.key === 'Escape' && !$('#filters').hidden) $('[data-act=search]').click();
  if (!(e.ctrlKey || e.metaKey)) return;
  const op = ({o:'pick',l:'toggle',f:'search'})[e.key.toLowerCase()];
  if (page && page!=='remotes' && op==='search') {e.preventDefault(); $('#find').focus(); return}
  if (!page && op==='search' && !$('#filters').hidden) {e.preventDefault(); $('#search').focus(); $('#search').select(); return}
  if (op && (op==='pick' || !page || page==='remotes' && remote.watch)) {e.preventDefault(); $('[data-act="'+op+'"]').click()}
});
document.addEventListener('visibilitychange', () => document.hidden ? clearTimeout(timer) : poll());
icons();
document.addEventListener('DOMContentLoaded',()=>perform('',t=>openProjects(t,'init')));
// An empty project list still participates in the signed update channel.
updates();
setInterval(() => { if (!modal.open && !working) updates(); }, 3600000);
