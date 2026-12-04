import {ArrowUp, Bot, PackageSearch, Plus, Sparkles} from 'lucide-react';
import {FormEvent, useEffect, useRef, useState} from 'react';

type AppResult = {name: string; url: string; description: string};
type Message = {role: 'user' | 'assistant'; content: string; partial?: boolean; source?: string; apps?: AppResult[]};
const suggestions = [
  'Fais un bilan de l’état du serveur.',
  'Comment vérifier la connexion réseau ?',
  'Explique-moi les chiffres de la mémoire.',
  'Comment intégrer une application EL0 et préparer une mise à jour ?'
];

export default function Assistant({request, draft, active}: {
  request: (path: string, init?: RequestInit) => Promise<Response>;
  draft: {question: string} | null;
  active: boolean;
}) {
  const [messages, setMessages] = useState<Message[]>([]);
  const [prompt, setPrompt] = useState('');
  const [sourceUrl, setSourceUrl] = useState('');
  const [appQuery, setAppQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [diagnostics, setDiagnostics] = useState<{label: string; data: unknown}[]>([]);
  const pending = useRef<AbortController | null>(null);
  const bottom = useRef<HTMLDivElement>(null);
  const composer = useRef<HTMLTextAreaElement>(null);
  const appliedDraft = useRef<typeof draft>(null);

  useEffect(() => () => pending.current?.abort(), []);
  useEffect(() => {
    bottom.current?.scrollIntoView({block: 'nearest'});
  }, [messages, busy]);

  useEffect(() => {
    if (!active || busy || !draft || appliedDraft.current === draft) return;
    appliedDraft.current = draft;
    setPrompt(draft.question);
    composer.current?.focus();
  }, [active, draft, busy]);

  async function loadDiagnostics() {
    const sections = [
      ['agents', 'Agents'], ['status', 'Moteur'],
      ['history', 'Interventions'], ['memory', 'Mémoire persistante'],
    ];
    const results = await Promise.all(sections.map(async ([path, label]) => {
      try {
        const response = await request(`/api/v1/ai/${path}`);
        if (!response.ok) throw new Error();
        return {label, data: await response.json()};
      } catch {
        return {label, data: 'Données indisponibles'};
      }
    }));
    setDiagnostics(results);
  }

  async function send(event: FormEvent) {
    event.preventDefault();
    const publicTerms = appQuery.trim();
    const question = prompt.trim() || (publicTerms ? 'Évalue les résultats pour une installation sur NexOS.' : '');
    if (!question || pending.current) return;
    const controller = new AbortController();
    pending.current = controller;
    setError('');
    setBusy(true);
    try {
      const response = await request('/api/control/chat', {
        method: 'POST',
        signal: controller.signal,
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({
          prompt: question,
          source_url: sourceUrl.trim(),
          app_query: publicTerms,
          history: messages.slice(-12).map(({role, content}) => ({
            role, content: Array.from(content).slice(0, 2048).join(''),
          })),
        }),
      });
      if (response.status === 401 || response.status === 403) {
        throw new Error('Votre session ne permet plus d’accéder à l’assistant. Reconnectez-vous.');
      }
      if (!response.ok) {
        const data = await response.json().catch(() => ({}));
        if (data.error === 'app_search_disabled') {
          throw new Error('Activez la recherche d’applications avec NEXOS_AI_APP_SEARCH=1.');
        }
        if (data.error === 'invalid_app_query' || data.error === 'app_search_unavailable') {
          throw new Error('Recherche GitHub indisponible. Vérifiez la connexion et les mots-clés publics.');
        }
        if (data.error === 'web_source_not_allowed' || data.error === 'web_source_unavailable') {
          throw new Error('Source indisponible. Utilisez l’adresse HTTPS d’une page publique sur un domaine autorisé.');
        }
        throw new Error(data.error === 'nexos_unavailable'
          ? 'Le serveur NexOS est injoignable. Vérifiez la connexion puis réessayez.'
          : 'Le modèle IA local est indisponible. Vérifiez le fichier GGUF et réessayez.');
      }
      const data = await response.json();
      if (typeof data.answer !== 'string' || !data.answer.trim()) {
        throw new Error('Le modèle a renvoyé une réponse vide. Réessayez.');
      }
      setMessages(previous => [...previous, {role: 'user', content: question}, {
        role: 'assistant', content: data.answer, partial: data.context_fresh === false, source: data.source_url, apps: data.apps,
      }]);
      setPrompt('');
      setAppQuery('');
    } catch (failure) {
      if (!controller.signal.aborted) {
        setError(failure instanceof Error ? failure.message : 'La demande a échoué. Réessayez.');
      }
    } finally {
      if (pending.current === controller) {
        pending.current = null;
        setBusy(false);
      }
    }
  }

  return <><section className="conversation" aria-label="Conversation avec NexOS AI">
    <div className="conversation-bar">
      <div className="assistant-name"><span className="icon-tile"><Bot size={21}/></span><div><strong>NexOS AI</strong><small>Assistant local</small></div></div>
      <button className="quiet" onClick={() => {
        pending.current?.abort();
        pending.current = null;
        setBusy(false);
        setMessages([]);
        setSourceUrl('');
        setAppQuery('');
        setPrompt('');
        setError('');
      }}><Plus size={16}/> Nouvelle conversation</button>
    </div>
    <div className="transcript" role="log" aria-label="Messages">
      {!messages.length && <div className="welcome">
        <span className="icon-tile welcome-icon"><Sparkles size={26}/></span>
        <h2>Comment puis-je vous aider ?</h2>
        <p>Posez une question sur votre serveur ou décrivez un problème.</p>
        <div className="suggestions">{suggestions.map(text => <button key={text} disabled={busy} onClick={() => {setPrompt(text); composer.current?.focus();}}>{text}</button>)}</div>
      </div>}
      {messages.map(({role, content, partial, source, apps}, index) => <article key={index} className={`message ${role}`}>
        <strong>{role === 'assistant' ? 'NexOS AI' : 'Vous'}</strong>
        <div>{content}</div>
        {source && <small><a href={source} target="_blank" rel="noreferrer">Source Web consultée</a></small>}
        {apps && <div className="app-results">
          <strong>Dépôts GitHub à examiner</strong>
          {apps.length ? apps.map(app => <article key={app.url}>
            <a href={app.url} target="_blank" rel="noreferrer">{app.name}</a>
            {app.description && <small>{app.description}</small>}
          </article>) : <small>Aucun dépôt trouvé.</small>}
          {apps.length > 0 && <small>Pour intégrer une application adaptée, révisez les sources, compilez-les via <code>NEXOS_APP_SOURCE</code> et testez l’image sous QEMU.</small>}
        </div>}
        {partial && <small>Certaines données du serveur étaient indisponibles.</small>}
      </article>)}
      {busy && <p className="pending" role="status">NexOS AI prépare sa réponse…</p>}
      <div ref={bottom}/>
    </div>
    <form className="composer" onSubmit={send}>
      {error && <div className="error" role="alert">{error}</div>}
      <details className="web-source">
        <summary><PackageSearch size={16}/> Rechercher une application sur le Web</summary>
        <label>Mots-clés publics envoyés à GitHub
          <input value={appQuery} onChange={event => setAppQuery(event.target.value)} maxLength={80}
            placeholder="Ex. freestanding json parser" disabled={busy}/>
        </label>
      </details>
      <details className="web-source">
        <summary>Joindre une source Web publique</summary>
        <label>Adresse HTTPS<input type="url" maxLength={1024} value={sourceUrl}
          onChange={event => setSourceUrl(event.target.value)} disabled={busy}/></label>
      </details>
      <div className="composer-input">
        <textarea ref={composer} aria-label="Votre message" value={prompt} onChange={event => setPrompt(event.target.value)} maxLength={1024} rows={2} placeholder="Écrivez votre message…" disabled={busy}/>
        <button className="primary icon-button" aria-label="Envoyer" disabled={busy || (!prompt.trim() && !appQuery.trim())}><ArrowUp size={19}/></button>
      </div>
    </form>
  </section>
  <details className="assistant-diagnostics" onToggle={event => {
    if (event.currentTarget.open) void loadDiagnostics();
  }}>
    <summary>Diagnostics de l’IA</summary>
    {diagnostics.map(({label, data}) => <div key={label}>
      <h3>{label}</h3><pre>{JSON.stringify(data, null, 2)}</pre>
    </div>)}
  </details></>;
}
