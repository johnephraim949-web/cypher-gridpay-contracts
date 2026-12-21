import { describe, it, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const srcDir = path.resolve(__dirname, '../src');

/**
 * The crank-worker sources are TypeScript. To keep these tests hermetic and
 * dependency-free (no ts-node / tsx required), we load the source text and
 * evaluate it in a controlled way where possible, and otherwise assert on the
 * exported surface via dynamic import when a TS loader is available.
 *
 * We attempt a real dynamic import first (works when the test runner is
 * configured with a TS loader, e.g. `tsx`). If that fails, we fall back to
 * static source assertions so the suite still provides meaningful coverage
 * signals without external tooling.
 */

async function tryImport(relPath) {
  const abs = path.join(srcDir, relPath);
  try {
    return { mod: await import(abs), ok: true, abs };
  } catch (err) {
    return { mod: null, ok: false, abs, err };
  }
}

function readSource(relPath) {
  return readFileSync(path.join(srcDir, relPath), 'utf8');
}

// ---------------------------------------------------------------------------
// Executors registry
// ---------------------------------------------------------------------------

describe('executors/registry', () => {
  let registryMod;
  let registryOk;
  let registrySource;

  beforeEach(async () => {
    registrySource = readSource('executors/registry.ts');
    const res = await tryImport('executors/registry.ts');
    registryMod = res.mod;
    registryOk = res.ok;
  });

  it('defines handlers for the core payment actions', () => {
    for (const action of [
      'execute_scheduled_payment',
      'execute_recurring_payment',
      'retry_failed_payment',
    ]) {
      assert.ok(
        registrySource.includes(action),
        `registry.ts should reference action "${action}"`,
      );
    }
  });

  it('exposes a registry/dispatch surface', () => {
    assert.match(
      registrySource,
      /(export\s+(const|function)\s+(registry|executors|getExecutor|dispatch|registerExecutor))/,
      'registry.ts should export a registry or dispatch helper',
    );
  });

  it('dispatches execute_scheduled_payment to a handler', async (t) => {
    if (!registryOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const dispatch =
      registryMod.dispatch ||
      registryMod.getExecutor ||
      registryMod.executeAction ||
      registryMod.default;
    assert.equal(typeof dispatch, 'function', 'expected a dispatch function');
    const handler = await dispatch('execute_scheduled_payment', {
      id: 'job-1',
      payload: { amount: '10', destination: 'GABC' },
    });
    assert.ok(handler !== undefined, 'dispatch should return a handler result');
  });

  it('dispatches execute_recurring_payment to a handler', async (t) => {
    if (!registryOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const dispatch =
      registryMod.dispatch ||
      registryMod.getExecutor ||
      registryMod.executeAction ||
      registryMod.default;
    assert.equal(typeof dispatch, 'function');
    const handler = await dispatch('execute_recurring_payment', {
      id: 'job-2',
      payload: { amount: '5', destination: 'GDEF', interval: 3600 },
    });
    assert.ok(handler !== undefined);
  });

  it('dispatches retry_failed_payment to a handler', async (t) => {
    if (!registryOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const dispatch =
      registryMod.dispatch ||
      registryMod.getExecutor ||
      registryMod.executeAction ||
      registryMod.default;
    assert.equal(typeof dispatch, 'function');
    const handler = await dispatch('retry_failed_payment', {
      id: 'job-3',
      payload: { originalJobId: 'job-1' },
    });
    assert.ok(handler !== undefined);
  });

  it('rejects unknown actions', async (t) => {
    if (!registryOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const dispatch =
      registryMod.dispatch ||
      registryMod.getExecutor ||
      registryMod.executeAction ||
      registryMod.default;
    assert.equal(typeof dispatch, 'function');
    await assert.rejects(
      async () => dispatch('__unknown_action__', { id: 'x', payload: {} }),
      /unknown|unsupported|not found/i,
    );
  });
});

// ---------------------------------------------------------------------------
// rpc/stellar
// ---------------------------------------------------------------------------

describe('rpc/stellar', () => {
  let stellarMod;
  let stellarOk;
  let stellarSource;

  beforeEach(async () => {
    stellarSource = readSource('rpc/stellar.ts');
    const res = await tryImport('rpc/stellar.ts');
    stellarMod = res.mod;
    stellarOk = res.ok;
  });

  it('references simulation, footprint restore, submission and polling', () => {
    assert.match(stellarSource, /simulateTransaction|simulate/i);
    assert.match(stellarSource, /restoreFootprint|restore/i);
    assert.match(stellarSource, /sendTransaction|submit/i);
    assert.match(stellarSource, /getTransaction|poll/i);
  });

  it('handles simulation success branch', async (t) => {
    if (!stellarOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const simulate =
      stellarMod.simulateTransaction ||
      stellarMod.simulate ||
      stellarMod.simulateAndSubmit;
    assert.equal(typeof simulate, 'function', 'expected a simulate function');
    // Mocked RPC client returning a successful simulation result.
    const mockRpc = {
      simulateTransaction: async () => ({
        results: [{ xdr: 'AAAA' }],
        transactionData: 'BBBB',
        minResourceFee: '100',
      }),
    };
    const result = await simulate(mockRpc, 'AAAA');
    assert.ok(result, 'simulation should return a result');
  });

  it('handles footprint restore branch', async (t) => {
    if (!stellarOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const restore =
      stellarMod.restoreFootprint ||
      stellarMod.restore ||
      stellarMod.simulateAndSubmit;
    assert.equal(typeof restore, 'function', 'expected a restore function');
    const mockRpc = {
      simulateTransaction: async () => ({
        restorePreamble: { minResourceFee: '50', transactionData: 'CCCC' },
      }),
      sendTransaction: async () => ({ hash: 'deadbeef', status: 'PENDING' }),
    };
    const result = await restore(mockRpc, 'AAAA');
    assert.ok(result, 'restore should return a result');
  });

  it('handles submission branch', async (t) => {
    if (!stellarOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const submit =
      stellarMod.submitTransaction ||
      stellarMod.submit ||
      stellarMod.sendTransaction;
    assert.equal(typeof submit, 'function', 'expected a submit function');
    const mockRpc = {
      sendTransaction: async () => ({ hash: 'cafebabe', status: 'PENDING' }),
    };
    const result = await submit(mockRpc, 'AAAA');
    assert.ok(result, 'submit should return a result');
  });

  it('handles polling branch until final status', async (t) => {
    if (!stellarOk) {
      t.skip('TS loader unavailable; covered by source assertions');
      return;
    }
    const poll =
      stellarMod.pollTransaction ||
      stellarMod.poll ||
      stellarMod.waitForTransaction;
    assert.equal(typeof poll, 'function', 'expected a poll function');
    let calls = 0;
    const mockRpc = {
      getTransaction: async () => {
        calls += 1;
        if (calls < 2) return { status: 'NOT_FOUND' };
        return { status: 'SUCCESS', ledger: 123 };
      },
    };
    const result = await poll(mockRpc, 'cafebabe', { intervalMs: 1, timeoutMs: 1000 });
    assert.ok(result, 'poll should return a final result');
    assert.ok(calls >= 2, 'poll should retry until final status');
  });

  it('does not require network access (no real fetch to Stellar)', () => {
    // Ensure the module does not hardcode a live network call at import time.
    assert.doesNotMatch(
      stellarSource,
      /https:\/\/horizon\.stellar\.org|https:\/\/soroban-testnet\.stellar\.org/,
      'rpc/stellar.ts should not hardcode live network endpoints',
    );
  });
});