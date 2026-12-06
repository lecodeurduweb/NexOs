//! Embedded fallback dashboard served at `/` and at `/control/` when the
//! NexOS Control React bundle is absent from the boot partition.

pub const DASHBOARD_HTML: &[u8] = br#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>NexOS Headless Server Admin</title>
<style>
:root{--bg:#0b0f14;--card:#121922;--card2:#16202b;--bd:#233041;--fg:#e6edf3;--mut:#8b9bb0;--acc:#38bdf8;--ok:#34d399;--warn:#fbbf24;--bad:#f87171}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:14px/1.45 ui-monospace,SFMono-Regular,Menlo,monospace}
.wrap{max-width:1180px;margin:0 auto;padding:18px}
.top{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:center;gap:12px;border-bottom:1px solid var(--bd);padding-bottom:12px;margin-bottom:16px}
.brand{font-size:18px;font-weight:700;letter-spacing:.4px}.sub{color:var(--mut);font-size:12px}
.card{background:var(--card);border:1px solid var(--bd);border-radius:8px;padding:16px;margin-bottom:14px}
.grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(210px,1fr));gap:12px;margin-bottom:14px}
.kpi{background:var(--card2);border:1px solid var(--bd);border-radius:8px;padding:12px}
.kpi .lbl{color:var(--mut);font-size:11px;text-transform:uppercase}.kpi .val{font-size:18px;font-weight:700;margin-top:4px}
.tabs{display:flex;flex-wrap:wrap;gap:6px;margin-bottom:14px}
.tab{background:var(--card);color:var(--mut);border:1px solid var(--bd);border-radius:6px;padding:7px 12px;cursor:pointer;font:inherit}
.tab.active{background:#1b2838;color:var(--acc);border-color:var(--acc)}
button,input,select,textarea{font:inherit;color:var(--fg);background:#0d131a;border:1px solid var(--bd);border-radius:6px;padding:7px 10px}
button{cursor:pointer;background:#192736}.btn-acc{background:#0e4a6b;border-color:var(--acc)}.btn-bad{background:#4c1d1d;border-color:var(--bad)}
button:hover{filter:brightness(1.12)}
table{width:100%;border-collapse:collapse;font-size:13px}th,td{border-bottom:1px solid var(--bd);padding:8px 6px;text-align:left}th{color:var(--mut);font-weight:600}
.row{display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin-bottom:10px}
.tag{display:inline-block;padding:2px 7px;border-radius:4px;font-size:11px;border:1px solid var(--bd)}
.ok{color:var(--ok)}.warn{color:var(--warn)}.bad{color:var(--bad)}.mut{color:var(--mut)}.hide{display:none}
pre{background:#090d12;border:1px solid var(--bd);border-radius:6px;padding:10px;overflow:auto;max-height:300px;margin:8px 0 0}
.auth-box{max-width:440px;margin:48px auto}
</style>
</head>
<body>
<div class="wrap">
  <div class="top">
    <div><div class="brand">NexOS Headless Server Admin</div><div class="sub" id="hdr-sub">Standalone ARM64 Server OS Console</div></div>
    <div class="row hide" id="hdr-ctrls">
      <span class="tag" id="hdr-user">-</span>
      <button onclick="refreshAll()">Refresh</button>
      <button id="power-off" class="btn-bad hide" onclick="shutdownNexos()">Shut down NexOS</button>
      <span id="power-message" role="status"></span>
      <button onclick="logout()">Sign Out</button>
    </div>
  </div>

  <div id="setup-view" class="card auth-box hide">
    <h3>First-Boot Administrator Provisioning</h3>
    <p class="mut">No administrator account exists. Enter the one-time setup token printed on the UART serial console.</p>
    <div class="row"><input id="st-tok" placeholder="UART setup token (24 hex)" style="width:100%"></div>
    <div class="row"><input id="st-user" placeholder="Admin username" value="admin" style="width:100%"></div>
    <div class="row"><input id="st-pass" type="password" placeholder="Password (min 8 chars)" style="width:100%"></div>
    <button class="btn-acc" onclick="submitSetup()" style="width:100%">Create Administrator</button>
    <div id="st-msg" class="sub" style="margin-top:8px"></div>
  </div>

  <div id="login-view" class="card auth-box hide">
    <h3>Administrator Login</h3>
    <div class="row"><input id="lg-user" placeholder="Username" style="width:100%"></div>
    <div class="row"><input id="lg-pass" type="password" placeholder="Password" style="width:100%"></div>
    <button class="btn-acc" onclick="submitLogin()" style="width:100%">Authenticate</button>
    <div id="lg-msg" class="sub" style="margin-top:8px"></div>
  </div>

  <div id="dash-view" class="hide">
    <div class="grid" id="kpis"></div>
    <div class="tabs">
      <button class="tab active" onclick="showTab('svc',this)">Services</button>
      <button class="tab" onclick="showTab('tasks',this)">Tasks</button>
      <button class="tab" onclick="showTab('vfs',this)">Storage &amp; Files</button>
      <button class="tab" onclick="showTab('net',this)">Network</button>
      <button class="tab" onclick="showTab('ai',this)">AI Core</button>
      <button class="tab" onclick="showTab('users',this)">Users &amp; Audit</button>
      <button class="tab" onclick="showTab('logs',this)">Kernel Logs</button>
    </div>

    <div id="tab-svc" class="card">
      <table><thead><tr><th>Service</th><th>State</th><th>PID</th><th>Restarts</th><th>Description</th><th>Actions</th></tr></thead><tbody id="svc-body"></tbody></table>
    </div>
    <div id="tab-tasks" class="card hide">
      <table><thead><tr><th>PID</th><th>Name</th><th>EL</th><th>Prio</th><th>State</th><th>CPU</th><th>Ticks</th><th>Switches</th></tr></thead><tbody id="task-body"></tbody></table>
    </div>
    <div id="tab-vfs" class="card hide">
      <div class="row"><input id="vfs-path" value="/disk" style="min-width:220px"><button class="btn-acc" onclick="loadVfs()">List</button><span id="vfs-stat" class="mut"></span></div>
      <table><thead><tr><th>Name</th><th>Type</th><th>Size</th><th>Action</th></tr></thead><tbody id="vfs-body"></tbody></table>
      <div class="row" style="margin-top:12px"><input id="wr-path" placeholder="/ram/note.txt" style="min-width:220px"><button onclick="writeVfs()">Write File</button></div>
      <textarea id="vfs-content" rows="4" style="width:100%" placeholder="File contents preview or editor"></textarea>
    </div>
    <div id="tab-net" class="card hide"><pre id="net-pre"></pre></div>
    <div id="tab-ai" class="card hide">
      <div class="row">
        <input id="ai-mpath" value="/disk/MODEL.NXM" style="min-width:200px">
        <button class="btn-acc" onclick="aiLoad()">Load Model</button>
        <button onclick="aiUnload()">Unload</button>
        <button onclick="aiBench()">Benchmark NEON Q8_0</button>
      </div>
      <div class="row"><input id="ai-prompt" value="nexos status" style="flex:1"><button class="btn-acc" onclick="aiInfer()">Run Inference</button></div>
      <pre id="ai-pre"></pre>
    </div>
    <div id="tab-users" class="card hide">
      <div class="row">
        <input id="u-name" placeholder="username"><input id="u-pass" type="password" placeholder="password (>=8)">
        <select id="u-role"><option>viewer</option><option>operator</option><option>ai-agent</option><option>admin</option></select>
        <button class="btn-acc" onclick="createUser()">Create User</button>
      </div>
      <table><thead><tr><th>User</th><th>Role</th><th>Fails</th><th>Locked</th><th>Action</th></tr></thead><tbody id="usr-body"></tbody></table>
      <h4>Security Audit Events</h4><pre id="audit-pre"></pre>
    </div>
    <div id="tab-logs" class="card hide"><pre id="logs-pre"></pre></div>
  </div>
</div>
<script>
const S=sessionStorage;let curTab='svc';
function esc(s){return String(s).replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]))}
function hdr(){const t=S.getItem('nx_tok');return t?{'Authorization':'Bearer '+t}:{};}
async function api(u,opt={}){opt.headers=Object.assign({},hdr(),opt.headers||{});const r=await fetch(u,opt);if(r.status===401){logout();throw new Error('401');}return r;}
async function init(){
  const r=await fetch('/api/v1/setup/status');const st=await r.json();
  if(st.needs_setup){document.getElementById('setup-view').classList.remove('hide');return;}
  if(S.getItem('nx_tok')){showDash();}else{document.getElementById('login-view').classList.remove('hide');}
}
async function submitSetup(){
  const body=JSON.stringify({token:document.getElementById('st-tok').value.trim(),username:document.getElementById('st-user').value.trim(),password:document.getElementById('st-pass').value});
  const r=await fetch('/api/v1/setup',{method:'POST',headers:{'Content-Type':'application/json'},body});
  const j=await r.json();const m=document.getElementById('st-msg');
  if(r.ok){m.textContent='Admin created. Please log in.';document.getElementById('setup-view').classList.add('hide');document.getElementById('login-view').classList.remove('hide');}
  else{m.textContent='Error: '+(j.error||r.status);}
}
async function submitLogin(){
  const u=document.getElementById('lg-user').value.trim(),p=document.getElementById('lg-pass').value;
  const r=await fetch('/api/login',{method:'POST',headers:{'Authorization':'Basic '+btoa(u+':'+p)}});
  const m=document.getElementById('lg-msg');
  if(r.ok){const j=await r.json();S.setItem('nx_tok',j.token);S.setItem('nx_usr',j.username+' ('+j.role+')');showDash();}
  else{m.textContent='Authentication failed ('+r.status+')';}
}
function logout(){S.removeItem('nx_tok');S.removeItem('nx_usr');document.getElementById('dash-view').classList.add('hide');document.getElementById('hdr-ctrls').classList.add('hide');document.getElementById('login-view').classList.remove('hide');}
function showDash(){
  document.getElementById('setup-view').classList.add('hide');document.getElementById('login-view').classList.add('hide');
  document.getElementById('dash-view').classList.remove('hide');document.getElementById('hdr-ctrls').classList.remove('hide');
  document.getElementById('hdr-user').textContent=S.getItem('nx_usr')||'authenticated';
  refreshAll();setInterval(()=>{if(S.getItem('nx_tok'))refreshAll();},5000);
}
function showTab(t,btn){
  curTab=t;document.querySelectorAll('.tab').forEach(b=>b.classList.remove('active'));btn.classList.add('active');
  ['svc','tasks','vfs','net','ai','users','logs'].forEach(id=>document.getElementById('tab-'+id).classList.toggle('hide',id!==t));
  refreshAll();
}
let powerPending=false;
async function shutdownNexos(){
  if(powerPending || !window.confirm('Shut down NexOS? You will lose access to this dashboard.'))return;
  powerPending=true;
  const button=document.getElementById('power-off');
  const message=document.getElementById('power-message');
  button.disabled=true;
  message.textContent='';
  try{
    const response=await api('/api/v1/system/shutdown',{method:'POST'});
    if(!response.ok)throw new Error('Shutdown rejected');
    message.textContent='Shutdown accepted. Check the device before removing power.';
  }catch(error){
    message.textContent=error.message==='Shutdown rejected'?'Shutdown rejected':'No shutdown confirmation received';
    button.disabled=false;
    powerPending=false;
  }
}
async function refreshAll(){
  if(!S.getItem('nx_tok')||powerPending)return;
  const sys=await(await api('/api/v1/system')).json();
  document.getElementById('power-off').classList.toggle('hide',!sys.tls||sys.auth_role!=='admin');
  document.getElementById('hdr-sub').textContent=sys.board+' | '+sys.dtb_model+(sys.tls?' | TLS 1.3':' | HTTP');
  document.getElementById('kpis').innerHTML=[
    ['Uptime',Math.floor(sys.uptime_ms/1000)+' s'],
    ['CPUs',sys.online_cpus+'/'+sys.total_cpus+' online'],
    ['Physical RAM',sys.ram_free_mib+'/'+sys.ram_total_mib+' MiB free'],
    ['Kernel Heap',Math.round(sys.heap_used_bytes/1024)+' / '+Math.round(sys.heap_mapped_bytes/1024)+' KiB'],
    ['Network',sys.net_ip+' (RX '+sys.net_rx_packets+' / TX '+sys.net_tx_packets+')'],
    ['Tasks / CtxSw',sys.tasks_total+' / '+sys.ctx_switches]
  ].map(k=>`<div class="kpi"><div class="lbl">${esc(k[0])}</div><div class="val">${esc(k[1])}</div></div>`).join('');
  if(curTab==='svc'){
    const d=await(await api('/api/v1/services')).json();
    document.getElementById('svc-body').innerHTML=d.services.map(s=>`<tr><td>${esc(s.name)}</td><td class="${s.state==='Running'?'ok':'warn'}">${esc(s.state)}</td><td>${s.pid??'-'}</td><td>${s.restarts}</td><td>${esc(s.description)}</td><td><button onclick="svcAct('start','${esc(s.name)}')">Start</button> <button onclick="svcAct('restart','${esc(s.name)}')">Restart</button> <button class="btn-bad" onclick="svcAct('stop','${esc(s.name)}')">Stop</button></td></tr>`).join('');
  }else if(curTab==='tasks'){
    const d=await(await api('/api/v1/tasks')).json();
    document.getElementById('task-body').innerHTML=d.tasks.map(t=>`<tr><td>${t.id}</td><td>${esc(t.name)}</td><td>${esc(t.el)}</td><td>${t.prio}</td><td>${esc(t.state)}</td><td>${t.cpu}</td><td>${t.ticks}</td><td>${t.switches}</td></tr>`).join('');
  }else if(curTab==='vfs'){await loadVfs();}
  else if(curTab==='net'){document.getElementById('net-pre').textContent=JSON.stringify(await(await api('/api/v1/network')).json(),null,2);}
  else if(curTab==='ai'){document.getElementById('ai-pre').textContent=JSON.stringify(await(await api('/api/v1/ai')).json(),null,2);}
  else if(curTab==='users'){
    const ru=await api('/api/v1/users');
    if(ru.ok){const u=await ru.json();document.getElementById('usr-body').innerHTML=u.users.map(x=>`<tr><td>${esc(x.username)}</td><td>${esc(x.role)}</td><td>${x.failed_attempts}</td><td>${x.locked}</td><td><button class="btn-bad" onclick="delUser('${esc(x.username)}')">Delete</button></td></tr>`).join('');}
    const ra=await api('/api/v1/audit');
    if(ra.ok){const a=await ra.json();document.getElementById('audit-pre').textContent=a.events.join('\n');}
  }else if(curTab==='logs'){document.getElementById('logs-pre').textContent=await(await api('/api/logs')).text();}
}
async function svcAct(op,n){await api('/api/v1/services/'+op+'?name='+encodeURIComponent(n),{method:'POST'});refreshAll();}
async function loadVfs(){
  const p=document.getElementById('vfs-path').value.trim()||'/';
  const d=await(await api('/api/v1/storage?path='+encodeURIComponent(p))).json();
  document.getElementById('vfs-stat').textContent='disk_mounted='+d.disk_mounted+' hits='+d.cache_hits+' misses='+d.cache_misses;
  const sep=p==='/'?'':p;
  document.getElementById('vfs-body').innerHTML=d.entries.map(e=>`<tr><td>${esc(e.name)}</td><td>${e.is_dir?'DIR':'FILE'}</td><td>${e.size}</td><td>${e.is_dir?`<button onclick="document.getElementById('vfs-path').value='${esc(sep+'/'+e.name)}';loadVfs()">Open</button>`:`<button onclick="readVfs('${esc(sep+'/'+e.name)}')">Read</button>`}</td></tr>`).join('');
}
async function readVfs(p){document.getElementById('wr-path').value=p;document.getElementById('vfs-content').value=await(await api('/api/v1/files?path='+encodeURIComponent(p))).text();}
async function writeVfs(){const p=document.getElementById('wr-path').value.trim();await api('/api/v1/files?path='+encodeURIComponent(p),{method:'POST',body:document.getElementById('vfs-content').value});loadVfs();}
async function aiLoad(){const p=document.getElementById('ai-mpath').value.trim();document.getElementById('ai-pre').textContent=await(await api('/api/v1/ai/load?path='+encodeURIComponent(p),{method:'POST'})).text();}
async function aiUnload(){document.getElementById('ai-pre').textContent=await(await api('/api/v1/ai/unload',{method:'POST'})).text();}
async function aiBench(){document.getElementById('ai-pre').textContent=await(await api('/api/v1/ai/bench',{method:'POST'})).text();}
async function aiInfer(){const pr=document.getElementById('ai-prompt').value;document.getElementById('ai-pre').textContent=await(await api('/api/v1/ai/infer?prompt='+encodeURIComponent(pr),{method:'POST'})).text();}
async function createUser(){
  const u=document.getElementById('u-name').value.trim(),p=document.getElementById('u-pass').value,r=document.getElementById('u-role').value;
  await api('/api/v1/users?user='+encodeURIComponent(u)+'&pass='+encodeURIComponent(p)+'&role='+encodeURIComponent(r),{method:'POST'});refreshAll();
}
async function delUser(u){await api('/api/v1/users?user='+encodeURIComponent(u),{method:'DELETE'});refreshAll();}
init();
</script>
</body>
</html>
"#;
