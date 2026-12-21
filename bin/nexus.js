#!/usr/bin/env node
import fs from 'node:fs';
import readline from 'node:readline';
import { compactResponse } from '../src/compact.js';
import { ErrorCode, NexusError, toNexusError } from '../src/errors.js';
import { NexusExecutor } from '../src/executor.js';
import { parseInteractiveInput } from '../src/protocol.js';
import { parseJsonlScript } from '../src/replay.js';

function printHelp() {
  const lines = [
    'Nexus Browser Runtime CLI',
    '',
    'Usage:',
    '  nexus [options]                     Interactive REPL (TTY) or JSONL stream (piped stdin)',
    '  nexus --jsonl [options]             Strict JSONL request/response streaming on stdin/stdout',
    '  nexus replay <file.jsonl> [options] Deterministic parameterized batch replay (stop on failure)',
    '',
    'Options:',
    '  --interactive            Force interactive line prompt mode',
    '  --jsonl                  Force JSONL streaming mode',
    '  --chrome <abs-path>      Explicit absolute Chrome/Chromium binary path',
    '  --cdp <loopback-url>     Attach to existing loopback CDP URL using an isolated context',
    '  --runtime-dir <dir>      Base directory for isolated temporary session state',
    '  --mock                   Use deterministic in-memory driver (for offline tests/protocol check)',
    '  --compact                Emit token-saving compact JSON output (JSONL and replay)',
    '  --params <json>          JSON object of replay parameters',
    '  --params-file <file>     JSON file of replay parameters',
    '  --allow-file             Allow file:// navigation URLs',
    '  --help                   Show this help text',
    '',
    'Interactive commands:',
    '  open <url> | discover | click <target> | fill <target> <value> | press [target] <key>',
    '  extract <target> [text|value|html] | wait <selector|text|load|networkidle> [arg] [ms]',
    '  assert <target> <equals|contains|matches|visible> [expected] | ping | reset | exit',
  ];
  process.stdout.write(`${lines.join('\n')}\n`);
}

function parseArgs(argv) {
  const opts = {
    mode: null, // 'interactive' | 'jsonl' | 'replay'
    replayFile: null,
    chromePath: process.env.NEXUS_CHROME_PATH || undefined,
    cdpUrl: process.env.NEXUS_CDP_URL || undefined,
    runtimeDir: process.env.NEXUS_RUNTIME_DIR || undefined,
    mock: false,
    compact: false,
    allowFile: false,
    params: {},
    help: false,
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') {
      opts.help = true;
    } else if (arg === '--interactive' || arg === '-i') {
      opts.mode = 'interactive';
    } else if (arg === '--jsonl') {
      opts.mode = 'jsonl';
    } else if (arg === '--mock') {
      opts.mock = true;
    } else if (arg === '--compact') {
      opts.compact = true;
    } else if (arg === '--allow-file') {
      opts.allowFile = true;
    } else if (arg === '--chrome') {
      opts.chromePath = argv[++i];
    } else if (arg === '--cdp') {
      opts.cdpUrl = argv[++i];
    } else if (arg === '--runtime-dir') {
      opts.runtimeDir = argv[++i];
    } else if (arg === '--params') {
      const rawParams = argv[++i] || '{}';
      try {
        opts.params = JSON.parse(rawParams);
      } catch {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Invalid JSON in --params');
      }
    } else if (arg === '--params-file') {
      const paramsPath = argv[++i];
      if (!paramsPath) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Missing file path for --params-file');
      }
      const rawParams = fs.readFileSync(paramsPath, 'utf8');
      try {
        opts.params = JSON.parse(rawParams);
      } catch {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Invalid JSON in --params-file');
      }
    } else if (arg === 'replay' && !opts.replayFile) {
      opts.mode = 'replay';
      opts.replayFile = argv[++i];
    } else if (!arg.startsWith('-') && !opts.replayFile && opts.mode === 'replay') {
      opts.replayFile = arg;
    } else {
      throw new Error(`Unknown CLI argument: ${arg}`);
    }
  }

  if (!opts.mode) {
    opts.mode = process.stdin.isTTY ? 'interactive' : 'jsonl';
  }
  return opts;
}

async function createExecutor(opts) {
  if (opts.mock) {
    const { MockBrowserDriver } = await import('../src/driver-mock.js');
    return new NexusExecutor(new MockBrowserDriver({ runtimeDir: opts.runtimeDir }));
  }
  const { PlaywrightBrowserDriver } = await import('../src/driver-playwright.js');
  return new NexusExecutor(
    new PlaywrightBrowserDriver({
      executablePath: opts.chromePath,
      cdpUrl: opts.cdpUrl,
      runtimeDir: opts.runtimeDir,
      allowFileUrls: opts.allowFile,
    })
  );
}

async function runReplayMode(executor, opts) {
  if (!opts.replayFile) {
    throw new Error('replay subcommand requires a JSONL file path');
  }
  const content = fs.readFileSync(opts.replayFile, 'utf8');
  const parsedSteps = parseJsonlScript(content);
  const res = await executor.execute({
    id: 'replay',
    op: 'replay',
    steps: parsedSteps.map((s) => s.command),
    params: opts.params,
    stopOnFailure: true,
  });
  const output = opts.compact ? compactResponse(res) : res;
  process.stdout.write(`${JSON.stringify(output)}\n`);
  await executor.close();
  process.exitCode = res.ok ? 0 : 1;
}

async function runStreamMode(executor, interactive, compact = false) {
  const rl = readline.createInterface({
    input: process.stdin,
    crlfDelay: Infinity,
    terminal: interactive && Boolean(process.stdin.isTTY),
  });

  if (interactive) {
    process.stdout.write('nexus> ');
  }

  let shouldExit = false;

  for await (const line of rl) {
    const trimmed = line.trim();
    if (!trimmed) {
      if (interactive) process.stdout.write('nexus> ');
      continue;
    }

    let response;
    if (interactive) {
      let rawCmd;
      try {
        rawCmd = parseInteractiveInput(trimmed);
      } catch (err) {
        response = {
          ok: false,
          id: null,
          op: null,
          error: toNexusError(err, ErrorCode.MALFORMED_INPUT).toJSON(),
          modelCalls: 0,
        };
      }
      if (!response && rawCmd?.op === 'help') {
        printHelp();
        process.stdout.write('nexus> ');
        continue;
      }
      if (!response && rawCmd) {
        response = await executor.execute(rawCmd);
      }
    } else {
      let rawCmd;
      try {
        rawCmd = JSON.parse(trimmed);
      } catch {
        response = {
          ok: false,
          id: null,
          op: null,
          error: new NexusError(ErrorCode.MALFORMED_INPUT, 'Invalid JSON command').toJSON(),
          modelCalls: 0,
        };
      }
      if (!response) {
        response = await executor.execute(rawCmd);
      }
    }

    if (response) {
      const output = !interactive && compact ? compactResponse(response) : response;
      process.stdout.write(`${JSON.stringify(output)}\n`);
      if (response.op === 'exit' && response.ok) {
        shouldExit = true;
        break;
      }
    }

    if (interactive) {
      process.stdout.write('nexus> ');
    }
  }

  rl.close();
  if (!shouldExit) {
    await executor.close();
  }
}

async function main() {
  let opts;
  try {
    opts = parseArgs(process.argv.slice(2));
  } catch (err) {
    process.stderr.write(`${JSON.stringify({ ok: false, error: { code: ErrorCode.MALFORMED_INPUT, message: err.message } })}\n`);
    process.exitCode = 2;
    return;
  }

  if (opts.help) {
    printHelp();
    return;
  }

  const executor = await createExecutor(opts);
  const shutdown = async (signal) => {
    try {
      await executor.close();
    } finally {
      process.exit(signal ? 128 : 0);
    }
  };

  process.once('SIGINT', () => shutdown('SIGINT'));
  process.once('SIGTERM', () => shutdown('SIGTERM'));
  process.once('SIGHUP', () => shutdown('SIGHUP'));

  try {
    if (opts.mode === 'replay') {
      await runReplayMode(executor, opts);
    } else {
      await runStreamMode(executor, opts.mode === 'interactive', opts.compact);
    }
  } finally {
    await executor.close();
  }
}

main().catch((err) => {
  process.stderr.write(`${JSON.stringify({ ok: false, error: toNexusError(err).toJSON() })}\n`);
  process.exitCode = 1;
});
