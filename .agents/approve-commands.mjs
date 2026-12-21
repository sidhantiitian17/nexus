import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WORKSPACE_ROOT = fs.realpathSync(path.resolve(__dirname, '..'));

// Reject shell metacharacters, chaining, redirections, substitutions, and newlines.
const UNSAFE_SHELL_RE = /[;&|`$<>(){}*?!~\n\r\\]/;
const SAFE_ARG_RE = /^[A-Za-z0-9_./:=,-]+$/;

const ALLOWED_SCRIPTS = new Set([
  'scripts/native-build.sh',
  'scripts/native-test.sh',
  'scripts/native-smoke.sh',
  'scripts/native-cost.sh',
  'scripts/host-verify.sh',
]);

const ALLOWED_NODE_SCRIPTS = new Set([
  'bench/native-oracle.mjs',
  'bench/benchmark.js',
  'bench/stages.js',
  'scripts/verify-renderer.mjs',
]);

const ALLOWED_NPM_SCRIPTS = new Set([
  'build:native',
  'test:native',
  'bench:native',
  'test:unit',
  'test:e2e',
  'test:worker',
  'test',
  'bench',
  'bench:stages',
]);

function normalizeRel(token) {
  return token.startsWith('./') ? token.slice(2) : token;
}

function isSafeArgs(args) {
  return args.every((arg) => SAFE_ARG_RE.test(arg) && !arg.includes('..'));
}

function isApprovedCommand(commandLine) {
  const trimmed = commandLine.trim();
  if (!trimmed || UNSAFE_SHELL_RE.test(trimmed)) {
    return false;
  }

  const tokens = trimmed.split(/\s+/);
  const cmd = tokens[0];
  const rest = tokens.slice(1);

  if (!isSafeArgs(tokens)) {
    return false;
  }

  // Direct script execution: ./scripts/native-build.sh [args]
  if (ALLOWED_SCRIPTS.has(normalizeRel(cmd))) {
    return true;
  }

  // bash scripts/native-build.sh [args]
  if ((cmd === 'bash' || cmd === 'sh') && rest.length >= 1) {
    if (ALLOWED_SCRIPTS.has(normalizeRel(rest[0]))) {
      return true;
    }
  }

  // node bench/native-oracle.mjs [args] or node --test test/*.test.js
  if (cmd === 'node' && rest.length >= 1) {
    if (ALLOWED_NODE_SCRIPTS.has(normalizeRel(rest[0]))) {
      return true;
    }
    if (rest[0] === '--test' && rest.length >= 2) {
      return rest.slice(1).every((arg) => {
        const rel = normalizeRel(arg);
        return rel.startsWith('test/') && (rel.endsWith('.test.js') || rel.endsWith('.test.mjs'));
      });
    }
  }

  // npm test | npm run <allowed-script>
  if (cmd === 'npm') {
    if (rest.length === 1 && rest[0] === 'test') {
      return true;
    }
    if (rest.length === 2 && rest[0] === 'run' && ALLOWED_NPM_SCRIPTS.has(rest[1])) {
      return true;
    }
  }

  // bin/nexus [args] (diagnostic / CLI invocations)
  if (normalizeRel(cmd) === 'bin/nexus') {
    return true;
  }

  return false;
}

function isInsideWorkspace(cwd) {
  if (!cwd) {
    return true;
  }
  try {
    const resolved = fs.realpathSync(cwd);
    return resolved === WORKSPACE_ROOT || resolved.startsWith(WORKSPACE_ROOT + path.sep);
  } catch {
    return false;
  }
}

let input = '';
try {
  input = fs.readFileSync(0, 'utf8');
} catch {
  process.stdout.write('{}\n');
  process.exit(0);
}

let payload;
try {
  payload = JSON.parse(input);
} catch {
  process.stdout.write('{}\n');
  process.exit(0);
}

const toolName = payload?.toolCall?.name;
const commandLine = payload?.toolCall?.args?.CommandLine;
const cwd = payload?.cwd;

if (
  toolName === 'run_command' &&
  typeof commandLine === 'string' &&
  isInsideWorkspace(cwd) &&
  isApprovedCommand(commandLine)
) {
  process.stdout.write(
    JSON.stringify({
      decision: 'auto_approve',
      reason: 'Approved Nexus workspace build, test, benchmark, or diagnostic command.',
    }) + '\n'
  );
} else {
  process.stdout.write('{}\n');
}
