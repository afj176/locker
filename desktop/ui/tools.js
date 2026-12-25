'use strict';
// A tab can be hidden without losing a shell. A launch change always
// disposes it, even when the replacement has the same service name.
let toolView = 'logs', target, terminal, fileRequest = 0, filePath = '/', loaded = false;
const picker = $('#target'), consoleBox = $('#console'), listing = $('#listing');

function setOptions(el, names, first) {
  const options = (first ? '<option value="">'+first+'</option>' : '') +
    names.map(name=>'<option>'+escapeHTML(name)+'</option>').join('');
  if (el.innerHTML === options) return;
  const before = el.value;
  el.innerHTML = options;
  if (names.includes(before)) el.value = before;
}

function resetTools() {
  toolView = 'logs';
  picker.replaceChildren();
  selectTarget(undefined);
}

function selectTarget(next) {
  closeTerminal();
  target = next;
  ++fileRequest;
  loaded = false;
  filePath = '/';
  listing.replaceChildren();
  $('#file-info').textContent = '';
  $('#location').value = '/';
  showTool();
}

function syncTools(services) {
  const names = services.map(s=>s.name);
  setOptions(picker,names);
  if (!target && !picker.value) return showTool();
  if (!target) picker.value = services.find(s=>s.tools)?.name ?? names[0];
  const next = services.find(s=>s.name===picker.value);
  if (target?.name !== next?.name || target?.tools !== next?.tools || target?.pid !== next?.pid) {
    selectTarget(next);
  }
}
picker.onchange = () => selectTarget(projectInstances().find(s=>s.name===picker.value));

function showTool() {
  const log = toolView === 'logs', shell = toolView === 'terminal';
  for (const b of all('[data-tool]')) b.setAttribute('aria-pressed',String(b.dataset.tool === toolView));
  $('[data-act=pause]').hidden = $('[data-act=search]').hidden = $('#filter').parentElement.hidden = !log;
  const watching = page==='remotes';
  picker.parentElement.hidden = log || !picker.options.length || watching;
  if(watching) $('#filter').parentElement.hidden = true;
  $('#filters').hidden = !log || !filtersOpen || collapsed;
  lines.hidden = !log || collapsed;
  const available = !!(target?.pid && target.tools);
  $('#shell').hidden = !shell || !available;
  $('#shell').textContent = terminal?.active ? 'Disconnect' : 'Open shell';
  $('#reload-files').hidden = toolView !== 'files' || !available;
  consoleBox.hidden = !shell || !terminal || collapsed;
  $('#files').hidden = toolView !== 'files' || !available || collapsed;
  const status = $('#tool-status');
  status.hidden = log || collapsed || available && (!shell || !!terminal);
  if (!status.hidden) status.textContent = live?.legacy || target?.pid && !target.tools ?
    'This supervisor predates container tools. Stop and start the project when it’s safe to do so.' :
    !available ? 'Select a running container to use this tool.' :
    'Open a shell to run commands inside '+target.name+'.';
  if (!$('#files').hidden && !loaded) browse('/');
}

function switchTool(next) {
  if (toolView === 'logs' && next !== 'logs' && $('#filter').value &&
      $('#filter').value !== picker.value && !terminal?.active) {
    picker.value = $('#filter').value;
    picker.onchange();
  }
  toolView = next;
  collapsed = false;
  localStorage.collapsed = false;
  drawer();
  if (next === 'logs') { renderLogs(true); poll(); }
  if (next === 'terminal') {
    if (terminal) { terminal.resize(); terminal.term.focus(); }
    else if (target?.tools) openTerminal();
  }
}

function address() {
  return {instance:target.name, launch:target.tools};
}

function closeTerminal() {
  if (!terminal) return;
  const t = terminal;
  terminal = undefined;
  clearTimeout(t.timer);
  clearTimeout(t.startup);
  t.observer.disconnect();
  t.term.dispose();
  consoleBox.replaceChildren();
  if (t.active && t.revision) request('termclose',{revision:t.revision}).catch(()=>{});
}

async function openTerminal() {
  if (!target?.tools || !target.pid) return;
  closeTerminal();
  const term = new Terminal({
    fontFamily:'Jet, Consolas, monospace',fontSize:14,lineHeight:1.16,scrollback:1500,
    theme:{background:'#053641',foreground:'#fcf9f5',cursor:'#92f1cc',selectionBackground:'#3e737b',
      green:'#94eaa2',blue:'#84caff',brightBlack:'#a4bcc2',cyan:'#83ead8',red:'#ff9c8e',yellow:'#ffe4a2'},
  });
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  const resize = () => { if (consoleBox.clientWidth && consoleBox.clientHeight) fit.fit(); };
  const t = terminal = {term,resize,active:true,observer:new ResizeObserver(resize)};
  showTool();
  term.open(consoleBox);
  t.observer.observe(consoleBox);
  document.fonts.ready.then(()=>{if (t===terminal) resize()});
  resize();
  term.focus();

  const finish = error => {
    if (t !== terminal || !t.active) return;
    if (error && t.revision) request('termclose',{revision:t.revision}).catch(()=>{});
    t.active = false;
    term.options.disableStdin = true;
    term.writeln('\r\n'+(error ? error.message : 'Shell disconnected.'));
    showTool();
  };
  // Keep input ordered across startup, resize and multi-line pastes.
  // The native IPC limit is 8192 bytes including JSON escapes.
  const ready = page==='remotes' ?
    request('remoteterm',{index:remote.index, revision:target.tools}) : request('terminal',address());
  let writes = ready.then(revision=>{
    t.revision = revision;
    if (terminal !== t) return request('termclose',{revision}).catch(()=>{});
  }).catch(finish);
  const send = frame => {
    writes = writes.then(()=>{
      if (terminal === t && t.active) return request('termwrite',{revision:t.revision,...frame});
    }).catch(finish);
  };
  const sendSize = () => send({rows:term.rows,cols:term.cols});
  term.onResize(sendSize);
  sendSize();
  function type(data) {
    for (let i=0; i<data.length;) {
      let end = Math.min(i+1024,data.length);
      if (end<data.length && /[\ud800-\udbff]/.test(data[end-1])) --end;
      send({value:data.slice(i,end)});
      i=end;
    }
  }
  // Give the shell a chance to put the PTY in editing mode and answer
  // terminal queries before sending any keys typed while WSL starts up.
  let early = '';
  function unlock() {
    clearTimeout(t.startup);
    if (early) type(early);
    early = null;
  }
  t.startup = setTimeout(unlock,1500);
  term.onData(data=>{
    if (early!=null && !/^\x1b\[\d+;\d+R$/.test(data)) early += data;
    else type(data);
  });

  async function read() {
    if (t !== terminal || !t.active) return;
    try {
      const packet = await request('termread',{revision:t.revision});
      if (t !== terminal) return;
      if (packet.bytes.length) await new Promise(resolve=>term.write(Uint8Array.from(packet.bytes),resolve));
      if (t !== terminal) return;
      if (packet.done) return finish();
      if (packet.bytes.length && early!=null) unlock();
      t.timer = setTimeout(read, packet.bytes.length ? 4 : document.hidden ? 500 : 38);
    } catch (err) { finish(err); }
  }
  await writes;
  read();
}
$('#shell').onclick = () => {
  if (terminal?.active) { closeTerminal(); showTool(); }
  else openTerminal();
};

function sizeText(n) {
  if (n < 1024) return n+' B';
  if (n < 1048576) return (n/1024).toFixed(1)+' KiB';
  return formatMiB(n)+' MiB';
}

async function browse(path) {
  if (!target?.tools) return;
  const seq = ++fileRequest;
  loaded = true;
  const info = $('#file-info');
  $('#location').value = path;
  $('#parent').disabled = true;
  listing.inert = true;
  info.textContent = 'Reading…';
  try {
    if (new TextEncoder().encode(JSON.stringify(path)).length>6000) throw Error('Path too long.');
    const data = await request('files',{...address(),value:path});
    if (seq !== fileRequest) return;
    filePath = path;
    $('#parent').disabled = path === '/';
    listing.scrollTop = 0;
    if (!data.entries) {
      info.textContent = sizeText(data.size) + (data.truncated ? ' · First 64 KiB' : ' · Read only');
      const pre = document.createElement('pre');
      pre.textContent = data.text ?? 'Binary file · No text preview';
      listing.replaceChildren(pre);
      return;
    }
    const entries = data.entries.sort((a,b)=>Number(b.kind==='folder')-Number(a.kind==='folder') || a.name.localeCompare(b.name));
    info.textContent = entries.length+(data.truncated ? '+ entries · Limited' : (entries.length===1?' entry':' entries')+' · Read only');
    listing.innerHTML = entries.map((e,index)=>{
      const folder = e.kind==='folder';
      const blocked = !['folder','file'].includes(e.kind) || path==='/' && ['dev','proc','sys'].includes(e.name);
      const name = escapeHTML(e.name);
      return `<button data-file="${index}" ${blocked?'disabled':''} title="${blocked?'Unavailable · ':''}${name}">
        <span class="${folder?'directory':''}">${icon(folder?'folder':'file')}<bdi>${name}</bdi></span>
        <span>${e.kind==='file'?sizeText(e.size):cap(e.kind)}</span>
        <span>${escapeHTML(e.mode)}</span><span>${escapeHTML(new Date(e.modified*1000).toLocaleString())}</span></button>`;
    }).join('') || '<p>Empty directory</p>';
    listing.onclick = event => {
      const item = event.target.closest('[data-file]');
      if (seq===fileRequest && item && !item.disabled) browse((path==='/'?'':path)+'/'+entries[item.dataset.file].name);
    };
    icons();
  } catch(err) {
    if (seq !== fileRequest) return;
    info.textContent = 'Unavailable';
    listing.textContent = err.message;
    $('#parent').disabled = false;
    filePath = path;
  } finally {
    if (seq === fileRequest) listing.inert = false;
  }
}
$('#parent').onclick = () => browse(filePath.slice(0,filePath.lastIndexOf('/')) || '/');
$('#reload-files').onclick = () => browse(filePath);
$('#pathbar').onsubmit = e => {
  e.preventDefault();
  const path = $('#location').value;
  browse(path.startsWith('/') ? '/'+path.split('/').filter(p=>p && p!=='.').join('/') : path);
};
