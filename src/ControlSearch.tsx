import {ArrowRight, Bot, Search} from 'lucide-react';
import {FormEvent, useEffect, useRef, useState} from 'react';

type Section = {id: string; name: string; keywords: string};

function normalize(text: string) {
  return text.toLowerCase().normalize('NFD').replace(/\p{Diacritic}/gu, '');
}

export default function ControlSearch({sections, onNavigate, onAsk}: {
  sections: Section[];
  onNavigate: (id: string) => void;
  onAsk: (question: string) => void;
}) {
  const [query, setQuery] = useState('');
  const [open, setOpen] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const question = query.trim();
  const terms = normalize(question).split(/\s+/);
  const results = question ? sections.filter(({name, keywords}) => {
    const text = normalize(`${name} ${keywords}`);
    return terms.every(term => text.includes(term));
  }) : [];

  useEffect(() => {
    function focusSearch(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        input.current?.focus();
        input.current?.select();
        setOpen(true);
      }
    }
    window.addEventListener('keydown', focusSearch);
    return () => window.removeEventListener('keydown', focusSearch);
  }, []);

  function select(action: () => void) {
    setOpen(false);
    setQuery('');
    action();
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!question) return;
    if (results.length) select(() => onNavigate(results[0].id));
    else select(() => onAsk(question));
  }

  return <form className="control-search" role="search" aria-label="Recherche NexOS" onSubmit={submit}
    onBlur={event => {
      if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
    }}
    onKeyDown={event => {
      if (event.key === 'Escape') {
        input.current?.focus();
        setOpen(false);
      }
    }}>
    <div className="search-field">
      <Search size={17} aria-hidden="true"/>
      <input ref={input} type="search" aria-label="Rechercher dans NexOS" maxLength={1024}
        placeholder="Rechercher ou poser une question…" value={query} onFocus={() => setOpen(true)}
        onChange={event => {setQuery(event.target.value); setOpen(true);}}/>
      <kbd>Ctrl / ⌘ K</kbd>
    </div>
    {open && question && <div className="search-results">
      {results.map(({id, name}) => <button key={id} type="button" onClick={() => select(() => onNavigate(id))}>
        <Search size={15} aria-hidden="true"/><span>{name}</span><ArrowRight size={15} aria-hidden="true"/>
      </button>)}
      <button className="search-ask" type="button" onClick={() => select(() => onAsk(question))}>
        <Bot size={17} aria-hidden="true"/><span>Demander à l’assistant</span><ArrowRight size={15} aria-hidden="true"/>
      </button>
    </div>}
  </form>;
}
