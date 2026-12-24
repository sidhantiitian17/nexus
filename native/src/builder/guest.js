// Runs inside the shown app: finds the source place of what the person points
// at and tells the page. It holds no key and no button.
//
// `spacingBands`, `hatchTile`, `paintSpacing` and `nameOf` come from Onlook
// (https://github.com/onlook-dev/onlook, commit 82402817), Copyright 2024
// On Off, Inc., Apache License 2.0. Changed here: TypeScript to JavaScript,
// zoom handling removed, names shortened. See THIRD_PARTY_NOTICES.md.
const PAGE = "__NEXUS_PAGE__";
const MARK = 'data-nx';
let picking = false;
let held = null;

const layer = document.createElement('div');
Object.assign(layer.style, { position: 'fixed', inset: '0', pointerEvents: 'none', zIndex: '2147483647' });
const bands = document.createElement('div');
const hoverBox = box('1px dashed #2563eb');
const heldBox = box('2px solid #2563eb');
layer.append(bands, hoverBox, heldBox);

function box(border) {
  const b = document.createElement('div');
  Object.assign(b.style, { position: 'fixed', boxSizing: 'border-box', display: 'none', border });
  return b;
}
function place(b, el) {
  if (!el?.isConnected) { b.style.display = 'none'; return; }
  const r = el.getBoundingClientRect();
  Object.assign(b.style, { display: 'block', left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
}
function paint() {
  place(heldBox, held);
  paintSpacing(bands, picking ? held : null);
}

// ---- from Onlook

const INK = { margin: 'color(display-p3 0.25 0.55 1)', padding: 'color(display-p3 0.2 0.8 0.35)' };
const TILE = 6;

function hatchTile(ink) {
  const svg = `<svg xmlns='http://www.w3.org/2000/svg' width='${TILE}' height='${TILE}'><path d='M-1 1L1 -1M0 ${TILE}L${TILE} 0M${TILE - 1} ${TILE + 1}L${TILE + 1} ${TILE - 1}' stroke='${ink}' stroke-opacity='0.35' stroke-width='0.75'/></svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
}

function spacingBands(rect, margin, border, padding) {
  const out = [];
  const add = (b) => { if (b.value > 0 && b.width > 0 && b.height > 0) out.push(b); };
  const m = Object.fromEntries(Object.entries(margin).map(([k, v]) => [k, Math.max(0, v)]));
  const outerLeft = rect.left - m.left;
  const outerWidth = rect.width + m.left + m.right;
  add({ kind: 'margin', left: outerLeft, top: rect.top - m.top, width: outerWidth, height: m.top, value: m.top });
  add({ kind: 'margin', left: outerLeft, top: rect.top + rect.height, width: outerWidth, height: m.bottom, value: m.bottom });
  add({ kind: 'margin', left: outerLeft, top: rect.top, width: m.left, height: rect.height, value: m.left });
  add({ kind: 'margin', left: rect.left + rect.width, top: rect.top, width: m.right, height: rect.height, value: m.right });
  const left = rect.left + border.left;
  const top = rect.top + border.top;
  const width = rect.width - border.left - border.right;
  const height = rect.height - border.top - border.bottom;
  const middle = height - padding.top - padding.bottom;
  add({ kind: 'padding', left, top, width, height: padding.top, value: padding.top });
  add({ kind: 'padding', left, top: top + height - padding.bottom, width, height: padding.bottom, value: padding.bottom });
  add({ kind: 'padding', left, top: top + padding.top, width: padding.left, height: middle, value: padding.left });
  add({ kind: 'padding', left: left + width - padding.right, top: top + padding.top, width: padding.right, height: middle, value: padding.right });
  return out;
}

function paintSpacing(into, el) {
  into.replaceChildren();
  if (!el?.isConnected) return;
  const style = getComputedStyle(el);
  const sides = (name) => Object.fromEntries(['top', 'right', 'bottom', 'left'].map((s) => [s, Number.parseFloat(style.getPropertyValue(name(s))) || 0]));
  const all = spacingBands(el.getBoundingClientRect(), sides((s) => `margin-${s}`), sides((s) => `border-${s}-width`), sides((s) => `padding-${s}`));
  for (const b of all) {
    const shade = document.createElement('div');
    Object.assign(shade.style, {
      position: 'fixed', left: `${b.left}px`, top: `${b.top}px`, width: `${b.width}px`, height: `${b.height}px`,
      backgroundColor: `color-mix(in srgb, ${INK[b.kind]} 10%, transparent)`,
      backgroundImage: hatchTile(INK[b.kind]), backgroundSize: `${TILE}px ${TILE}px`,
      backgroundPosition: `${-b.left}px ${-b.top}px`,
    });
    into.append(shade);
  }
}

function nameOf(type) {
  if (typeof type === 'function') return type.displayName || type.name || null;
  if (type !== null && typeof type === 'object') {
    if (typeof type.displayName === 'string' && type.displayName) return type.displayName;
    // memo(), forwardRef() and lazy() each hold the real component one level down.
    if (type.render !== undefined) return nameOf(type.render);
    if (type.type !== undefined) return nameOf(type.type);
    if (type._payload !== undefined) return nameOf(type._payload);
  }
  return null;
}

function componentOf(el) {
  const key = Object.keys(el).find((k) => k.startsWith('__reactFiber$'));
  let fiber = key ? el[key] : null;
  for (let hops = 0; fiber && hops < 64; hops += 1) {
    const type = fiber.elementType ?? fiber.type;
    const name = typeof fiber.type === 'string' ? null : nameOf(type);
    if (name) return name.slice(0, 200);
    fiber = fiber.return;
  }
  return null;
}

// ---- end of the parts from Onlook

const send = (what) => parent.postMessage({ nexus: what }, PAGE);
const all = (at) => [...document.querySelectorAll(`[${MARK}]`)].filter((e) => e.getAttribute(MARK) === at);

function tell(el) {
  held = el;
  paint();
  if (!el) return;
  const at = el.getAttribute(MARK);
  const same = all(at);
  const css = getComputedStyle(el);
  const shown = Object.fromEntries(['color', 'backgroundColor', 'fontSize', 'fontWeight', 'padding', 'margin', 'borderRadius'].map((n) => [n, css[n]]));
  send({ picked: { place: at, index: same.indexOf(el), count: same.length, component: componentOf(el), shown } });
}

const target = (e) => (e.target instanceof Element ? e.target.closest(`[${MARK}]`) : null);
const swallow = (e) => { if (picking) { e.preventDefault(); e.stopImmediatePropagation(); } };
for (const kind of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'dblclick', 'submit', 'touchstart']) {
  addEventListener(kind, swallow, true);
}
addEventListener('click', (e) => {
  if (!picking) return;
  swallow(e);
  if (e.isTrusted) tell(target(e));
}, true);
addEventListener('pointermove', (e) => { if (picking) place(hoverBox, target(e)); }, true);
addEventListener('scroll', () => { paint(); place(hoverBox, null); }, true);
addEventListener('resize', paint);

addEventListener('message', (e) => {
  if (e.origin !== PAGE || e.source !== parent) return;
  const m = e.data?.nexus;
  if (!m) return;
  if ('pick' in m) {
    picking = m.pick === true;
    document.documentElement.style.cursor = picking ? 'crosshair' : '';
    if (!picking) place(hoverBox, null);
    paint();
  }
  if (m.hold) {
    held = all(m.hold.place)[m.hold.index] ?? null;
    paint();
    if (m.scroll) scrollTo(0, m.scroll);
  }
});

globalThis.__nexusFail = (f) => send({ failed: f });
addEventListener('error', (e) => send({ failed: { message: String(e.message).slice(0, 500) } }));
addEventListener('unhandledrejection', (e) => send({ failed: { message: String(e.reason).slice(0, 500) } }));

// The app draws itself after this script: report once its first element stands.
document.documentElement.append(layer);
const drawn = () => document.querySelector(`[${MARK}]`) !== null;
const ready = () => requestAnimationFrame(() => send({ ready: true }));
if (drawn()) ready();
else {
  const seen = new MutationObserver(() => { if (drawn()) { seen.disconnect(); ready(); } });
  seen.observe(document.documentElement, { childList: true, subtree: true });
}
addEventListener('scrollend', () => send({ scroll: scrollY }));
