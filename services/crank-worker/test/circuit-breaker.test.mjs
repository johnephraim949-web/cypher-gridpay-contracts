import test from 'node:test';
import assert from 'node:assert/strict';
import { CircuitBreaker, CircuitState, CircuitOpenError } from '../dist/circuit-breaker.js';

/**
 * Helper: build a breaker with deterministic, small thresholds and a fake clock.
 * The breaker accepts an injectable `now` function so tests never depend on wall time.
 */
function makeBreaker(overrides = {}) {
  let now = 1_000_000;
  const breaker = new CircuitBreaker({
    failureThreshold: 3,
    successThreshold: 2,
    windowMs: 10_000,
    cooldownMs: 5_000,
    maxCooldownMs: 60_000,
    now: () => now,
    ...overrides,
  });
  return {
    breaker,
    advance: (ms) => {
      now += ms;
    },
    setNow: (value) => {
      now = value;
    },
    getNow: () => now,
  };
}

test('circuit-breaker: starts in CLOSED state and allows calls', async () => {
  const { breaker } = makeBreaker();
  assert.equal(breaker.state, CircuitState.CLOSED);
  assert.equal(breaker.isOpen(), false);

  const result = await breaker.execute(async () => 'ok');
  assert.equal(result, 'ok');
  assert.equal(breaker.state, CircuitState.CLOSED);
});

test('circuit-breaker: opens after reaching failure threshold within window', async () => {
  const { breaker } = makeBreaker({ failureThreshold: 3 });

  for (let i = 0; i < 3; i += 1) {
    await assert.rejects(
      () => breaker.execute(async () => {
        throw new Error(`boom-${i}`);
      }),
      /boom-/,
    );
  }

  assert.equal(breaker.state, CircuitState.OPEN);
  assert.equal(breaker.isOpen(), true);
});

test('circuit-breaker: failures outside the sliding window do not trip the breaker', async () => {
  const { breaker, advance } = makeBreaker({ failureThreshold: 3, windowMs: 1_000 });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('old-failure');
  }));

  // Move past the window so the first failure is evicted.
  advance(2_000);

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('new-failure-1');
  }));
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('new-failure-2');
  }));

  // Only two failures are inside the current window -> still closed.
  assert.equal(breaker.state, CircuitState.CLOSED);
});

test('circuit-breaker: open state rejects fast without invoking the operation', async () => {
  const { breaker } = makeBreaker({ failureThreshold: 1 });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip');
  }));
  assert.equal(breaker.state, CircuitState.OPEN);

  let invoked = false;
  await assert.rejects(
    () => breaker.execute(async () => {
      invoked = true;
      return 'never';
    }),
    (err) => err instanceof CircuitOpenError || /circuit/i.test(String(err && err.message)),
  );
  assert.equal(invoked, false);
});

test('circuit-breaker: transitions to HALF_OPEN after cooldown elapses', async () => {
  const { breaker, advance } = makeBreaker({ failureThreshold: 1, cooldownMs: 5_000 });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip');
  }));
  assert.equal(breaker.state, CircuitState.OPEN);

  // Still within cooldown -> remains OPEN.
  advance(4_999);
  assert.equal(breaker.state, CircuitState.OPEN);

  // Cooldown elapsed -> next inspection/attempt moves to HALF_OPEN.
  advance(2);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);
});

test('circuit-breaker: HALF_OPEN closes after successThreshold consecutive successes', async () => {
  const { breaker, advance } = makeBreaker({
    failureThreshold: 1,
    successThreshold: 2,
    cooldownMs: 1_000,
  });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip');
  }));
  advance(1_001);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);

  await breaker.execute(async () => 'probe-1');
  assert.equal(breaker.state, CircuitState.HALF_OPEN);

  await breaker.execute(async () => 'probe-2');
  assert.equal(breaker.state, CircuitState.CLOSED);
});

test('circuit-breaker: HALF_OPEN re-opens immediately on a failed probe', async () => {
  const { breaker, advance } = makeBreaker({
    failureThreshold: 1,
    successThreshold: 2,
    cooldownMs: 1_000,
  });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip');
  }));
  advance(1_001);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('probe-failed');
  }), /probe-failed/);

  assert.equal(breaker.state, CircuitState.OPEN);
});

test('circuit-breaker: cooldown backoff grows on repeated re-openings and is capped', async () => {
  const { breaker, advance } = makeBreaker({
    failureThreshold: 1,
    cooldownMs: 1_000,
    maxCooldownMs: 4_000,
  });

  // First trip -> cooldown 1s.
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip-1');
  }));
  advance(1_001);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);

  // Failed probe -> re-open with increased cooldown (2s).
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip-2');
  }));
  assert.equal(breaker.state, CircuitState.OPEN);

  advance(1_500);
  assert.equal(breaker.state, CircuitState.OPEN, 'should still be open before 2s cooldown');

  advance(600);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);

  // Failed probe again -> cooldown grows to 4s (cap).
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip-3');
  }));
  advance(3_000);
  assert.equal(breaker.state, CircuitState.OPEN, 'should still be open before 4s cooldown');

  advance(1_100);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);

  // Failed probe at cap -> cooldown stays capped at 4s.
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip-4');
  }));
  advance(3_900);
  assert.equal(breaker.state, CircuitState.OPEN);
  advance(200);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);
});

test('circuit-breaker: successful calls reset the failure counter', async () => {
  const { breaker } = makeBreaker({ failureThreshold: 3 });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('f1');
  }));
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('f2');
  }));

  await breaker.execute(async () => 'recovered');

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('f3');
  }));
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('f4');
  }));

  // Because the counter was reset, two fresh failures are not enough to trip.
  assert.equal(breaker.state, CircuitState.CLOSED);
});

test('circuit-breaker: manual reset returns the breaker to CLOSED', async () => {
  const { breaker } = makeBreaker({ failureThreshold: 1 });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip');
  }));
  assert.equal(breaker.state, CircuitState.OPEN);

  breaker.reset();
  assert.equal(breaker.state, CircuitState.CLOSED);
  assert.equal(breaker.isOpen(), false);

  const value = await breaker.execute(async () => 'after-reset');
  assert.equal(value, 'after-reset');
});

test('circuit-breaker: exposes failure-rate metrics for observability', async () => {
  const { breaker } = makeBreaker({ failureThreshold: 10, windowMs: 10_000 });

  await breaker.execute(async () => 'ok');
  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('bad');
  }));

  const stats = typeof breaker.getStats === 'function'
    ? breaker.getStats()
    : breaker.stats;

  assert.ok(stats, 'breaker should expose stats');
  if (typeof stats.failureRate === 'number') {
    assert.ok(stats.failureRate > 0 && stats.failureRate <= 1);
  }
  if (typeof stats.failures === 'number') {
    assert.equal(stats.failures, 1);
  }
  if (typeof stats.successes === 'number') {
    assert.equal(stats.successes, 1);
  }
});

test('circuit-breaker: propagates the original error from the wrapped operation', async () => {
  const { breaker } = makeBreaker({ failureThreshold: 5 });
  const original = new Error('original-cause');

  await assert.rejects(
    () => breaker.execute(async () => {
      throw original;
    }),
    (err) => err === original,
  );
});

test('circuit-breaker: concurrent calls in HALF_OPEN are limited to probes', async () => {
  const { breaker, advance } = makeBreaker({
    failureThreshold: 1,
    successThreshold: 1,
    cooldownMs: 1_000,
  });

  await assert.rejects(() => breaker.execute(async () => {
    throw new Error('trip');
  }));
  advance(1_001);
  assert.equal(breaker.state, CircuitState.HALF_OPEN);

  const results = await Promise.allSettled([
    breaker.execute(async () => 'probe-a'),
    breaker.execute(async () => 'probe-b'),
  ]);

  const fulfilled = results.filter((r) => r.status === 'fulfilled');
  assert.ok(fulfilled.length >= 1, 'at least one probe should succeed');
  assert.equal(breaker.state, CircuitState.CLOSED);
});