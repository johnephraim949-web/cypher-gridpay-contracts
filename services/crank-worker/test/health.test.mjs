import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import { createHealthServer, createHealthState } from '../dist/health.js';

function request(port, path) {
  return new Promise((resolve, reject) => {
    const req = http.get({ host: '127.0.0.1', port, path }, (res) => {
      let body = '';
      res.setEncoding('utf8');
      res.on('data', (chunk) => {
        body += chunk;
      });
      res.on('end', () => {
        let json = null;
        try {
          json = JSON.parse(body);
        } catch {
          json = null;
        }
        resolve({ status: res.statusCode, headers: res.headers, body, json });
      });
    });
    req.on('error', reject);
    req.setTimeout(5000, () => {
      req.destroy(new Error('request timeout'));
    });
  });
}

async function startServer(state) {
  const server = createHealthServer(state);
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  return {
    port,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

function makeState(overrides = {}) {
  const state = createHealthState({
    pollIntervalMs: 1000,
    checkDb: async () => true,
    checkRpc: async () => true,
    getCircuitBreakerState: () => 'closed',
    ...overrides,
  });
  return state;
}

test('GET /healthz returns 200 with structured JSON when healthy', async () => {
  const state = makeState();
  state.recordSchedulerTick();
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/healthz');
    assert.equal(res.status, 200);
    assert.match(res.headers['content-type'] ?? '', /application\/json/);
    assert.ok(res.json, 'response body should be valid JSON');
    assert.equal(res.json.status, 'ok');
    assert.equal(res.json.checks.eventLoop.responsive, true);
    assert.equal(res.json.checks.scheduler.healthy, true);
    assert.equal(typeof res.json.checks.scheduler.heartbeatAgeMs, 'number');
    assert.ok(res.json.checks.scheduler.heartbeatAgeMs < 3000);
  } finally {
    await close();
  }
});

test('GET /healthz returns 503 when scheduler heartbeat is stale', async () => {
  const state = makeState({ pollIntervalMs: 1000 });
  // Simulate a heartbeat older than 3 * pollIntervalMs.
  state.recordSchedulerTick(Date.now() - 5000);
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/healthz');
    assert.equal(res.status, 503);
    assert.ok(res.json, 'response body should be valid JSON');
    assert.equal(res.json.status, 'degraded');
    assert.equal(res.json.checks.scheduler.healthy, false);
    assert.ok(res.json.checks.scheduler.heartbeatAgeMs >= 3000);
  } finally {
    await close();
  }
});

test('GET /healthz returns 503 when no scheduler heartbeat has been recorded', async () => {
  const state = makeState();
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/healthz');
    assert.equal(res.status, 503);
    assert.equal(res.json.status, 'degraded');
    assert.equal(res.json.checks.scheduler.healthy, false);
  } finally {
    await close();
  }
});

test('GET /readyz returns 200 with structured JSON when all dependencies are healthy', async () => {
  const state = makeState();
  state.recordSchedulerTick();
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/readyz');
    assert.equal(res.status, 200);
    assert.match(res.headers['content-type'] ?? '', /application\/json/);
    assert.ok(res.json, 'response body should be valid JSON');
    assert.equal(res.json.status, 'ok');
    assert.equal(res.json.checks.database.healthy, true);
    assert.equal(res.json.checks.rpc.healthy, true);
    assert.equal(res.json.checks.circuitBreaker.state, 'closed');
    assert.equal(res.json.checks.circuitBreaker.healthy, true);
  } finally {
    await close();
  }
});

test('GET /readyz returns 503 when PostgreSQL check fails', async () => {
  const state = makeState({
    checkDb: async () => {
      throw new Error('connection refused');
    },
  });
  state.recordSchedulerTick();
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/readyz');
    assert.equal(res.status, 503);
    assert.ok(res.json, 'response body should be valid JSON');
    assert.equal(res.json.status, 'degraded');
    assert.equal(res.json.checks.database.healthy, false);
    assert.equal(res.json.checks.rpc.healthy, true);
  } finally {
    await close();
  }
});

test('GET /readyz returns 503 when Soroban RPC getHealth fails', async () => {
  const state = makeState({
    checkRpc: async () => {
      throw new Error('rpc unreachable');
    },
  });
  state.recordSchedulerTick();
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/readyz');
    assert.equal(res.status, 503);
    assert.ok(res.json, 'response body should be valid JSON');
    assert.equal(res.json.status, 'degraded');
    assert.equal(res.json.checks.database.healthy, true);
    assert.equal(res.json.checks.rpc.healthy, false);
  } finally {
    await close();
  }
});

test('GET /readyz returns 503 when circuit breaker is open', async () => {
  const state = makeState({
    getCircuitBreakerState: () => 'open',
  });
  state.recordSchedulerTick();
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/readyz');
    assert.equal(res.status, 503);
    assert.ok(res.json, 'response body should be valid JSON');
    assert.equal(res.json.status, 'degraded');
    assert.equal(res.json.checks.circuitBreaker.state, 'open');
    assert.equal(res.json.checks.circuitBreaker.healthy, false);
  } finally {
    await close();
  }
});

test('GET /readyz bounds dependency checks to 2 seconds', async () => {
  const state = makeState({
    checkDb: () => new Promise(() => {}), // never resolves
    checkRpc: () => new Promise(() => {}), // never resolves
  });
  state.recordSchedulerTick();
  const { port, close } = await startServer(state);
  try {
    const startedAt = Date.now();
    const res = await request(port, '/readyz');
    const elapsed = Date.now() - startedAt;
    assert.equal(res.status, 503);
    assert.ok(res.json, 'response body should be valid JSON');
    assert.equal(res.json.status, 'degraded');
    assert.equal(res.json.checks.database.healthy, false);
    assert.equal(res.json.checks.rpc.healthy, false);
    assert.ok(elapsed < 4000, `readiness check took too long: ${elapsed}ms`);
  } finally {
    await close();
  }
});

test('unknown routes return 404', async () => {
  const state = makeState();
  state.recordSchedulerTick();
  const { port, close } = await startServer(state);
  try {
    const res = await request(port, '/does-not-exist');
    assert.equal(res.status, 404);
  } finally {
    await close();
  }
});