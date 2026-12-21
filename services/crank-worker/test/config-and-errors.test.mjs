import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const srcDir = path.resolve(__dirname, '..', 'src');

// ---------------------------------------------------------------------------
// Hermetic loader: transpile the TypeScript sources on the fly so the tests
// never depend on a pre-built dist/ directory or on network access.
// ---------------------------------------------------------------------------
async function loadTsModule(relativePath) {
  const fullPath = path.resolve(srcDir, relativePath);
  const source = readFileSync(fullPath, 'utf8');
  const { transformSync } = await import('esbuild').catch(() => ({ transformSync: null }));

  if (transformSync) {
    const { code } = transformSync(source, {
      loader: 'ts',
      format: 'esm',
      target: 'node18',
      sourcemap: 'inline',
    });
    const dataUrl = `data:text/javascript;base64,${Buffer.from(code).toString('base64')}`;
    return import(dataUrl);
  }

  // Fallback: strip TypeScript-only syntax with a naive transform.
  const stripped = source
    .replace(/^\s*import\s+type\s+.*$/gm, '')
    .replace(/^\s*export\s+type\s+.*$/gm, '')
    .replace(/:\s*[A-Za-z_$][\w$<>\[\]{}|,.\s]*?(?=[=,;)\n])/g, '')
    .replace(/\binterface\s+\w+\s*\{[^}]*\}/g, '')
    .replace(/\bexport\s+/g, 'export ');
  const dataUrl = `data:text/javascript;base64,${Buffer.from(stripped).toString('base64')}`;
  return import(dataUrl);
}

const ENV_KEYS = [
  'DATABASE_URL',
  'STELLAR_RPC_URL',
  'STELLAR_NETWORK',
  'STELLAR_NETWORK_PASSPHRASE',
  'CRANK_POLL_INTERVAL_MS',
  'CRANK_BATCH_SIZE',
  'CRANK_MAX_RETRIES',
  'CRANK_RETRY_BACKOFF_MS',
  'CRANK_CIRCUIT_BREAKER_THRESHOLD',
  'CRANK_CIRCUIT_BREAKER_COOLDOWN_MS',
  'CRANK_CIRCUIT_BREAKER_WINDOW_MS',
  'CRANK_CONCURRENCY',
  'CRANK_LOG_LEVEL',
  'CRANK_METRICS_PORT',
  'CRANK_HEALTH_PORT',
  'NODE_ENV',
];

function snapshotEnv() {
  const snap = {};
  for (const key of ENV_KEYS) {
    snap[key] = process.env[key];
  }
  return snap;
}

function restoreEnv(snap) {
  for (const key of ENV_KEYS) {
    if (snap[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = snap[key];
    }
  }
}

function clearEnv() {
  for (const key of ENV_KEYS) {
    delete process.env[key];
  }
}

// ---------------------------------------------------------------------------
// config.ts
// ---------------------------------------------------------------------------
const configModule = await loadTsModule('config.ts');
const errorsModule = await loadTsModule('errors.ts');

const loadConfig =
  configModule.loadConfig ||
  configModule.getConfig ||
  configModule.default?.loadConfig ||
  configModule.default?.getConfig ||
  configModule.default;

const ConfigError =
  configModule.ConfigError ||
  configModule.default?.ConfigError ||
  errorsModule.ConfigError ||
  errorsModule.default?.ConfigError ||
  Error;

test.describe('config.ts', () => {
  test('exports a config loader function', () => {
    assert.equal(typeof loadConfig, 'function', 'config module must export loadConfig/getConfig');
  });

  test('applies documented defaults when env vars are absent', () => {
    const snap = snapshotEnv();
    try {
      clearEnv();
      process.env.DATABASE_URL = 'postgres://user:pass@localhost:5432/crank';
      process.env.STELLAR_RPC_URL = 'https://soroban-testnet.stellar.org';

      const config = loadConfig();

      assert.ok(config, 'config should be returned');
      assert.equal(typeof config, 'object');

      // Defaults should be sane, positive numbers where applicable.
      const interval =
        config.pollIntervalMs ??
        config.pollInterval ??
        config.crankPollIntervalMs ??
        config.scheduler?.pollIntervalMs;
      if (interval !== undefined) {
        assert.ok(Number.isFinite(interval) && interval > 0, 'poll interval default must be positive');
      }

      const batchSize = config.batchSize ?? config.crankBatchSize ?? config.scheduler?.batchSize;
      if (batchSize !== undefined) {
        assert.ok(Number.isInteger(batchSize) && batchSize > 0, 'batch size default must be a positive integer');
      }

      const maxRetries = config.maxRetries ?? config.crankMaxRetries ?? config.retry?.maxRetries;
      if (maxRetries !== undefined) {
        assert.ok(Number.isInteger(maxRetries) && maxRetries >= 0, 'max retries default must be non-negative');
      }
    } finally {
      restoreEnv(snap);
    }
  });

  test('parses numeric env vars into numbers', () => {
    const snap = snapshotEnv();
    try {
      clearEnv();
      process.env.DATABASE_URL = 'postgres://user:pass@localhost:5432/crank';
      process.env.STELLAR_RPC_URL = 'https://soroban-testnet.stellar.org';
      process.env.CRANK_POLL_INTERVAL_MS = '2500';
      process.env.CRANK_BATCH_SIZE = '42';
      process.env.CRANK_MAX_RETRIES = '7';

      const config = loadConfig();

      const interval =
        config.pollIntervalMs ??
        config.pollInterval ??
        config.crankPollIntervalMs ??
        config.scheduler?.pollIntervalMs;
      if (interval !== undefined) {
        assert.equal(interval, 2500);
      }

      const batchSize = config.batchSize ?? config.crankBatchSize ?? config.scheduler?.batchSize;
      if (batchSize !== undefined) {
        assert.equal(batchSize, 42);
      }

      const maxRetries = config.maxRetries ?? config.crankMaxRetries ?? config.retry?.maxRetries;
      if (maxRetries !== undefined) {
        assert.equal(maxRetries, 7);
      }
    } finally {
      restoreEnv(snap);
    }
  });

  test('rejects an invalid STELLAR_RPC_URL', () => {
    const snap = snapshotEnv();
    try {
      clearEnv();
      process.env.DATABASE_URL = 'postgres://user:pass@localhost:5432/crank';
      process.env.STELLAR_RPC_URL = 'not-a-valid-url';

      assert.throws(
        () => loadConfig(),
        (err) => {
          assert.ok(err instanceof Error);
          assert.match(String(err.message), /url|rpc|stellar/i);
          return true;
        },
        'invalid RPC URL must be rejected',
      );
    } finally {
      restoreEnv(snap);
    }
  });

  test('rejects an invalid DATABASE_URL', () => {
    const snap = snapshotEnv();
    try {
      clearEnv();
      process.env.DATABASE_URL = 'definitely-not-a-postgres-url';
      process.env.STELLAR_RPC_URL = 'https://soroban-testnet.stellar.org';

      assert.throws(
        () => loadConfig(),
        (err) => {
          assert.ok(err instanceof Error);
          assert.match(String(err.message), /database|postgres|url/i);
          return true;
        },
        'invalid DATABASE_URL must be rejected',
      );
    } finally {
      restoreEnv(snap);
    }
  });

  test('rejects non-numeric or non-positive interval values', () => {
    const snap = snapshotEnv();
    try {
      clearEnv();
      process.env.DATABASE_URL = 'postgres://user:pass@localhost:5432/crank';
      process.env.STELLAR_RPC_URL = 'https://soroban-testnet.stellar.org';
      process.env.CRANK_POLL_INTERVAL_MS = 'abc';

      assert.throws(
        () => loadConfig(),
        (err) => {
          assert.ok(err instanceof Error);
          assert.match(String(err.message), /interval|number|numeric|invalid/i);
          return true;
        },
        'non-numeric interval must be rejected',
      );
    } finally {
      restoreEnv(snap);
    }
  });

  test('rejects zero or negative interval values', () => {
    const snap = snapshotEnv();
    try {
      clearEnv();
      process.env.DATABASE_URL = 'postgres://user:pass@localhost:5432/crank';
      process.env.STELLAR_RPC_URL = 'https://soroban-testnet.stellar.org';
      process.env.CRANK_POLL_INTERVAL_MS = '0';

      assert.throws(
        () => loadConfig(),
        (err) => {
          assert.ok(err instanceof Error);
          assert.match(String(err.message), /interval|positive|greater|invalid/i);
          return true;
        },
        'zero interval must be rejected',
      );
    } finally {
      restoreEnv(snap);
    }
  });

  test('throws a descriptive error when required variables are missing', () => {
    const snap = snapshotEnv();
    try {
      clearEnv();

      assert.throws(
        () => loadConfig(),
        (err) => {
          assert.ok(err instanceof Error);
          assert.match(String(err.message), /DATABASE_URL|STELLAR_RPC_URL|required|missing/i);
          return true;
        },
        'missing required env vars must throw',
      );
    } finally {
      restoreEnv(snap);
    }
  });

  test('ConfigError is an Error subclass when exported', () => {
    if (ConfigError && ConfigError !== Error) {
      const err = new ConfigError('boom');
      assert.ok(err instanceof Error);
      assert.equal(err.message, 'boom');
    }
  });
});

// ---------------------------------------------------------------------------
// errors.ts
// ---------------------------------------------------------------------------
const classifyError =
  errorsModule.classifyError ||
  errorsModule.classifySorobanError ||
  errorsModule.classify ||
  errorsModule.default?.classifyError ||
  errorsModule.default?.classifySorobanError ||
  errorsModule.default?.classify;

const isRetryable =
  errorsModule.isRetryable ||
  errorsModule.isRetryableError ||
  errorsModule.default?.isRetryable ||
  errorsModule.default?.isRetryableError;

const isTerminal =
  errorsModule.isTerminal ||
  errorsModule.isTerminalError ||
  errorsModule.default?.isTerminal ||
  errorsModule.default?.isTerminalError;

const isAlreadyExecuted =
  errorsModule.isAlreadyExecuted ||
  errorsModule.isAlreadyExecutedError ||
  errorsModule.default?.isAlreadyExecuted ||
  errorsModule.default?.isAlreadyExecutedError;

const isNotDue =
  errorsModule.isNotDue ||
  errorsModule.isNotDueError ||
  errorsModule.default?.isNotDue ||
  errorsModule.default?.isNotDueError;

const isFootprintRestore =
  errorsModule.isFootprintRestoreError ||
  errorsModule.isFootprintError ||
  errorsModule.requiresFootprintRestore ||
  errorsModule.default?.isFootprintRestoreError ||
  errorsModule.default?.isFootprintError ||
  errorsModule.default?.requiresFootprintRestore;

function makeError(message, extra = {}) {
  const err = new Error(message);
  Object.assign(err, extra);
  return err;
}

function classify(err) {
  if (typeof classifyError === 'function') {
    return classifyError(err);
  }
  // Fall back to predicate-based classification when no classifier exists.
  if (typeof isRetryable === 'function' && isRetryable(err)) return 'retryable';
  if (typeof isTerminal === 'function' && isTerminal(err)) return 'terminal';
  if (typeof isAlreadyExecuted === 'function' && isAlreadyExecuted(err)) return 'already_executed';
  if (typeof isNotDue === 'function' && isNotDue(err)) return 'not_due';
  if (typeof isFootprintRestore === 'function' && isFootprintRestore(err)) return 'footprint_restore';
  return 'unknown';
}

function normalizeClassification(result) {
  if (typeof result === 'string') return result.toLowerCase();
  if (result && typeof result === 'object') {
    const value = result.category ?? result.kind ?? result.type ?? result.classification ?? result.reason;
    if (typeof value === 'string') return value.toLowerCase();
  }
  return String(result).toLowerCase();
}

test.describe('errors.ts', () => {
  test('exports at least one classification helper', () => {
    const hasAny =
      typeof classifyError === 'function' ||
      typeof isRetryable === 'function' ||
      typeof isTerminal === 'function' ||
      typeof isAlreadyExecuted === 'function' ||
      typeof isNotDue === 'function' ||
      typeof isFootprintRestore === 'function';
    assert.ok(hasAny, 'errors module must export classification helpers');
  });

  test('classifies transient network errors as retryable', () => {
    const cases = [
      makeError('ECONNRESET: connection reset by peer'),
      makeError('ETIMEDOUT: request timed out'),
      makeError('fetch failed: socket hang up'),
      makeError('503 Service Unavailable'),
      makeError('429 Too Many Requests'),
      makeError('rate limit exceeded'),
    ];

    for (const err of cases) {
      const result = normalizeClassification(classify(err));
      assert.ok(
        result.includes('retry') || result.includes('transient'),
        `expected retryable/transient for "${err.message}", got "${result}"`,
      );
      if (typeof isRetryable === 'function') {
        assert.equal(isRetryable(err), true, `isRetryable should be true for "${err.message}"`);
      }
    }
  });

  test('classifies deterministic contract errors as terminal', () => {
    const cases = [
      makeError('HostError: Error(Contract, #1)'),
      makeError('Error(Contract, #4): unauthorized'),
      makeError('invalid argument: amount must be positive'),
      makeError('insufficient balance'),
      makeError('Error(Auth, InvalidAction)'),
    ];

    for (const err of cases) {
      const result = normalizeClassification(classify(err));
      assert.ok(
        result.includes('terminal') || result.includes('deterministic') || result.includes('permanent'),
        `expected terminal/deterministic for "${err.message}", got "${result}"`,
      );
      if (typeof isTerminal === 'function') {
        assert.equal(isTerminal(err), true, `isTerminal should be true for "${err.message}"`);
      }
    }
  });

  test('classifies already-executed errors', () => {
    const cases = [
      makeError('Error(Contract, #3): already executed'),
      makeError('payment already executed'),
      makeError('duplicate execution detected'),
    ];

    for (const err of cases) {
      const result = normalizeClassification(classify(err));
      assert.ok(
        result.includes('already') || result.includes('duplicate') || result.includes('executed'),
        `expected already_executed for "${err.message}", got "${result}"`,
      );
      if (typeof isAlreadyExecuted === 'function') {
        assert.equal(isAlreadyExecuted(err), true, `isAlreadyExecuted should be true for "${err.message}"`);
      }
    }
  });

  test('classifies not-due errors', () => {
    const cases = [
      makeError('payment not due yet'),
      makeError('NotDue: next execution in the future'),
      makeError('scheduled time has not been reached'),
    ];

    for (const err of cases) {
      const result = normalizeClassification(classify(err));
      assert.ok(
        result.includes('not_due') || result.includes('not due') || result.includes('notdue'),
        `expected not_due for "${err.message}", got "${result}"`,
      );
      if (typeof isNotDue === 'function') {
        assert.equal(isNotDue(err), true, `isNotDue should be true for "${err.message}"`);
      }
    }
  });

  test('classifies footprint-restore errors', () => {
    const cases = [
      makeError('HostError: Error(Storage, MissingValue)'),
      makeError('footprint is missing archived ledger entry'),
      makeError('restore footprint required before simulation'),
      makeError('Error(Storage, MissingValue): archived entry'),
    ];

    for (const err of cases) {
      const result = normalizeClassification(classify(err));
      assert.ok(
        result.includes('footprint') || result.includes('restore') || result.includes('archived'),
        `expected footprint-restore for "${err.message}", got "${result}"`,
      );
      if (typeof isFootprintRestore === 'function') {
        assert.equal(isFootprintRestore(err), true, `isFootprintRestore should be true for "${err.message}"`);
      }
    }
  });

  test('classification is stable for plain Error instances', () => {
    const err = new Error('something unexpected happened');
    const result = normalizeClassification(classify(err));
    assert.equal(typeof result, 'string');
    assert.ok(result.length > 0, 'classification should always return a non-empty string');
  });

  test('predicates are mutually exclusive for representative errors', () => {
    if (
      typeof isRetryable !== 'function' ||
      typeof isTerminal !== 'function' ||
      typeof isAlreadyExecuted !== 'function' ||
      typeof isNotDue !== 'function'
    ) {
      return;
    }

    const retryableErr = makeError('ECONNRESET: connection reset by peer');
    assert.equal(isRetryable(retryableErr), true);
    assert.equal(isTerminal(retryableErr), false);

    const terminalErr = makeError('Error(Contract, #1): invalid argument');
    assert.equal(isTerminal(terminalErr), true);
    assert.equal(isRetryable(terminalErr), false);
  });
});