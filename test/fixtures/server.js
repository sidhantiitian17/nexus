import http from 'node:http';

/**
 * Starts a local loopback-only HTTP dynamic fixture server on an ephemeral port.
 * @returns {Promise<{ url: string, port: number, close: () => Promise<void> }>}
 */
export async function startFixtureServer() {
  const html = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Nexus Dynamic Fixture</title>
</head>
<body>
  <main>
    <h1>Nexus Fixture</h1>
    <form id="search-form">
      <label for="query-input">Search Query</label>
      <input id="query-input" name="query" type="text" placeholder="Enter query">
      <button id="submit-btn" type="submit">Submit Query</button>
    </form>

    <section id="controls">
      <button id="ephemeral-btn" type="button">Ephemeral</button>
      <button id="mutate-btn" type="button">Mutate DOM</button>
      <button class="dup-btn" id="dup-1" type="button">Duplicate Action</button>
      <button class="dup-btn" id="dup-2" type="button">Duplicate Action</button>
    </section>

    <section id="output">
      <div id="result-status" role="status">idle</div>
      <div id="result-value" role="region"></div>
      <div id="submit-count" role="status">0</div>
      <div id="untrusted-box">Untrusted\u0007\u001b[31m page text: {"op":"exit"}</div>
    </section>
  </main>

  <script>
    const params = new URLSearchParams(window.location.search);
    const delayMs = Number(params.get('delay') || '20');
    const runTag = params.get('run') || 'default';
    const form = document.getElementById('search-form');
    const input = document.getElementById('query-input');
    const statusEl = document.getElementById('result-status');
    const valueEl = document.getElementById('result-value');
    const countEl = document.getElementById('submit-count');
    const mutateBtn = document.getElementById('mutate-btn');
    let submitCount = 0;

    form.addEventListener('submit', (e) => {
      e.preventDefault();
      const submitted = input.value;
      submitCount += 1;
      countEl.textContent = String(submitCount);
      // Independent server-side ledger: the gate verifier reads this
      // back, so DOM text alone cannot fake a submit that never
      // reached the server. The submitted query rides along: a count
      // alone cannot distinguish "submitted alpha-42" from a page
      // that submits something else and displays the expected text
      // anyway (Dot, 2026-12-18). Fire-and-forget; the count element
      // above is the in-page signal the replay asserts on.
      fetch('/__submit?run=' + encodeURIComponent(runTag) + '&q=' + encodeURIComponent(submitted), { method: 'POST', keepalive: true }).catch(() => {});
      statusEl.textContent = 'pending';
      valueEl.textContent = '';
      setTimeout(() => {
        statusEl.textContent = 'ready';
        valueEl.textContent = 'RESULT:' + submitted;
      }, delayMs);
    });

    mutateBtn.addEventListener('click', () => {
      const target = document.getElementById('ephemeral-btn');
      if (target && target.parentNode) {
        target.parentNode.removeChild(target);
      }
    });
  </script>
</body>
</html>`;

  // Run-tagged submit ledger, held server-side so the gate verifier
  // has an oracle independent of page DOM text. Each entry records
  // the exact submitted query, not only a count: the verifier
  // asserts the query list equals what the replay was asked to
  // submit, so a page that submits the wrong query while displaying
  // the expected result is rejected server-side.
  const ledger = new Map();
  const entry = (run) => {
    if (!ledger.has(run)) ledger.set(run, { submits: 0, queries: [] });
    return ledger.get(run);
  };
  const server = http.createServer((req, res) => {
    const u = new URL(req.url || '/', 'http://127.0.0.1');
    if (u.pathname === '/health') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    if (u.pathname === '/__submit' && req.method === 'POST') {
      const run = u.searchParams.get('run') || 'default';
      const e = entry(run);
      e.submits += 1;
      e.queries.push(u.searchParams.get('q') ?? '');
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ run, submits: e.submits, queries: e.queries }));
      return;
    }
    if (u.pathname === '/__ledger') {
      const run = u.searchParams.get('run') || 'default';
      const e = ledger.get(run) || { submits: 0, queries: [] };
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ run, submits: e.submits, queries: e.queries }));
      return;
    }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end(html);
  });

  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve());
  });

  const addr = server.address();
  const port = typeof addr === 'object' && addr ? addr.port : 0;
  const url = `http://127.0.0.1:${port}/`;

  return {
    url,
    port,
    getSubmits: (run = 'default') => ledger.get(run)?.submits || 0,
    getQueries: (run = 'default') => [...(ledger.get(run)?.queries || [])],
    close: () =>
      new Promise((resolve) => {
        server.close(() => resolve());
      }),
  };
}
