import {FormEvent, ReactElement, useEffect, useRef, useState} from 'react';

import {Activity, ArrowUpRight, Bot, Boxes, Cpu, Database, LayoutDashboard, LogOut, Network, Server, Shield, Terminal, Timer} from 'lucide-react';
import Assistant from './Assistant';
import ControlSearch from './ControlSearch';

const tabs = [
  {id: 'overview', name: 'Vue d’ensemble', icon: LayoutDashboard, keywords: 'tableau de bord système mémoire ram cpu serveur'},
  {id: 'services', name: 'Services', icon: Boxes, keywords: 'service arrêter démarrer redémarrer'},
  {id: 'processes', name: 'Processus', icon: Cpu, keywords: 'tâches pid cpu'},
  {id: 'network', name: 'Réseau', icon: Network, keywords: 'connexion ethernet ip ipv4 dns passerelle'},
  {id: 'storage', name: 'Stockage', icon: Database, keywords: 'fichier disque sd volume'},
  {id: 'security', name: 'Sécurité', icon: Shield, keywords: 'utilisateur compte rôle mot de passe'},
  {id: 'ai', name: 'Assistant IA', icon: Bot, keywords: 'chat conversation aide modèle intelligence artificielle'},
  {id: 'logs', name: 'Journaux', icon: Terminal, keywords: 'logs journal console'},
];

type User = {username:string;role:string;failed_attempts:number;locked:boolean};

function api(path: string, init?: RequestInit) {
  const auth = sessionStorage.getItem('nexos_auth') || '';
  const headers = new Headers(init?.headers);
  if (auth && !headers.has("Authorization")) headers.set("Authorization", auth);
  return fetch(path, {
    ...init,
    headers,
    cache: 'no-store',
  });
}

export default function App() {
  const [setup, setSetup] = useState<{needs_setup:boolean}|null>(null);
  const [auth, setAuth] = useState(sessionStorage.getItem('nexos_auth') || '');
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [setupToken, setSetupToken] = useState('');
  const [setupUser, setSetupUser] = useState('');
  const [setupPassword, setSetupPassword] = useState('');
  const [tab, setTab] = useState('overview');
  const [assistantDraft, setAssistantDraft] = useState<{question: string} | null>(null);
  const sectionHeading = useRef<HTMLHeadingElement>(null);
  const [system, setSystem] = useState<any>(null);
  const [services, setServices] = useState<any[]>([]);
  const [tasks, setTasks] = useState<any[]>([]);
  const [network, setNetwork] = useState<any>(null);
  const [storage, setStorage] = useState<any>(null);
  const [users, setUsers] = useState<User[]>([]);
  const [newUser, setNewUser] = useState('');
  const [newUserPassword, setNewUserPassword] = useState('');
  const [newUserRole, setNewUserRole] = useState('viewer');
  const [logs, setLogs] = useState('');
  const [online, setOnline] = useState(false);
  const [setupError, setSetupError] = useState(false);
  const [error, setError] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const refreshPending = useRef(false);

  async function checkSetup() {
    setSetupError(false);
    try {
      const response = await fetch('/api/v1/setup/status');
      if (!response.ok) throw new Error();
      const data = await response.json();
      if (typeof data.needs_setup !== 'boolean') throw new Error();
      setSetup(data);
    } catch {
      setSetupError(true);
    }
  }

  useEffect(() => { void checkSetup(); }, []);

  useEffect(() => {
    if (!auth) return;
    refresh();
    const timer = window.setInterval(refresh, 5000);
    return () => window.clearInterval(timer);
  }, [auth]);

  async function refresh() {
    const currentAuth = sessionStorage.getItem('nexos_auth');
    if (!currentAuth || refreshPending.current) return;
    refreshPending.current = true;
    try {
      const [s, sv, ta, ne, st, us, lg] = await Promise.all([
        api('/api/v1/system'), api('/api/v1/services'), api('/api/v1/tasks'),
        api('/api/v1/network'), api('/api/v1/storage'), api('/api/v1/users'),
        api('/api/logs'),
      ]);
      if (currentAuth !== sessionStorage.getItem('nexos_auth')) return;
      if ([s, sv, ta, ne, st, us, lg].some(r => r.status === 401)) {
        sessionStorage.removeItem('nexos_auth');
        setAuth('');
        return;
      }
      if (!s.ok) throw new Error();
      const [systemData, serviceData, taskData, networkData, storageData, userData, logData] = await Promise.all([
        s.json(), sv.ok ? sv.json() : {services: []}, ta.ok ? ta.json() : {tasks: []}, ne.ok ? ne.json() : null,
        st.ok ? st.json() : null, us.ok ? us.json() : {users: []}, lg.ok ? lg.text() : '',
      ]);
      if (currentAuth !== sessionStorage.getItem('nexos_auth')) return;
      setSystem(systemData);
      setServices(serviceData.services || []);
      setTasks(taskData.tasks || []);
      setNetwork(networkData);
      setStorage(storageData);
      setUsers(userData.users || []);
      setLogs(logData);
      setOnline(true);
    } catch {
      if (currentAuth === sessionStorage.getItem('nexos_auth')) setOnline(false);
    } finally {
      refreshPending.current = false;
    }
  }

  async function login(e: FormEvent) {
    e.preventDefault();
    setSubmitting(true);
    setError('');
    try {
      const credentials = new TextEncoder().encode(`${username}:${password}`);
      const basic = 'Basic ' + btoa(Array.from(credentials, byte => String.fromCharCode(byte)).join(''));
      const response = await api('/api/login', {method:'POST', headers:{Authorization:basic}});
      if (!response.ok) {
        setError(response.status === 401 ? 'Identifiant ou mot de passe incorrect.'
          : response.status === 429 ? 'Trop de tentatives. Réessayez plus tard.'
          : 'Connexion indisponible. Réessayez.');
        return;
      }
      const {token} = await response.json();
      if (typeof token !== 'string' || !token) throw new Error();
      const bearer = 'Bearer ' + token;
      sessionStorage.setItem('nexos_auth', bearer);
      setPassword('');
      setAuth(bearer);
    } catch {
      setError('Connexion indisponible. Réessayez.');
    } finally {
      setSubmitting(false);
    }
  }

  async function provision(e: FormEvent) {
    e.preventDefault();
    setSubmitting(true);
    setError('');
    try {
      const response = await fetch('/api/v1/setup', {
        method:'POST',
        headers:{'Content-Type':'application/json'},
        body:JSON.stringify({token:setupToken, username:setupUser, password:setupPassword}),
      });
      if (!response.ok) throw new Error();
      setUsername(setupUser);
      setSetupToken('');
      setSetupPassword('');
      setSetup({needs_setup:false});
    } catch {
      setError('Configuration impossible. Vérifiez le jeton et les identifiants.');
    } finally {
      setSubmitting(false);
    }
  }

  async function serviceAction(action: 'start' | 'restart' | 'stop', name: string) {
    const labels = {start: 'Démarrer', restart: 'Redémarrer', stop: 'Arrêter'};
    if (!window.confirm(`${labels[action]} le service ${name} ?`)) return;
    try {
      const response = await api(`/api/v1/services/${action}?name=${encodeURIComponent(name)}`, {method:'POST'});
      if (!response.ok) throw new Error();
      setError('');
      await refresh();
    } catch {
      setError('L’action sur le service a échoué.');
    }
  }

  async function createUser(e: FormEvent) {
    e.preventDefault();
    setSubmitting(true);
    try {
      const response = await api('/api/v1/users', {
        method: 'POST',
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({username: newUser, password: newUserPassword, role: newUserRole}),
      });
      if (!response.ok) throw new Error();
      setNewUser('');
      setNewUserPassword('');
      setError('');
      await refresh();
    } catch {
      setError('Création du compte impossible.');
    } finally {
      setSubmitting(false);
    }
  }

  if (!setup) return <main className="auth-shell"><div className="auth-card">
    <Brand/>
    <p>{setupError ? 'Serveur NexOS indisponible.' : 'Connexion au serveur…'}</p>
    {setupError && <button onClick={checkSetup}>Réessayer</button>}
  </div></main>;

  if (setup.needs_setup) return (
    <main className="auth-shell">
      <form className="auth-card" onSubmit={provision}>
        <Brand/><h1>Première configuration</h1>
        <label>Jeton de configuration<input value={setupToken} onChange={e=>setSetupToken(e.target.value)} required /></label>
        <label>Identifiant administrateur<input value={setupUser} onChange={e=>setSetupUser(e.target.value)} required /></label>
        <label>Mot de passe administrateur<input type="password" value={setupPassword} onChange={e=>setSetupPassword(e.target.value)} required minLength={8} /></label>
        {error && <div className="error">{error}</div>}
        <button disabled={submitting}>Configurer NexOS</button>
      </form>
    </main>
  );

  if (!auth) return (
    <main className="auth-shell">
      <form className="auth-card" onSubmit={login}>
        <Brand/><h1>Connexion</h1>
        <label>Identifiant<input value={username} onChange={e=>setUsername(e.target.value)} required /></label>
        <label>Mot de passe<input type="password" value={password} onChange={e=>setPassword(e.target.value)} required /></label>
        {error && <div className="error">{error}</div>}
        <button disabled={submitting}>Se connecter</button>
      </form>
    </main>
  );

  const activeTab = tabs.find(item => item.id === tab);
  const canManageServices = ['admin', 'operator'].includes(system?.auth_role);
  const canManageUsers = system?.auth_role === 'admin';
  const usedMemory = system?.ram_total_mib > 0
    ? Math.max(0, Math.min(100, Math.round(100 * (1 - system.ram_free_mib / system.ram_total_mib))))
    : null;

  return (
    <main className="app-shell">
      <aside>
        <Brand/>
        <nav aria-label="Navigation principale">{tabs.map(({id, name, icon: Icon}) =>
          <button className={tab===id?'active':''} aria-current={tab===id?'page':undefined} onClick={()=>{setTab(id); setError('');}} key={id}><Icon size={18}/>{name}</button>
        )}</nav>
        <button className="signout" onClick={()=>{
          sessionStorage.removeItem('nexos_auth');
          setAssistantDraft(null);
          setAuth(''); setOnline(false); setSystem(null); setPassword(''); setTab('overview');
          setServices([]); setTasks([]); setNetwork(null); setStorage(null); setUsers([]); setLogs(''); setError('');
        }}><LogOut size={17}/> Déconnexion</button>
      </aside>
      <section className="workspace">
        <header className="topbar"><div><Server size={17}/><span>{system?.board || 'NexOS'}</span></div>
          <ControlSearch sections={tabs} onNavigate={id => {
            setTab(id);
            setError('');
            sectionHeading.current?.focus();
          }} onAsk={question => {
            setAssistantDraft({question});
            setTab('ai');
            setError('');
          }}/>
          <div className={online ? 'live' : 'live offline'}><i />{online ? 'Connecté' : 'Hors ligne'}</div>
        </header>
        <div className="page-title"><h1 ref={sectionHeading} tabIndex={-1}>{activeTab?.name}</h1></div>
        {error && <div className="error" role="alert">{error}</div>}
        {tab==='overview' && <>
          <div className="overview-banner">
            <div><h2>Votre serveur NexOS</h2><p>{system?.dtb_model || 'Administration du serveur ARM64'}</p></div>
            <button onClick={() => setTab('ai')}><Bot size={18}/> Ouvrir l’assistant <ArrowUpRight size={16}/></button>
          </div>
          <div className="metrics">
            <Metric icon={Activity} label="Mémoire libre" value={system ? `${system.ram_free_mib} Mio` : '—'} detail={system ? `${system.ram_total_mib} Mio au total` : ''} progress={usedMemory}/>
            <Metric icon={Cpu} label="Cœurs actifs" value={system ? `${system.online_cpus} / ${system.total_cpus}` : '—'} detail={system ? `${system.tasks_total} tâches` : ''}/>
            <Metric icon={Boxes} label="Services" value={system?.services_total ?? '—'} detail={system ? `${services.filter(s=>String(s.state).toLowerCase()==='running').length} en cours d’exécution` : ''}/>
            <Metric icon={Network} label="Adresse réseau" value={network?.ip || system?.net_ip || '—'} detail={network?.mac || ''}/>
            <Metric icon={Database} label="Stockage" value={system ? (system.disk_mounted ? 'Monté' : 'Non monté') : '—'} detail="Volume système"/>
            <Metric icon={Timer} label="Temps de service" value={system ? `${Math.floor(system.uptime_ms/60000)} min` : '—'} detail="Depuis le démarrage"/>
          </div>
        </>}
        {tab==='services' && <Table columns={['Service','État','PID','Redémarrages']} rows={services.map(s=>[s.name,s.state,s.pid ?? '—',s.restarts])} actions={canManageServices ? services.map(s=><><button onClick={()=>serviceAction('start',s.name)}>Démarrer</button><button onClick={()=>serviceAction('restart',s.name)}>Redémarrer</button><button onClick={()=>serviceAction('stop',s.name)}>Arrêter</button></>) : undefined}/>}
        {tab==='processes' && <Table columns={['PID','Nom','État','EL','CPU','Priorité']} rows={tasks.map(t=>[t.id,t.name,t.state,t.el,t.cpu,t.prio])}/>}
        {tab==='network' && (network
          ? <Table columns={['Paramètre', 'Valeur']} rows={[
            ['Adresse IPv4', network.ip], ['Adresse IPv6', network.ipv6],
            ['Adresse MAC', network.mac], ['Masque', network.mask],
            ['Passerelle', network.gateway], ['DNS', network.dns],
            ['Paquets reçus', network.rx_packets], ['Paquets émis', network.tx_packets],
          ].map(([label, value]) => [label, value ?? '—'])}/>
          : <p>Données réseau indisponibles.</p>)}
        {tab==='storage' && (storage ? <>
          <p className="storage-path">{storage.path || 'Volume système'}</p>
          <Table columns={['Nom', 'Type', 'Taille (octets)']} rows={(storage.entries || []).map((entry: {name: string; is_dir: boolean; size: number}) =>
            [entry.name, entry.is_dir ? 'Dossier' : 'Fichier', entry.is_dir ? '—' : entry.size])}/>
        </> : <p>Données de stockage indisponibles.</p>)}
        {tab==='security' && (canManageUsers ? <>
          <h2>Comptes</h2>
          <Table columns={['Identifiant','Rôle','Échecs','Verrouillé']} rows={users.map(u=>[u.username,u.role,u.failed_attempts,u.locked?'oui':'non'])}/>
          <form className="auth-card" onSubmit={createUser} style={{marginTop:18,width:'100%',maxWidth:520}}>
            <h3>Créer un compte</h3>
            <label>Identifiant<input value={newUser} onChange={e=>setNewUser(e.target.value)} required/></label>
            <label>Mot de passe<input type="password" value={newUserPassword} onChange={e=>setNewUserPassword(e.target.value)} required minLength={8}/></label>
            <label>Rôle<select value={newUserRole} onChange={e=>setNewUserRole(e.target.value)}><option value="viewer">Viewer</option><option value="operator">Operator</option><option value="ai-agent">AI Agent</option><option value="admin">Admin</option></select></label>
            <button disabled={submitting}>Créer</button>
          </form>
        </> : <p>Cette section nécessite un compte administrateur.</p>)}
        <div hidden={tab !== 'ai'}><Assistant request={api} draft={assistantDraft} active={tab === 'ai'}/></div>
        {tab==='logs' && <pre className="logs">{logs || 'Aucune entrée du journal système.'}</pre>}
      </section>
    </main>
  );
}

function Brand() {
  return <div className="brand"><span className="mark"><Activity size={24}/></span><div><strong>NexOS</strong><small>Control</small></div></div>;
}

function Metric({icon: Icon,label,value,detail,progress}: {
  icon: typeof Activity; label: string; value: string | number; detail: string; progress?: number | null;
}) {
  return <article className="metric"><div><span className="icon-tile"><Icon size={19}/></span><small>{label}</small></div>
    <strong>{value}</strong><span>{detail}</span>
    {progress != null && <progress aria-label="Mémoire utilisée" value={progress} max={100}/>}
  </article>;
}

function Table({columns,rows,actions}: {columns:string[];rows:any[][];actions?:ReactElement[]}) {
  return <div className="table-wrap"><table><thead><tr>{columns.map(c=><th key={c}>{c}</th>)}{actions&&<th>Actions</th>}</tr></thead><tbody>{rows.map((r,i)=><tr key={i}>{r.map((v,j)=><td key={j}>{String(v)}</td>)}{actions&&<td>{actions[i]}</td>}</tr>)}</tbody></table></div>;
}
