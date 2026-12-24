const $ = (id) => document.getElementById(id);
const frames = { now: $('now'), copy: $('copy') };
let key = sessionStorage.getItem('key') ?? '';
let state = null;
let picked = null; // what the guest told, plus `look` from the source
const scroll = { now: 0, copy: 0 };

async function api(path, body) {
  const r = await fetch(path, {
    method: body === undefined ? 'GET' : 'POST',
    headers: { 'x-nexus-key': key },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const v = await r.json();
  if (v.error) throw new Error(v.error.message);
  return v;
}
function note(text) {
  $('note').hidden = !text;
  $('note').textContent = text ?? '';
}
// A change is sent and its answer waited for; what went wrong is shown.
async function doing(work) {
  try { await work(); note(''); } catch (e) { note(e.message); }
}

const originOf = { now: '', copy: '' };
const tellFrame = (which, m) => frames[which].contentWindow?.postMessage({ nexus: m }, originOf[which]);

addEventListener('message', async (e) => {
  const which = ['now', 'copy'].find((w) => e.source === frames[w].contentWindow && e.origin === originOf[w]);
  const m = e.data?.nexus;
  if (!which || !m) return;
  if (m.ready) {
    tellFrame(which, { pick: $('pick').checked });
    tellFrame(which, { hold: picked ?? { place: '', index: 0 }, scroll: scroll[which] });
    if (which === 'copy' && changedAt) {
      document.body.dataset.shownMs = (performance.now() - changedAt).toFixed(1);
      changedAt = 0;
    }
  } else if (typeof m.scroll === 'number') scroll[which] = m.scroll;
  else if (m.failed) {
    const f = m.failed;
    note(`${which === 'copy' ? 'Copy' : 'App'}: ${f.file ? `${f.file}: ` : ''}${String(f.message).slice(0, 500)}`);
  } else if (m.picked && typeof m.picked.place === 'string') {
    // Places are read in the copy, where the change will be made. Before
    // the first change both views have the same places.
    if (which === 'now' && state.changes.length > 0) {
      note('Badlaav wali copy (daayein) mein click karein.');
      return;
    }
    picked = m.picked;
    tellFrame('copy', { hold: picked });
    await doing(look);
  }
});

async function look() {
  if (!picked) return;
  picked.look = await api('/api/look', { place: picked.place });
  panel();
}
function panel() {
  const l = picked?.look;
  $('panel').hidden = !l;
  $('hint').hidden = !!l;
  if (!l) return;
  $('what').textContent = `<${l.tag}>`;
  $('where').textContent = `${picked.component ? `${picked.component}, ` : ''}${l.file}`;
  $('many').hidden = !(picked.count > 1);
  $('many').textContent = `Yeh hissa page par ${picked.count} jagah hai. Badlaav sab par lagega.`;
  $('text-row').hidden = l.text === null;
  $('text').value = l.text ?? '';
  $('class').value = l.class ?? '';
  $('class').disabled = l.class === null;
  for (const i of document.querySelectorAll('[data-style]')) {
    i.value = l.style[i.dataset.style] ?? '';
    i.placeholder = picked.shown?.[i.dataset.style] ?? '';
    i.disabled = !l.styleFixed;
  }
  $('remove').disabled = !l.removable;
}

let changedAt = 0;
function change(op) {
  const { file, at } = picked.look;
  changedAt = performance.now();
  return doing(() => api('/api/change', { file, change: { at, ...op } }));
}
$('text').onchange = (e) => change({ op: 'text', text: e.target.value.trim() });
$('class').onchange = (e) => change({ op: 'class', value: e.target.value.trim() });
for (const i of document.querySelectorAll('[data-style]')) {
  i.onchange = () => change({ op: 'style', name: i.dataset.style, value: i.value.trim() });
}
$('panel').onsubmit = (e) => e.preventDefault();
$('remove').onclick = async () => { await change({ op: 'remove' }); };
$('pick').onchange = () => { for (const w of ['now', 'copy']) tellFrame(w, { pick: $('pick').checked }); };
$('undo').onclick = () => doing(() => api('/api/undo', {}));
$('drop').onclick = () => doing(() => api('/api/drop', {}));
$('take-back').onclick = () => doing(() => api('/api/take-back', {}));
$('cancel').onclick = () => doing(() => api('/api/cancel', {}));
// The version that is on the screen: a later change is not covered.
$('accept').onclick = (e) => { if (e.isTrusted) doing(() => api('/api/accept', { version: shownVersion })); };
$('ask').onsubmit = (e) => {
  e.preventDefault();
  doing(async () => {
    await api('/api/ask', { text: $('say').value, place: picked?.place });
    $('say').value = '';
  });
};

let shownVersion = 0;
let shownFiles = '';
function show(s) {
  const before = state;
  state = s;
  $('project').textContent = s.project;
  $('agent').textContent = s.agent ? 'AI juda hai' : 'AI abhi juda nahi hai';
  const n = s.changes.length;
  const busy = s.asks.some((a) => a.answer === null);
  $('undo').disabled = $('drop').disabled = n === 0;
  $('accept').disabled = n === 0 || busy;
  $('cancel').hidden = !busy;
  $('take-back').hidden = !(s.canTakeBack && n === 0);
  $('changes').replaceChildren(...s.changes.map((c) => {
    const li = document.createElement('li');
    li.textContent = `${c.file}, line ${c.line}${c.ask ? ' (AI ne kiya)' : ''}`;
    for (const [kind, lines] of [['old', c.before], ['new', c.after]]) {
      if (!lines.length) continue;
      const code = document.createElement('code');
      code.className = kind;
      code.textContent = lines.join('\n');
      li.append(code);
    }
    return li;
  }));
  $('asks').replaceChildren(...s.asks.slice(-5).map((a) => {
    const li = document.createElement('li');
    li.textContent = `"${a.text}": ${a.answer ?? 'AI kar raha hai'}`;
    return li;
  }));
  if (!before) {
    for (const w of ['now', 'copy']) {
      originOf[w] = s[w];
      frames[w].src = `${s[w]}/`;
    }
  } else if (s.version !== before.version) {
    frames.copy.src = `${s.copy}/`;
    // Accepting or taking back changes the project itself.
    if (n === 0) frames.now.src = `${s.now}/`;
    look().catch(() => { picked = null; panel(); });
  }
  shownVersion = s.version;
}

if (location.hash.length > 1) {
  key = location.hash.slice(1);
  history.replaceState(null, '', '/');
  try {
    key = (await api('/api/enter', {})).key;
    sessionStorage.setItem('key', key);
  } catch (e) { note(e.message); }
}
let since = 0;
for (;;) {
  try {
    const s = await api(`/api/state?since=${since}`);
    if (s.count !== since) show(s);
    since = s.count;
  } catch (e) {
    note(e.message);
    await new Promise((ok) => setTimeout(ok, 1500));
  }
}
