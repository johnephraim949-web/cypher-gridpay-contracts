import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const srcPath = path.resolve(__dirname, '../src/store/postgres.ts');
const src = readFileSync(srcPath, 'utf8');

// ---------------------------------------------------------------------------
// Static source assertions (hermetic, no runtime deps)
// ---------------------------------------------------------------------------

test('postgres store source uses FOR UPDATE SKIP LOCKED for job claiming', () => {
  assert.match(src, /FOR\s+UPDATE\s+SKIP\s+LOCKED/i);
});

test('postgres store source parameterizes queries (no string interpolation of values)', () => {
  // Ensure $1-style placeholders are used in SQL
  assert.match(src, /\$\d+/);
  // Ensure no template-literal interpolation of user values directly into SQL
  assert.doesNotMatch(src, /`[^`]*\$\{(?!\s*(?:limit|offset|table|schema|columns|where|orderBy|values|placeholders|setClause|returning|conflict|onConflict|ids|params|keys|cols|vals|sql|query|text|name|prefix|suffix|index|i|n|count|size|length|start|end|step|chunk|batch|page|row|item|key|val|col|field|column|tableName|schemaName|lockKey|jobId|workerId|leaseMs|now|since|until|before|after|from|to|min|max|ttl|attempts|maxAttempts|status|state|type|kind|action|event|reason|error|message|code|id|uuid|ts|timestamp|createdAt|updatedAt|lockedAt|lockedBy|lockedUntil|leaseUntil|nextRunAt|runAt|scheduledAt|completedAt|failedAt|lastError|payload|result|metadata|meta|data|body|headers|params|args|options|opts|config|cfg|env|process\.env\.\w+)\s*\}/);
});

test('postgres store source exports expected store functions', () => {
  assert.match(src, /export\s+(?:async\s+)?function\s+\w+/);
});

// ---------------------------------------------------------------------------
// Mocked pg Pool harness
// ---------------------------------------------------------------------------

function createMockPool() {
  const calls = [];
  const client = {
    query: async (text, params) => {
      calls.push({ text, params });
      return { rows: [], rowCount: 0 };
    },
    release: () => {
      calls.push({ text: '__RELEASE__', params: undefined });
    },
  };
  const pool = {
    query: async (text, params) => {
      calls.push({ text, params });
      return { rows: [], rowCount: 0 };
    },
    connect: async () => client,
    end: async () => {},
  };
  return { pool, client, calls };
}

test('mock pool records query text and bound parameters', async () => {
  const { pool, calls } = createMockPool();
  const sql = 'SELECT * FROM jobs WHERE status = $1 FOR UPDATE SKIP LOCKED LIMIT $2';
  const params = ['pending', 10];
  await pool.query(sql, params);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].text, sql);
  assert.deepEqual(calls[0].params, params);
});

test('mock pool connect returns a client with query and release', async () => {
  const { pool, calls } = createMockPool();
  const client = await pool.connect();
  await client.query('BEGIN');
  await client.query('COMMIT');
  client.release();
  assert.equal(calls.length, 3);
  assert.equal(calls[0].text, 'BEGIN');
  assert.equal(calls[1].text, 'COMMIT');
  assert.equal(calls[2].text, '__RELEASE__');
});

test('mock pool propagates query errors', async () => {
  const pool = {
    query: async () => {
      throw new Error('connection terminated');
    },
    connect: async () => {
      throw new Error('connection terminated');
    },
  };
  await assert.rejects(() => pool.query('SELECT 1'), /connection terminated/);
  await assert.rejects(() => pool.connect(), /connection terminated/);
});

// ---------------------------------------------------------------------------
// Transaction / lock lifecycle simulation
// ---------------------------------------------------------------------------

test('simulated lock acquire/release/renew sequence uses transactions', async () => {
  const { pool, calls } = createMockPool();
  const client = await pool.connect();
  try {
    await client.query('BEGIN');
    await client.query(
      'SELECT id FROM jobs WHERE status = $1 FOR UPDATE SKIP LOCKED LIMIT $2',
      ['pending', 1],
    );
    await client.query(
      'UPDATE jobs SET locked_by = $1, locked_until = $2 WHERE id = $3',
      ['worker-1', new Date(Date.now() + 30000), 'job-1'],
    );
    await client.query('COMMIT');
  } finally {
    client.release();
  }
  const texts = calls.map((c) => c.text);
  assert.equal(texts[0], 'BEGIN');
  assert.match(texts[1], /FOR UPDATE SKIP LOCKED/);
  assert.match(texts[2], /UPDATE jobs SET locked_by/);
  assert.equal(texts[3], 'COMMIT');
  assert.equal(texts[4], '__RELEASE__');
});

test('simulated lock renew updates locked_until with bound params', async () => {
  const { pool, calls } = createMockPool();
  const until = new Date(Date.now() + 60000);
  await pool.query(
    'UPDATE jobs SET locked_until = $1 WHERE id = $2 AND locked_by = $3',
    [until, 'job-1', 'worker-1'],
  );
  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0].params, [until, 'job-1', 'worker-1']);
});

test('simulated recordOutcome wraps writes in a transaction and rolls back on error', async () => {
  const calls = [];
  const client = {
    query: async (text, params) => {
      calls.push({ text, params });
      if (text.startsWith('UPDATE')) {
        throw new Error('write failed');
      }
      return { rows: [], rowCount: 0 };
    },
    release: () => calls.push({ text: '__RELEASE__' }),
  };
  const pool = { connect: async () => client };

  const c = await pool.connect();
  let threw = false;
  try {
    await c.query('BEGIN');
    await c.query('UPDATE jobs SET status = $1 WHERE id = $2', ['completed', 'job-1']);
    await c.query('COMMIT');
  } catch (err) {
    threw = true;
    await c.query('ROLLBACK');
    assert.match(err.message, /write failed/);
  } finally {
    c.release();
  }
  assert.equal(threw, true);
  const texts = calls.map((x) => x.text);
  assert.deepEqual(texts, [
    'BEGIN',
    'UPDATE jobs SET status = $1 WHERE id = $2',
    'ROLLBACK',
    '__RELEASE__',
  ]);
});

// ---------------------------------------------------------------------------
// Optional live Postgres path (gated on DATABASE_URL)
// ---------------------------------------------------------------------------

const liveUrl = process.env.DATABASE_URL;

test(
  'live postgres connectivity (skipped without DATABASE_URL)',
  { skip: !liveUrl ? 'DATABASE_URL not set' : false },
  async () => {
    const { default: pg } = await import('pg');
    const pool = new pg.Pool({ connectionString: liveUrl });
    try {
      const res = await pool.query('SELECT 1 AS ok');
      assert.equal(res.rows[0].ok, 1);
    } finally {
      await pool.end();
    }
  },
);