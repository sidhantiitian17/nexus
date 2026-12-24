"use strict";
// Every text from a file, the AI or the person goes in as text, never as HTML.
const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => {
  const n = Object.assign(document.createElement(tag), props);
  n.append(...kids.filter((k) => k != null));
  return n;
};
const slot = "nexus-key";
let key = localStorage.getItem(slot) || "";
let state = null;
let chosen = null;
let picked = [];
let askShown = "";
let resultShown = "";
const names = {
  planning: "plan ban raha hai", working: "chal raha hai", review: "dekh lein",
  done: "ho gaya", stopped: "ruka", failed: "nahi hua",
};
const marks = { planned: "·", running: "…", asking: "?", done: "✓", refused: "–" };

async function call(method, path, body, raw) {
  const r = await fetch(path, {
    method,
    headers: { "x-nexus-key": key },
    body: raw ? body : body === undefined ? undefined : JSON.stringify(body),
  });
  if (r.ok) return r;
  const e = (await r.json().catch(() => ({}))).error || {};
  throw Object.assign(new Error(e.message || "Nexus se jawab nahi mila"), { status: r.status });
}
const say = (t, bad) => { $("line").textContent = t; $("line").classList.toggle("bad", !!bad); };
const act = (f) => async (...a) => { try { await f(...a); } catch (e) { say(e.message, true); } };

async function enter() {
  const first = location.hash.slice(1);
  if (!first) return;
  history.replaceState(null, "", "/");
  key = first;
  const r = await call("POST", "/api/enter");
  key = (await r.json()).key;
  localStorage.setItem(slot, key);
}

async function follow() {
  let since = 0;
  for (;;) {
    try {
      state = await (await call("GET", `/api/state?since=${since}`)).json();
      since = state.version;
      draw();
    } catch (e) {
      if (e.status === 401) { say("Yeh page purana hai. Terminal mein `nexus app` dobara chalayein.", true); return; }
      say("Nexus app band hai. Terminal mein `nexus app` chalayein.", true);
      await new Promise((r) => setTimeout(r, 1500));
      since = 0;
    }
  }
}

const running = (j) => j.status === "planning" || j.status === "working";
const needsYou = (j) => !!j.ask || j.status === "review";

function draw() {
  const jobs = state.jobs;
  if (!jobs.some((j) => j.id === chosen)) chosen = null;
  $("jobs").replaceChildren(...jobs.map((j) => {
    const b = el("button", { type: "button", className: needsYou(j) ? "you" : "" },
      el("strong", { textContent: j.title || j.task }),
      el("small", { textContent: j.ask ? "aapka jawab chahiye" : names[j.status] }));
    b.setAttribute("aria-current", j.id === chosen);
    b.onclick = () => { chosen = j.id; draw(); };
    return b;
  }));
  const live = jobs.filter(running).length;
  const you = jobs.filter(needsYou).length;
  if (!$("line").classList.contains("bad")) say(live || you ? `${live} chal rahe, ${you} aapke liye` : "");
  $("stop-all").hidden = !live;
  document.title = you ? `(${you}) Nexus` : "Nexus";
  const sel = $("agent");
  if ([...sel.options].map((o) => o.value).join() !== state.agents.join()) {
    sel.replaceChildren(...state.agents.map((a) => el("option", { value: a, textContent: a })));
  }
  sel.hidden = state.agents.length < 2;
  if (!state.agents.length) say("Koi AI nahi mila. Claude Code install karke usme login karein, phir yeh page dobara kholein.", true);
  $("empty").hidden = !!chosen;
  $("view").hidden = !chosen;
  if (chosen) drawJob(jobs.find((j) => j.id === chosen));
}

function drawJob(j) {
  $("task").textContent = [j.task, ...j.notes].join("\n> ");
  $("files").replaceChildren(...j.files.map((f) => el("span", { textContent: f.name })));
  $("plan").replaceChildren(...j.steps.map((s) => el("li", { className: s.state },
    el("span", { className: "mark", textContent: marks[s.state] }),
    el("span", { textContent: s.says }),
    el("time", { textContent: s.ms == null ? "" : `${s.ms.toFixed(1)} ms` }),
    s.why ? el("small", { textContent: `AI: ${s.why}` }) : null)));
  // Only redrawn when the question changes: typed words must stay.
  const ask = JSON.stringify([j.id, j.ask]);
  if (ask !== askShown) { askShown = ask; $("ask").replaceChildren(...(j.ask ? [askCard(j)] : [])); }
  const result = JSON.stringify([j.id, j.status, j.message, j.outputs.map((o) => o.sha256)]);
  if (result !== resultShown) { resultShown = result; $("result").replaceChildren(resultCard(j)); }
}

const button = (text, f, main) => {
  const b = el("button", { type: "button", textContent: text, className: main ? "main" : "" });
  b.onclick = act(async () => { b.disabled = true; try { await f(); } finally { b.disabled = false; } });
  return b;
};

function askCard(j) {
  const a = j.ask;
  const step = a.step || "plan";
  const answer = (more) => call("POST", `/api/jobs/${j.id}/answer`, { step, ...more });
  const card = el("div", { className: "card wait" });
  if (a.kind === "values") {
    const inputs = a.labels.map((l) => el("input", { type: "text", name: l, autocomplete: "off" }));
    const save = el("input", { type: "checkbox" });
    card.append(el("p", { textContent: "Yeh jaankari nahi mili. Aap likhein, AI ko value nahi dikhegi. Khaali chhodenge to file mein jagah khaali rahegi." }),
      ...inputs.map((i) => el("label", {}, i.name, i)),
      el("label", { className: "check" }, save, "Agli baar ke liye meri details mein rakhein"),
      el("div", { className: "row" }, button("Bhar dein", () => answer({
        values: Object.fromEntries(inputs.map((i) => [i.name, i.value])), save: save.checked,
      }), true)));
  } else {
    const plan = a.kind === "plan";
    card.append(el("p", { textContent: plan ? "Yeh plan theek hai?" : `Permission: ${j.asking ? j.asking.says : ""}` }),
      el("div", { className: "row" },
        button(plan ? "Nahi, rok dein" : "Nahi", () => answer({ yes: false })),
        button(plan ? "Shuru karein" : "Haan, is baar", () => answer({ yes: true }), true)));
  }
  return card;
}

function resultCard(j) {
  const box = el("div", { className: "card" });
  if (running(j)) {
    if (!j.ask) box.append(el("p", { className: "quiet", textContent: names[j.status] }));
    box.append(changeRow(j, "Beech mein kuch badalna ho to likhein"),
      el("div", { className: "row" }, button("Yeh kaam rokein", () => call("POST", `/api/jobs/${j.id}/stop`))));
    return box;
  }
  if (j.message) box.append(el("p", { textContent: j.message }));
  for (const o of j.outputs) box.append(outputView(j, o));
  if (j.status === "review") {
    box.append(el("p", { className: "quiet", textContent: "Sign, seal, declaration aur portal par file karna aapka kaam hai." }),
      el("div", { className: "row" }, button("Sab sahi hai, file dein", async () => {
        await call("POST", `/api/jobs/${j.id}/approve`);
        for (const o of j.outputs) await take(j, o);
      }, true)));
  }
  const all = (j.ended_ms || j.started_ms) - j.started_ms;
  box.append(el("p", { className: "quiet", textContent:
    `Nexus ka kaam ${j.nexus_ms.toFixed(0)} ms, poora kaam ${(all / 1000).toFixed(0)} second (AI aur aapke jawab ke saath)` }));
  box.append(changeRow(j, "Kuch badalna hai? Likhein"),
    el("div", { className: "row" }, button("Yeh kaam aur iski files mitayein", async () => {
      if (confirm("Is kaam ki saari files is computer ke Nexus folder se hat jayengi. Mitaun?")) await call("DELETE", `/api/jobs/${j.id}`);
    })));
  return box;
}

function changeRow(j, hint) {
  const i = el("input", { type: "text", placeholder: hint });
  i.setAttribute("aria-label", hint);
  const send = act(async () => {
    if (!i.value.trim()) return;
    await call("POST", `/api/jobs/${j.id}/say`, { text: i.value });
    i.value = "";
  });
  i.onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); send(); } };
  const label = el("label", {}, i);
  return label;
}

function outputView(j, o) {
  const row = (r) => el("tr", { className: o.unsure.includes(r.id) ? "look" : "" },
    r.place ? el("th", { textContent: r.place }) : null,
    el("td", { colSpan: r.place ? 1 : 2, textContent: r.value || "(hata diya)" },
      o.unsure.includes(r.id) ? el("div", { textContent: "AI ko pakka nahi, dekh lein" }) : null));
  const list = (title, items) => items.length
    ? el("details", {}, el("summary", { textContent: `${title}: ${items.length}` }),
      el("ul", {}, ...items.map((t) => el("li", { textContent: t })))) : null;
  return el("div", {},
    el("div", { className: "row" }, el("strong", { textContent: o.name }),
      j.status === "done" ? button("Download", () => take(j, o), true) : null),
    el("table", {}, el("tbody", {}, ...o.rows.map(row))),
    o.empty.length ? el("p", { className: "bad", textContent: `Khaali chhoda: ${o.empty.join(", ")}` }) : null,
    o.results && o.results.length ? el("details", { open: true }, el("summary", { textContent: `Formula ke nateeje: ${o.results.length}` }),
      el("table", {}, el("tbody", {}, ...o.results.map((r) => el("tr", { className: r.value.startsWith("#") ? "look" : "" },
        el("th", { textContent: r.place }), el("td", { textContent: r.value })))))) : null,
    list("Purani lines jo waisi hi hain", o.kept),
    ...o.notes.map((n) => el("p", { className: "quiet", textContent: n })));
}

async function take(j, o) {
  const r = await call("GET", `/api/jobs/${j.id}/out/${encodeURIComponent(o.name)}`);
  const url = URL.createObjectURL(await r.blob());
  el("a", { href: url, download: o.name }).click();
  setTimeout(() => URL.revokeObjectURL(url), 10000);
}

function drawPicked() {
  $("picked").replaceChildren(...picked.map((f, n) => {
    const x = el("button", { type: "button", textContent: "×", ariaLabel: `${f.name} hatao` });
    x.onclick = () => { picked.splice(n, 1); drawPicked(); };
    return el("span", {}, f.name, x);
  }));
}
const addFiles = act(async (files) => {
  for (const f of files) {
    say(`${f.name} jud rahi hai`);
    const r = await call("POST", `/api/files?name=${encodeURIComponent(f.name)}`, f, true);
    picked.push({ id: (await r.json()).file, name: f.name });
    drawPicked();
  }
  say("");
});

$("add").onclick = () => $("pick").click();
$("pick").onchange = async () => { await addFiles([...$("pick").files]); $("pick").value = ""; };
document.addEventListener("dragover", (e) => e.preventDefault());
document.addEventListener("drop", (e) => { e.preventDefault(); addFiles([...e.dataTransfer.files]); });
$("words").onkeydown = (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); $("new").requestSubmit(); }
};
$("new").onsubmit = (e) => { e.preventDefault(); create(); };
const create = act(async () => {
  const task = $("words").value.trim();
  if (!task || $("send").disabled) return;
  $("send").disabled = true;
  try {
    const r = await call("POST", "/api/jobs", {
      task, files: picked.map((f) => f.id), agent: $("agent").value, planFirst: $("plan-first").checked,
    });
    chosen = (await r.json()).job;
    $("words").value = "";
    picked = [];
    drawPicked();
    say("");
  } finally { $("send").disabled = false; }
});

$("facts-open").onclick = () => {
  $("facts-text").value = (state ? state.facts : []).map((f) => `${f.name}: ${f.value}`).join("\n");
  $("facts-error").textContent = "";
  $("facts").showModal();
};
$("facts-close").onclick = () => $("facts").close();
$("facts-save").onclick = async () => {
  const facts = [];
  for (const line of $("facts-text").value.split("\n").map((l) => l.trim()).filter(Boolean)) {
    const at = line.indexOf(":");
    if (at < 1) { $("facts-error").textContent = `Is line mein do bindi (:) nahi hai: ${line}`; return; }
    facts.push({ name: line.slice(0, at).trim(), value: line.slice(at + 1).trim() });
  }
  try { await call("POST", "/api/facts", facts); $("facts").close(); }
  catch (e) { $("facts-error").textContent = e.message; }
};

const stopAll = act(() => call("POST", "/api/stop"));
$("stop-all").onclick = stopAll;
let lastEsc = 0;
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape" || $("facts").open) return;
  if (e.timeStamp - lastEsc < 600) stopAll();
  lastEsc = e.timeStamp;
});

$("examples").append(...[
  "Is tender form ko meri company ki details se bhar do",
  "Is PPT ke design mein naye topic ka content daal do",
  "In do Excel files se ek saaf summary Word file banao",
].map((t) => {
  const b = el("button", { type: "button", textContent: t });
  b.onclick = () => { $("words").value = t; $("words").focus(); };
  return el("li", {}, b);
}));

enter().catch((e) => say(e.message, true)).finally(follow);
