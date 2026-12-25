'use strict';

function sampleUsage(historyByName,now,last,interval,s,prev) {
  if (!s.pid) return historyByName.delete(s.name);
  const dt = now - last;
  const same = prev?.pid===s.pid && prev?.tools===s.tools && dt>0;
  const points = same ? historyByName.get(s.name) ?? [] : [];
  const cpu = same && s.cpu_us!=null && prev.cpu_us!=null && s.cpu_us>=prev.cpu_us ?
    (s.cpu_us-prev.cpu_us)/dt/10 : null;
  points.push({ms:now,cpu,memory:s.memory_bytes,tasks:s.tasks,gap:!same || dt>interval*2.5+1000});
  historyByName.set(s.name,points.filter(p=>p.ms>=now-300000).slice(-360));
}

function projectSeries(historyByName,list,end,span) {
  const series = new Map();
  for (const s of list) {
    for (const p of historyByName.get(s.name) ?? []) {
      if (p.ms < end-span) continue;
      const sum = series.get(p.ms) ?? {ms:p.ms,cpu:0,memory:0,tasks:0,gap:false,count:0};
      for (const key of ['cpu','memory','tasks']) sum[key] = sum[key]==null || p[key]==null ? null : sum[key]+p[key];
      sum.gap ||= p.gap;
      sum.count++;
      series.set(p.ms,sum);
    }
  }
  // A missing sample from one live replica cannot be counted as zero.
  return [...series.values()].filter(p=>p.count===list.length);
}

function logRow(ms,time,s,text) {
  text = text.length>4096 ? text.slice(0,4096)+'…' : text;
  let fields;
  if (text.trimStart().startsWith('{')) {
    try { fields = JSON.parse(text); } catch { /* Partial lines are still searchable. */ }
  }
  const raw = fields?.level ?? fields?.severity ?? fields?.lvl;
  const tag = typeof raw === 'string' ? raw : null;
  const severity = String(tag ?? text.match(/\b(error|err|fatal|panic|critical|warn(?:ing)?|info|debug|trace)\b/i)?.[0] ?? '').toLowerCase();
  const status = fields?.status ?? fields?.statusCode;
  const http = Number(['number','string'].includes(typeof status) ? status : text.match(/HTTP\/[\d.]+["']?\s+([2-5]\d\d)\b/i)?.[1]);
  const kind = /^(error|err|fatal|panic|critical)$/.test(severity) || http>=500 && http<600 ? 'error' :
    /^warn(ing)?$/.test(severity) || http>=400 && http<500 ? 'warn' :
    severity==='info' || http>=200 && http<400 ? 'info' :
    /^(debug|trace)$/.test(severity) ? 'debug' : 'other';
  return {ms,time,service:s.name,data:s.volumes.length,text,kind,fields};
}

// Literal alternatives avoid executing arbitrary regular expressions on the
// UI thread. Field matches use exact scalar values from one JSON log line.
function logMatcher(query,sensitive) {
  const fold = s=>sensitive ? s : s.toLowerCase();
  const parts = query.split('|').map(s=>s.trim()).filter(Boolean);
  if (!parts.length) return null;
  const tests = parts.map(part=>{
    const pair = /^([\w.-]+)=(.*)$/.exec(part);
    if (!pair) return {term:fold(part)};
    return {path:pair[1].split('.'),value:fold(pair[2]),term:fold(part)};
  });
  return row=>{
    const line = fold(row.text);
    return tests.some(test=>{
      if (!test.path || !row.fields) return line.includes(test.term);
      let value = row.fields;
      for (const key of test.path) {
        if (!value || typeof value!=='object' || !Object.hasOwn(value,key)) return false;
        value = value[key];
      }
      return (value===null || typeof value!=='object') && fold(String(value))===test.value;
    });
  };
}
