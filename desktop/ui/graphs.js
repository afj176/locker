'use strict';
const metrics = [
  {key:'cpu', label:'CPU', color:'#13783b', unit:n=>n.toFixed(1)+'%'},
  {key:'memory', label:'Memory', color:'#167a88', unit:n=>formatMiB(n)+' MiB'},
  {key:'tasks', label:'Tasks', color:'#ab6815', unit:n=>String(n)}
];
const scope = $('#scope');
let span = 60000, visibleSpan = span, cursorTime;
$('.charts').innerHTML = metrics.map(m=>`<section class="chart">
  <div><span>${m.label}</span><strong>—</strong></div>
  <canvas aria-label="${m.label} usage"></canvas>
  <div><span></span><span></span></div></section>`).join('');


function renderGraphs() {
  if (view !== 'resources' || expanded || page) return;
  const services = projectInstances().filter(s=>s.pid);
  setOptions(scope,services.map(s=>s.name),'All services');
  const chosen = services.filter(s=>!scope.value || s.name===scope.value);
  const end = live?.sample_ms ?? 0;
  const points = projectSeries(historyByName,chosen,end,span);
  // Fill the chart as history accumulates. Avoid implying a full minute
  // of history when the project was opened just a few seconds ago.
  visibleSpan = Math.min(span,Math.max(10000,end-(points[0]?.ms ?? end)));
  const current = cursorTime ? points.reduce((best,p)=>
    !best || Math.abs(p.ms-cursorTime)<Math.abs(best.ms-cursorTime) ? p : best,undefined) : points.at(-1);
  $('#sample-status').textContent = current ?
    (cursorTime ? 'At ' : 'Live · ')+new Date(current.ms).toTimeString().slice(0,8) : 'Waiting for samples';
  all('.chart').forEach((card,i)=>{
    const {key,color,unit} = metrics[i];
    const values = points.map(p=>p[key]).filter(n=>n!=null);
    const peak = Math.max(0,...values);
    card.querySelector('strong').textContent = current?.[key]==null ? '—' : unit(current[key]);
    const labels = card.lastElementChild.children;
    labels[0].textContent = (visibleSpan%60000===0 ? visibleSpan/60000+'m' : Math.round(visibleSpan/1000)+'s')+' ago';
    labels[1].textContent = values.length ? 'Peak '+unit(peak) : '—';
    const canvas = card.querySelector('canvas');
    const w = canvas.clientWidth, h = canvas.clientHeight;
    canvas.width = Math.round(w*devicePixelRatio);
    canvas.height = Math.round(h*devicePixelRatio);
    if (!w || !h) return;
    const ctx = canvas.getContext('2d');
    ctx.scale(devicePixelRatio,devicePixelRatio);
    ctx.strokeStyle='#dbe7de';
    for (const y of [4,h/2,h-4]) {
      ctx.beginPath(); ctx.moveTo(0,y); ctx.lineTo(w,y); ctx.stroke();
    }
    const x = p=>3+(w-6)*(1-(end-p.ms)/visibleSpan);
    const y = p=>h-4-(h-8)*p[key]/Math.max(1,peak);
    const gradient=ctx.createLinearGradient(0,0,0,h);
    gradient.addColorStop(0,color+'30'); gradient.addColorStop(1,color+'04');
    ctx.fillStyle=gradient; ctx.strokeStyle=color; ctx.lineWidth=1.8; ctx.lineJoin='round';
    let first, last;
    const finish = () => {
      if (!first) return;
      ctx.stroke(); ctx.lineTo(x(last),h); ctx.lineTo(x(first),h); ctx.fill();
      first = undefined;
    };
    for (const p of points) {
      if (p.gap || p[key]==null) finish();
      if (p[key]==null) continue;
      if (!first) {first=p; ctx.beginPath(); ctx.moveTo(x(p),y(p));}
      ctx.lineTo(x(p),y(p)); last=p;
    }
    finish();
    if (current?.[key]!=null) {
      if (cursorTime) {
        ctx.beginPath(); ctx.strokeStyle=color+'75'; ctx.lineWidth=1;
        ctx.moveTo(x(current),0); ctx.lineTo(x(current),h); ctx.stroke();
      }
      ctx.fillStyle=color;
      ctx.beginPath(); ctx.arc(x(current),y(current),3,0,2*Math.PI); ctx.fill();
    }
  });
}
for (const b of all('[data-span]')) b.onclick = () => {
  span = +b.dataset.span*1000;
  for (const btn of all('[data-span]')) btn.setAttribute('aria-pressed',String(b===btn));
  renderGraphs();
};
scope.onchange = renderGraphs;
for (const chart of all('.chart canvas')) {
  chart.onpointermove = e=>{
    cursorTime = live?.sample_ms-visibleSpan*(1-e.offsetX/chart.clientWidth);
    renderGraphs();
  };
  chart.onpointerleave = ()=>{cursorTime=undefined;renderGraphs()};
}
