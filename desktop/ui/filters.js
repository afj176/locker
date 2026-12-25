'use strict';
let filtersOpen = false;
const search = $('#search'), exclude = $('#exclude'), level = $('#level'), age = $('#age'), matchCase = $('#case');


function resetFilters() {
  filtersOpen=false;
  search.value=exclude.value=level.value=$('#filter').value='';
  age.value='0';
  matchCase.setAttribute('aria-pressed','false');
  $('[data-act=search]').setAttribute('aria-pressed','false');
}
function renderLogs(force = false) {
  if (collapsed || toolView !== 'logs') return;
  const atEnd = force || lines.scrollTop+lines.clientHeight >= lines.scrollHeight-26;
  const sensitive = matchCase.getAttribute('aria-pressed')==='true';
  const include = logMatcher(search.value,sensitive), reject = logMatcher(exclude.value,sensitive);
  const service = $('#filter').value, since = +age.value ? (live?.sample_ms ?? Date.now())-1000*age.value : 0;
  const active = !!(include || reject || level.value || since);
  $('[data-act=search]').setAttribute('aria-pressed',String(active));
  const items = rows.filter(r=>(!service || r.service===service) && (!level.value || level.value===r.kind) &&
    (!since || r.ms>=since) && (!include || include(r)) && !reject?.(r));
  $('#count').textContent = (items.length>600?'600/':'')+items.length;
  $('#count').title = 'Showing the newest '+Math.min(items.length,600)+' of '+items.length+' matches in '+rows.length+' buffered lines';
  lines.innerHTML = items.slice(-600).map(r =>
    `<div class="entry ${r.kind}"><time>${r.time}</time><strong title="${escapeHTML(r.service)}" class="${r.data ? '' : 'gold'}">${escapeHTML(r.service)}</strong><span>${
      escapeHTML(r.text).replace(/\b([245]\d\d)\b/g, n => n.startsWith('2') ? '<em>'+n+'</em>' : '<em class="warn">'+n+'</em>')}</span></div>`
  ).join('') || `<span class="quiet">${active || service ? 'No matching lines.' : paused ? 'Logs paused.' : live?.legacy ? 'Live logs require a supervisor restart.' : live?.active ? 'Waiting for output…' : 'Start the project to see logs here.'}</span>`;
  if (atEnd) lines.scrollTop = lines.scrollHeight;
}
$('#filter').onchange = search.oninput = exclude.oninput = level.onchange = age.onchange = ()=>renderLogs(true);
matchCase.onclick = ()=>{
  matchCase.setAttribute('aria-pressed',String(matchCase.getAttribute('aria-pressed')!=='true'));
  renderLogs(true);
};
$('#clear').onclick = ()=>{resetFilters();filtersOpen=true;renderLogs(true);search.focus()};
