import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const sqlDir = path.resolve(__dirname, '..', 'sql');

const migration001 = readFileSync(path.join(sqlDir, '001_crank_schedule.sql'), 'utf8');
const migration002 = readFileSync(path.join(sqlDir, '002_migrations_and_dlq.sql'), 'utf8');

/**
 * Minimal in-memory fake of the subset of the pg Pool/Client API used by
 * migrate.ts and dlq-cli.ts. It understands only the handful of statements
 * those modules issue, which keeps these tests hermetic (no live Postgres).
 */
class FakePg {
  constructor() {
    this.tables = {
      schema_migrations: [],
      crank_schedule: [],
      crank_execution_log: [],
    };
    this.queries = [];
    this.inTransaction = false;
    this.rollbackOnError = true;
  }

  async query(sql, params = []) {
    const text = String(sql).replace(/\s+/g, ' ').trim();
    this.queries.push({ text, params });

    if (/^BEGIN/i.test(text)) {
      this.inTransaction = true;
      this._snapshot = structuredClone(this.tables);
      return { rows: [], rowCount: 0 };
    }
    if (/^COMMIT/i.test(text)) {
      this.inTransaction = false;
      this._snapshot = null;
      return { rows: [], rowCount: 0 };
    }
    if (/^ROLLBACK/i.test(text)) {
      if (this._snapshot) this.tables = this._snapshot;
      this.inTransaction = false;
      this._snapshot = null;
      return { rows: [], rowCount: 0 };
    }

    // schema_migrations lookups
    if (/SELECT .* FROM schema_migrations/i.test(text)) {
      const version = params[0];
      const rows = this.tables.schema_migrations.filter(
        (r) => version === undefined || r.version === version,
      );
      return { rows, rowCount: rows.length };
    }
    if (/INSERT INTO schema_migrations/i.test(text)) {
      const [version, checksum] = params;
      const existing = this.tables.schema_migrations.find((r) => r.version === version);
      if (existing) {
        const err = new Error(`duplicate key value violates unique constraint "schema_migrations_pkey"`);
        err.code = '23505';
        throw err;
      }
      this.tables.schema_migrations.push({ version, checksum, applied_at: new Date() });
      return { rows: [], rowCount: 1 };
    }

    // DLQ view listing
    if (/FROM crank_dead_letter_tasks/i.test(text)) {
      const rows = this._deadLetterRows(params);
      return { rows, rowCount: rows.length };
    }

    // DLQ requeue
    if (/UPDATE crank_schedule/i.test(text)) {
      const id = params[0];
      const row = this.tables.crank_schedule.find((r) => r.id === id);
      if (!row) return { rows: [], rowCount: 0 };
      row.status = 'pending';
      row.attempts = 0;
      row.locked_until = null;
      return { rows: [row], rowCount: 1 };
    }

    // Execution log insert (audit trail)
    if (/INSERT INTO crank_execution_log/i.test(text)) {
      const [task_id, status, error_code] = params;
      this.tables.crank_execution_log.push({
        id: this.tables.crank_execution_log.length + 1,
        task_id,
        status,
        error_code: error_code ?? null,
        executed_at: new Date(),
      });
      return { rows: [], rowCount: 1 };
    }

    // Execution log select (inspection)
    if (/FROM crank_execution_log/i.test(text)) {
      const taskId = params[0];
      const rows = this.tables.crank_execution_log.filter(
        (r) => taskId === undefined || r.task_id === taskId,
      );
      return { rows, rowCount: rows.length };
    }

    // Pruning
    if (/DELETE FROM crank_execution_log/i.test(text)) {
      const cutoff = params[0];
      const limit = params[1] ?? 5000;
      const cutoffDate = cutoff instanceof Date ? cutoff : new Date(cutoff);
      const stale = this.tables.crank_execution_log.filter(
        (r) => new Date(r.executed_at) < cutoffDate,
      );
      const batch = stale.slice(0, limit);
      const ids = new Set(batch.map((r) => r.id));
      this.tables.crank_execution_log = this.tables.crank_execution_log.filter(
        (r) => !ids.has(r.id),
      );
      return { rows: [], rowCount: batch.length };
    }

    return { rows: [], rowCount: 0 };
  }

  _deadLetterRows(params) {
    const [id, taskType] = params;
    return this.tables.crank_schedule
      .filter((r) => r.status === 'failed' && r.attempts >= r.max_attempts)
      .filter((r) => id === undefined || r.id === id)
      .filter((r) => taskType === undefined || r.task_type === taskType)
      .map((r) => ({
        ...r,
        last_error_code:
          [...this.tables.crank_execution_log]
            .filter((l) => l.task_id === r.id)
            .sort((a, b) => new Date(b.executed_at) - new Date(a.executed_at))[0]?.error_code ??
          null,
      }));
  }

  async connect() {
    return {
      query: (sql, params) => this.query(sql, params),
      release: () => {},
    };
  }

  async end() {}
}

function seedTask(pg, overrides = {}) {
  const task = {
    id: overrides.id ?? 'task-1',
    task_type: overrides.task_type ?? 'crank:rebalance',
    status: overrides.status ?? 'failed',
    attempts: overrides.attempts ?? 5,
    max_attempts: overrides.max_attempts ?? 5,
    locked_until: overrides.locked_until ?? new Date(Date.now() + 60_000),
    payload: overrides.payload ?? { vault: 'v1' },
  };
  pg.tables.crank_schedule.push(task);
  return task;
}

function seedExecutionLog(pg, taskId, entries) {
  for (const entry of entries) {
    pg.tables.crank_execution_log.push({
      id: pg.tables.crank_execution_log.length + 1,
      task_id: taskId,
      status: entry.status ?? 'failed',
      error_code: entry.error_code ?? null,
      executed_at: entry.executed_at ?? new Date(),
    });
  }
}

// ---------------------------------------------------------------------------
// Migration runner behaviour
// ---------------------------------------------------------------------------

test('migration files 001 and 002 exist and 002 defines required objects', () => {
  assert.match(migration001, /CREATE TABLE IF NOT EXISTS crank_schedule/i);
  assert.match(migration002, /CREATE TABLE IF NOT EXISTS schema_migrations/i);
  assert.match(migration002, /CREATE INDEX IF NOT EXISTS/i);
  assert.match(migration002, /crank_execution_log\s*\(\s*executed_at/i);
  assert.match(migration002, /CREATE OR REPLACE VIEW crank_dead_letter_tasks/i);
  assert.match(migration002, /status\s*=\s*'failed'/i);
  assert.match(migration002, /attempts\s*>=\s*max_attempts/i);
});

test('migration runner applies 001 and 002 on an empty database', async () => {
  const pg = new FakePg();
  const { runMigrations } = await import('../src/migrate.ts');

  const result = await runMigrations(pg, { sqlDir });

  assert.deepEqual(
    result.applied.map((m) => m.version),
    ['001', '002'],
  );
  assert.equal(pg.tables.schema_migrations.length, 2);
  assert.equal(result.skipped.length, 0);
});

test('migration runner is idempotent and skips already-applied versions', async () => {
  const pg = new FakePg();
  const { runMigrations } = await import('../src/migrate.ts');

  const first = await runMigrations(pg, { sqlDir });
  assert.equal(first.applied.length, 2);

  const second = await runMigrations(pg, { sqlDir });
  assert.equal(second.applied.length, 0);
  assert.deepEqual(
    second.skipped.map((m) => m.version),
    ['001', '002'],
  );
  assert.equal(pg.tables.schema_migrations.length, 2);
});

test('migration runner detects checksum drift for an applied migration', async () => {
  const pg = new FakePg();
  const { runMigrations } = await import('../src/migrate.ts');

  await runMigrations(pg, { sqlDir });
  pg.tables.schema_migrations[0].checksum = 'deadbeef';

  await assert.rejects(
    () => runMigrations(pg, { sqlDir }),
    /checksum/i,
  );
});

// ---------------------------------------------------------------------------
// DLQ listing & inspection
// ---------------------------------------------------------------------------

test('DLQ listing returns only failed tasks at or above max_attempts', async () => {
  const pg = new FakePg();
  seedTask(pg, { id: 'dlq-1', attempts: 5, max_attempts: 5 });
  seedTask(pg, { id: 'dlq-2', attempts: 7, max_attempts: 5 });
  seedTask(pg, { id: 'retry-1', attempts: 2, max_attempts: 5 });
  seedTask(pg, { id: 'ok-1', status: 'completed', attempts: 1, max_attempts: 5 });

  const { listDeadLetters } = await import('../src/dlq-cli.ts');
  const rows = await listDeadLetters(pg);

  assert.deepEqual(
    rows.map((r) => r.id).sort(),
    ['dlq-1', 'dlq-2'],
  );
});

test('DLQ listing can filter by task type', async () => {
  const pg = new FakePg();
  seedTask(pg, { id: 'a', task_type: 'crank:rebalance' });
  seedTask(pg, { id: 'b', task_type: 'crank:harvest' });

  const { listDeadLetters } = await import('../src/dlq-cli.ts');
  const rows = await listDeadLetters(pg, { taskType: 'crank:harvest' });

  assert.deepEqual(rows.map((r) => r.id), ['b']);
});

test('DLQ inspection surfaces the latest error code from crank_execution_log', async () => {
  const pg = new FakePg();
  seedTask(pg, { id: 'dlq-1' });
  seedExecutionLog(pg, 'dlq-1', [
    { error_code: 'RPC_TIMEOUT', executed_at: new Date(Date.now() - 10_000) },
    { error_code: 'INSUFFICIENT_FUNDS', executed_at: new Date() },
  ]);

  const { inspectDeadLetter } = await import('../src/dlq-cli.ts');
  const detail = await inspectDeadLetter(pg, 'dlq-1');

  assert.equal(detail.id, 'dlq-1');
  assert.equal(detail.last_error_code, 'INSUFFICIENT_FUNDS');
  assert.equal(detail.history.length, 2);
});

test('DLQ inspection throws for unknown task id', async () => {
  const pg = new FakePg();
  const { inspectDeadLetter } = await import('../src/dlq-cli.ts');

  await assert.rejects(() => inspectDeadLetter(pg, 'missing'), /not found/i);
});

// ---------------------------------------------------------------------------
// Transactional requeue
// ---------------------------------------------------------------------------

test('requeue resets attempts and locked_until inside a transaction', async () => {
  const pg = new FakePg();
  seedTask(pg, {
    id: 'dlq-1',
    attempts: 5,
    max_attempts: 5,
    locked_until: new Date(Date.now() + 60_000),
  });

  const { requeueDeadLetter } = await import('../src/dlq-cli.ts');
  const result = await requeueDeadLetter(pg, 'dlq-1');

  const task = pg.tables.crank_schedule.find((r) => r.id === 'dlq-1');
  assert.equal(task.status, 'pending');
  assert.equal(task.attempts, 0);
  assert.equal(task.locked_until, null);
  assert.equal(result.requeued, 1);

  const txStatements = pg.queries.map((q) => q.text);
  assert.ok(txStatements.some((t) => /^BEGIN/i.test(t)), 'expected BEGIN');
  assert.ok(txStatements.some((t) => /^COMMIT/i.test(t)), 'expected COMMIT');
});

test('requeue preserves historical crank_execution_log entries', async () => {
  const pg = new FakePg();
  seedTask(pg, { id: 'dlq-1', attempts: 5, max_attempts: 5 });
  seedExecutionLog(pg, 'dlq-1', [
    { error_code: 'RPC_TIMEOUT' },
    { error_code: 'RPC_TIMEOUT' },
    { error_code: 'INSUFFICIENT_FUNDS' },
  ]);

  const { requeueDeadLetter } = await import('../src/dlq-cli.ts');
  await requeueDeadLetter(pg, 'dlq-1');

  const history = pg.tables.crank_execution_log.filter((r) => r.task_id === 'dlq-1');
  assert.equal(history.length, 3);
  assert.deepEqual(
    history.map((h) => h.error_code),
    ['RPC_TIMEOUT', 'RPC_TIMEOUT', 'INSUFFICIENT_FUNDS'],
  );
});

test('requeue rolls back when the update fails mid-transaction', async () => {
  const pg = new FakePg();
  seedTask(pg, { id: 'dlq-1', attempts: 5, max_attempts: 5 });

  const originalQuery = pg.query.bind(pg);
  pg.query = async (sql, params) => {
    if (/UPDATE crank_schedule/i.test(String(sql))) {
      throw new Error('simulated failure');
    }
    return originalQuery(sql, params);
  };

  const { requeueDeadLetter } = await import('../src/dlq-cli.ts');
  await assert.rejects(() => requeueDeadLetter(pg, 'dlq-1'), /simulated failure/);

  const task = pg.tables.crank_schedule.find((r) => r.id === 'dlq-1');
  assert.equal(task.status, 'failed');
  assert.equal(task.attempts, 5);
  assert.ok(task.locked_until instanceof Date);
});

test('requeue by task type requeues all matching DLQ tasks', async () => {
  const pg = new FakePg();
  seedTask(pg, { id: 'a', task_type: 'crank:rebalance' });
  seedTask(pg, { id: 'b', task_type: 'crank:rebalance' });
  seedTask(pg, { id: 'c', task_type: 'crank:harvest' });

  const { requeueDeadLetter } = await import('../src/dlq-cli.ts');
  const result = await requeueDeadLetter(pg, { taskType: 'crank:rebalance' });

  assert.equal(result.requeued, 2);
  const byId = Object.fromEntries(pg.tables.crank_schedule.map((r) => [r.id, r]));
  assert.equal(byId.a.status, 'pending');
  assert.equal(byId.b.status, 'pending');
  assert.equal(byId.c.status, 'failed');
});

// ---------------------------------------------------------------------------
// Retention pruning
// ---------------------------------------------------------------------------

test('pruning deletes stale execution log rows in bounded batches', async () => {
  const pg = new FakePg();
  const old = new Date(Date.now() - 40 * 24 * 60 * 60 * 1000);
  for (let i = 0; i < 12; i += 1) {
    pg.tables.crank_execution_log.push({
      id: i + 1,
      task_id: 't',
      status: 'failed',
      error_code: 'X',
      executed_at: old,
    });
  }
  pg.tables.crank_execution_log.push({
    id: 99,
    task_id: 't',
    status: 'failed',
    error_code: 'X',
    executed_at: new Date(),
  });

  const { pruneExecutionLog } = await import('../src/migrate.ts');
  const result = await pruneExecutionLog(pg, { retentionDays: 30, batchSize: 5 });

  assert.equal(result.deleted, 12);
  assert.equal(pg.tables.crank_execution_log.length, 1);
  const deleteQueries = pg.queries.filter((q) => /DELETE FROM crank_execution_log/i.test(q.text));
  assert.ok(deleteQueries.length >= 3, 'expected multiple bounded batches');
  for (const q of deleteQueries) {
    assert.ok(q.params[1] <= 5, 'batch size must be bounded');
  }
});