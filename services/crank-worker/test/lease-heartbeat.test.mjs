import test from 'node:test';
import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';

import { MemoryCrankStore } from '../dist/store/memory.js';
import { Scheduler } from '../dist/scheduler.js';

/**
 * Helper: build a minimal task payload accepted by the scheduler.
 */
function makeTask(id, overrides = {}) {
  return {
    id,
    type: 'soroban_restore',
    payload: { contractId: 'CABC', footprint: [] },
    status: 'pending',
    attempts: 0,
    lockedBy: null,
    lockedUntil: null,
    runAt: new Date(Date.now() - 1000).toISOString(),
    createdAt: new Date().toISOString(),
    ...overrides,
  };
}

/**
 * Helper: wait until a predicate is truthy or timeout elapses.
 */
async function waitFor(predicate, { timeoutMs = 5000, intervalMs = 10 } = {}) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await predicate()) return true;
    await delay(intervalMs);
  }
  return false;
}

test('lease heartbeat keeps lease held past initial lockTtlMs so a second worker cannot steal the task', async () => {
  const store = new MemoryCrankStore();
  const taskId = 'task-slow-executor';
  await store.enqueue(makeTask(taskId));

  const lockTtlMs = 90;
  const heartbeatIntervalMs = Math.floor(lockTtlMs / 3);

  let executionStarted = false;
  let executionFinished = false;
  let secondWorkerClaimed = false;

  const slowExecutor = async (task, ctx) => {
    executionStarted = true;
    // Simulate a slow Soroban restore + submit pipeline that far exceeds lockTtlMs.
    await delay(lockTtlMs * 4);
    assert.equal(ctx.signal?.aborted ?? false, false, 'executor should not be aborted while lease is healthy');
    executionFinished = true;
  };

  const scheduler = new Scheduler({
    store,
    workerId: 'worker-a',
    lockTtlMs,
    heartbeatIntervalMs,
    pollIntervalMs: 10,
    executor: slowExecutor,
  });

  const runPromise = scheduler.start();

  // Wait for the first worker to claim and begin executing.
  const started = await waitFor(() => executionStarted, { timeoutMs: 2000 });
  assert.equal(started, true, 'slow executor should have started');

  // While the first worker is still executing (well past lockTtlMs), a second
  // worker must not be able to claim the same task.
  await delay(lockTtlMs * 2);

  const claimedBySecond = await store.claimNext('worker-b', lockTtlMs);
  if (claimedBySecond && claimedBySecond.id === taskId) {
    secondWorkerClaimed = true;
  }
  assert.equal(secondWorkerClaimed, false, 'second worker must not steal a task whose lease is being renewed');

  // Let the slow executor finish.
  const finished = await waitFor(() => executionFinished, { timeoutMs: 3000 });
  assert.equal(finished, true, 'slow executor should have completed');

  await scheduler.stop();
  await runPromise;

  // Task should be marked completed and no longer locked.
  const finalTask = await store.get(taskId);
  assert.equal(finalTask.status, 'completed');
  assert.equal(finalTask.lockedBy, null);
});

test('split-brain: submission aborts cleanly when lease ownership is lost and lease-lost metric increments', async () => {
  const store = new MemoryCrankStore();
  const taskId = 'task-split-brain';
  await store.enqueue(makeTask(taskId));

  const lockTtlMs = 90;
  const heartbeatIntervalMs = Math.floor(lockTtlMs / 3);

  let executionStarted = false;
  let aborted = false;
  let submittedAfterAbort = false;

  const executor = async (task, ctx) => {
    executionStarted = true;

    // Simulate lease ownership being stolen/lost mid-execution (e.g. GC pause
    // or network partition). Force the store to report the lease as lost.
    await delay(heartbeatIntervalMs + 10);
    await store.forceReleaseLease(taskId, 'worker-a');

    // Wait for the heartbeat to detect the lost lease and abort the signal.
    const abortedDetected = await waitFor(() => ctx.signal?.aborted === true, { timeoutMs: 2000 });
    aborted = abortedDetected;

    if (!ctx.signal?.aborted) {
      // If not aborted, the executor would proceed to submit — which is the
      // split-brain bug we are guarding against.
      submittedAfterAbort = true;
    }

    // Simulate the executor respecting the abort signal and bailing out.
    if (ctx.signal?.aborted) {
      throw new Error('aborted: lease lost');
    }
  };

  const scheduler = new Scheduler({
    store,
    workerId: 'worker-a',
    lockTtlMs,
    heartbeatIntervalMs,
    pollIntervalMs: 10,
    executor,
  });

  const runPromise = scheduler.start();

  const started = await waitFor(() => executionStarted, { timeoutMs: 2000 });
  assert.equal(started, true, 'executor should have started');

  // Wait for the executor to observe the abort.
  const sawAbort = await waitFor(() => aborted, { timeoutMs: 3000 });
  assert.equal(sawAbort, true, 'executor should be aborted when lease ownership is lost');
  assert.equal(submittedAfterAbort, false, 'executor must not submit after lease loss');

  await scheduler.stop();
  await runPromise;

  // The lease-lost metric must have been incremented.
  const metrics = scheduler.getMetrics ? scheduler.getMetrics() : store.getMetrics?.() ?? {};
  const leaseLost =
    metrics.gridpay_crank_lease_lost_total ??
    metrics.leaseLostTotal ??
    metrics.lease_lost_total ??
    0;
  assert.ok(leaseLost >= 1, `expected gridpay_crank_lease_lost_total >= 1, got ${leaseLost}`);
});

test('heartbeat timers are unref-safe and cleared on stop so shutdown never hangs', async () => {
  const store = new MemoryCrankStore();
  const taskId = 'task-shutdown';
  await store.enqueue(makeTask(taskId));

  const lockTtlMs = 60;
  const heartbeatIntervalMs = Math.floor(lockTtlMs / 3);

  let executionStarted = false;

  const executor = async (task, ctx) => {
    executionStarted = true;
    // Long-running executor that would keep the heartbeat alive indefinitely.
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, 10_000);
      if (typeof timer.unref === 'function') timer.unref();
      ctx.signal?.addEventListener('abort', () => {
        clearTimeout(timer);
        resolve();
      });
    });
  };

  const scheduler = new Scheduler({
    store,
    workerId: 'worker-a',
    lockTtlMs,
    heartbeatIntervalMs,
    pollIntervalMs: 10,
    executor,
  });

  const runPromise = scheduler.start();

  const started = await waitFor(() => executionStarted, { timeoutMs: 2000 });
  assert.equal(started, true, 'executor should have started');

  // Stopping the scheduler must abort the executor and clear heartbeat timers
  // promptly rather than waiting for the long-running executor to finish.
  const stopStart = Date.now();
  await scheduler.stop();
  await runPromise;
  const stopElapsed = Date.now() - stopStart;

  assert.ok(stopElapsed < 2000, `scheduler.stop() should not hang; took ${stopElapsed}ms`);
});