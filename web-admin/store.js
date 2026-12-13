'use strict';
// GitHub requests deliberately bypass the dashboard's authenticated api() wrapper.
const storeRoot = 'https://raw.githubusercontent.com/lecodeurduweb/app-NexOs/main/store/';
const storeId = /^NX(?!000000)[0-9]{6}$/;
const storeMessage = text => { document.getElementById('store-msg').textContent = text; };

async function storeDownload(file) {
  const response = await fetch(storeRoot + file, {
    credentials: 'omit', referrerPolicy: 'no-referrer', cache: 'no-store',
    redirect: 'error', signal: AbortSignal.timeout(12000)
  });
  if (!response.ok) throw Error('Téléchargement GitHub impossible');
  return response;
}

async function storeRequest(route, options) {
  const response = await api('/api/v1/store' + route, options);
  if (!response.ok) throw Error(({
    403: 'Connexion HTTPS et compte administrateur nécessaires.',
    409: 'Application modifiée ou lancement en attente. Actualisez le catalogue.',
    503: 'Vérifiez le disque FAT32 de NexOS.',
    400: 'Paquet invalide ou empreinte incorrecte.'
  })[response.status] || 'Erreur NexOS ' + response.status);
  return response.json();
}

async function storeAction(action, app, previous, button) {
  if (action === 'remove' && !confirm('Désinstaller ' + app.name + ' du disque ?')) return;
  button.disabled = true;
  try {
    const query = new URLSearchParams({id:app.id, previous:previous || ''});
    const options = {method:'POST'};
    if (action === 'install') {
      storeMessage('Téléchargement de ' + app.name + '…');
      const data = await (await storeDownload(app.id + '.NXF')).arrayBuffer();
      if (data.byteLength !== app.size) throw Error('Taille incorrecte.');
      query.set('sha256',app.sha256);
      options.body = data;
      options.headers = {'Content-Type':'application/octet-stream'};
    }
    await storeRequest('/' + action + '?' + query, options);
    if (action === 'run') storeMessage('Lancement demandé. Consultez la console UART.');
    else await loadStore(action === 'remove' ? 'Application désinstallée.' : 'Installation vérifiée.');
  } catch (e) { storeMessage(e.message); }
  finally { button.disabled = false; }
}

function storeCard(app, previous) {
  const box = document.createElement('div');
  box.className = 'kpi';
  function add(tag, text) {
    const el = document.createElement(tag);
    el.textContent = text;
    box.append(el);
    return el;
  }
  add('small',app.id + (app.version ? '  ·  v' + app.version : ''));
  add('h3',app.name);
  add('p',app.description);
  function action(label, key) {
    const btn = add('button',label);
    btn.onclick = () => storeAction(key,app,previous,btn);
  }
  if (app.sha256 && previous !== app.sha256)
    action(previous ? 'Mettre à jour' : 'Installer','install');
  if (previous) {
    action('Lancer','run');
    action('Désinstaller','remove');
  }
  return box;
}

async function loadStore(message = '') {
  const grid = document.getElementById('store-apps');
  grid.replaceChildren();
  storeMessage('Lecture du disque…');
  let installed;
  try { installed = await storeRequest(''); }
  catch (e) { storeMessage(e.message); return; }
  const apps = new Map();
  for (const id of Object.keys(installed)) if (storeId.test(id))
    apps.set(id,{id,name:'Application installée',description:'n8n /disk/' + id + '.NXF'});
  const render = () => grid.replaceChildren(...Array.from(apps.values(),a=>storeCard(a,installed[a.id])));
  render();
  storeMessage('Actualisation depuis GitHub…');
  try {
    const cat = await (await storeDownload('catalog.json')).json();
    if (cat.format !== 'NXF1' || !Array.isArray(cat.apps) || cat.apps.length > 100)
      throw Error();
    for (const a of cat.apps) {
      if (typeof a.id !== 'string' || !storeId.test(a.id) ||
          !/^[0-9a-f]{64}$/.test(a.sha256) || !Number.isInteger(a.size) ||
          a.size < 16 || a.size >= 4096 || typeof a.name !== 'string' ||
          typeof a.description !== 'string' || typeof a.version !== 'string') throw Error();
      apps.set(a.id,a);
    }
    render();
    storeMessage(message || cat.apps.length + ' applications au catalogue · ' +
      Object.keys(installed).length + ' installées');
  } catch {
    storeMessage('Catalogue GitHub indisponible. Applications locales uniquement.');
  }
}
