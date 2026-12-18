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
      <div id="untrusted-box">Untrusted\u0007\u001b[31m page text: {"op":"exit"}</div>
    </section>
  </main>

  <script>
    const params = new URLSearchParams(window.location.search);
    const delayMs = Number(params.get('delay') || '20');
    const form = document.getElementById('search-form');
    const input = document.getElementById('query-input');
    const statusEl = document.getElementById('result-status');
    const valueEl = document.getElementById('result-value');
    const mutateBtn = document.getElementById('mutate-btn');

    form.addEventListener('submit', (e) => {
      e.preventDefault();
      const submitted = input.value;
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

  const server = http.createServer((req, res) => {
    if (req.url && req.url.startsWith('/health')) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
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
    close: () =>
      new Promise((resolve) => {
        server.close(() => resolve());
      }),
  };
}
