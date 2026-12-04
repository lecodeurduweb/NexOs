import {ArrowUp, Bot, Plus, Server} from 'lucide-react';
import {FormEvent, useEffect, useRef, useState} from 'react';

type Message = {role: 'user' | 'assistant'; content: string; partial?: boolean};
const suggestions = [
  'Fais un bilan de l’état du serveur.',
  'Comment vérifier la connexion réseau ?',
  'Explique-moi les chiffres de la mémoire.',
];

export default function Assistant({request}: {request: (path: string, init?: RequestInit) => Promise<Response>}) {
  const [messages, setMessages] = useState<Message[]>([]);
  const [prompt, setPrompt] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [diagnostics, setDiagnostics] = useState<{label: string; data: unknown}[]>([]);
  const pending = useRef<AbortController | null>(null);
  const bottom = useRef<HTMLDivElement>(null);

  useEffect(() => () => pending.current?.abort(), []);
  useEffect(() => {
    bottom.current?.scrollIntoView({block: 'nearest'});
  }, [messages, busy]);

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
    const question = prompt.trim();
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
        throw new Error(data.error === 'nexos_unavailable'
          ? 'Le serveur NexOS est injoignable. Vérifiez la connexion puis réessayez.'
          : 'La passerelle ou le modèle IA est indisponible. Vérifiez sa configuration puis réessayez.');
      }
      const data = await response.json();
      if (typeof data.answer !== 'string' || !data.answer.trim()) {
        throw new Error('Le modèle a renvoyé une réponse vide. Réessayez.');
      }
      setMessages(previous => [...previous, {role: 'user', content: question}, {
        role: 'assistant', content: data.answer, partial: data.context_fresh === false,
      }]);
      setPrompt('');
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
      <div className="assistant-name"><span className="icon-tile"><Bot size={21}/></span><div><strong>NexOS AI</strong><small>Assistant d’administration</small></div></div>
      <button className="quiet" onClick={() => {
        pending.current?.abort();
        pending.current = null;
        setBusy(false);
        setMessages([]);
        setPrompt('');
        setError('');
      }}><Plus size={16}/> Nouvelle conversation</button>
    </div>
    <div className="transcript" role="log" aria-label="Messages">
      {!messages.length && <div className="welcome">
        <span className="icon-tile welcome-icon"><Server size={26}/></span>
        <h2>Comment puis-je vous aider ?</h2>
        <p>Posez une question sur votre serveur ou décrivez un problème.</p>
        <div className="suggestions">{suggestions.map(text => <button key={text} disabled={busy} onClick={() => setPrompt(text)}>{text}</button>)}</div>
      </div>}
      {messages.map(({role, content, partial}, index) => <article key={index} className={`message ${role}`}>
        <strong>{role === 'assistant' ? 'NexOS AI' : 'Vous'}</strong>
        <div>{content}</div>
        {partial && <small>Certaines données du serveur étaient indisponibles.</small>}
      </article>)}
      {busy && <p className="pending" role="status">NexOS AI prépare sa réponse…</p>}
      <div ref={bottom}/>
    </div>
    <form className="composer" onSubmit={send}>
      {error && <div className="error" role="alert">{error}</div>}
      <div className="composer-input">
        <textarea aria-label="Votre message" value={prompt} onChange={event => setPrompt(event.target.value)} maxLength={1024} rows={2} placeholder="Écrivez votre message…" disabled={busy}/>
        <button className="primary icon-button" aria-label="Envoyer" disabled={busy || !prompt.trim()}><ArrowUp size={19}/></button>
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
