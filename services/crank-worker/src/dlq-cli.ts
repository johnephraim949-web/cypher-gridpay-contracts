#!/usr/bin/env node
/**
 * DLQ inspection and requeue CLI for crank-worker.
 *
 * Commands:
 *   list [--type <task_type>] [--limit <n>] [--json]
 *   inspect <task_id> [--json]
 *   requeue --id <task_id> | --type <task_type> [--limit <n>] [--dry-run]
 *   prune [--days <n>] [--batch-size <n>] [--dry-run]
 *
 * Requeue runs inside a single transaction that atomically resets `attempts`
 * and `locked_until` for matching dead-letter tasks while preserving all
 * historical rows in `crank_execution_log`.
 *
 * Prune deletes expired `crank_execution_log` rows in bounded batches
 * (default 5,000 rows per batch) to avoid long-held table locks.
 */

import { Pool, PoolClient } from 'pg';

export interface DlqTaskRow {
  id: string;
  task_type: string;
  payload: unknown;
  status: string;
  attempts: number;
  max_attempts: number;
  locked_until: string | Date | null;
  last_error: string | null;
  created_at: string | Date;
  updated_at: string | Date;
}

export interface ExecutionLogRow {
  id: string | number;
  task_id: string;
  attempt: number;
  status: string;
  error_code: string | null;
  error_message: string | null;
  executed_at: string | Date;
}

export interface RequeueResult {
  requeued: number;
  taskIds: string[];
}

export interface PruneResult {
  deleted: number;
  batches: number;
}

export interface DlqCliOptions {
  pool: Pool;
  stdout?: (line: string) => void;
  stderr?: (line: string) => void;
}

const DEFAULT_LIMIT = 50;
const DEFAULT_RETENTION_DAYS = 30;
const DEFAULT_BATCH_SIZE = 5000;

function toIso(value: string | Date | null | undefined): string | null {
  if (value === null || value === undefined) return null;
  const d = value instanceof Date ? value : new Date(value);
  return Number.isNaN(d.getTime()) ? String(value) : d.toISOString();
}

function parsePositiveInt(raw: string | undefined, fallback: number, name: string): number {
  if (raw === undefined) return fallback;
  const n = Number(raw);
  if (!Number.isInteger(n) || n <= 0) {
    throw new Error(`Invalid value for ${name}: ${raw}`);
  }
  return n;
}

/**
 * List dead-lettered tasks from the `crank_dead_letter_tasks` view.
 */
export async function listDlqTasks(
  pool: Pool,
  opts: { taskType?: string; limit?: number } = {},
): Promise<DlqTaskRow[]> {
  const limit = opts.limit ?? DEFAULT_LIMIT;
  const params: unknown[] = [];
  let where = '';
  if (opts.taskType) {
    params.push(opts.taskType);
    where = `WHERE task_type = $${params.length}`;
  }
  params.push(limit);
  const sql = `
    SELECT id, task_type, payload, status, attempts, max_attempts,
           locked_until, last_error, created_at, updated_at
      FROM crank_dead_letter_tasks
      ${where}
     ORDER BY updated_at ASC, id ASC
     LIMIT $${params.length}
  `;
  const res = await pool.query<DlqTaskRow>(sql, params);
  return res.rows;
}

/**
 * Inspect a single dead-lettered task along with its execution log entries
 * (including error codes).
 */
export async function inspectDlqTask(
  pool: Pool,
  taskId: string,
): Promise<{ task: DlqTaskRow | null; logs: ExecutionLogRow[] }> {
  const taskRes = await pool.query<DlqTaskRow>(
    `SELECT id, task_type, payload, status, attempts, max_attempts,
            locked_until, last_error, created_at, updated_at
       FROM crank_dead_letter_tasks
      WHERE id = $1`,
    [taskId],
  );
  const task = taskRes.rows[0] ?? null;
  if (!task) {
    return { task: null, logs: [] };
  }
  const logRes = await pool.query<ExecutionLogRow>(
    `SELECT id, task_id, attempt, status, error_code, error_message, executed_at
       FROM crank_execution_log
      WHERE task_id = $1
      ORDER BY executed_at ASC, attempt ASC`,
    [taskId],
  );
  return { task, logs: logRes.rows };
}

/**
 * Atomically requeue dead-lettered tasks matching either a specific ID or a
 * task type. Resets `attempts` to 0 and `locked_until` to NULL inside a single
 * transaction. Historical `crank_execution_log` rows are never touched.
 */
export async function requeueDlqTasks(
  pool: Pool,
  opts: { id?: string; taskType?: string; limit?: number; dryRun?: boolean } = {},
): Promise<RequeueResult> {
  if (!opts.id && !opts.taskType) {
    throw new Error('requeue requires either --id <task_id> or --type <task_type>');
  }
  const limit = opts.limit ?? DEFAULT_LIMIT;

  const client: PoolClient = await pool.connect();
  try {
    await client.query('BEGIN');

    const params: unknown[] = [];
    const conditions: string[] = [];
    if (opts.id) {
      params.push(opts.id);
      conditions.push(`id = $${params.length}`);
    }
    if (opts.taskType) {
      params.push(opts.taskType);
      conditions.push(`task_type = $${params.length}`);
    }
    params.push(limit);

    // Lock matching DLQ rows for the duration of the transaction.
    const selectSql = `
      SELECT id
        FROM crank_dead_letter_tasks
       WHERE ${conditions.join(' AND ')}
       ORDER BY updated_at ASC, id ASC
       LIMIT $${params.length}
       FOR UPDATE
    `;
    const selected = await client.query<{ id: string }>(selectSql, params);
    const taskIds = selected.rows.map((r) => r.id);

    if (taskIds.length === 0 || opts.dryRun) {
      await client.query('ROLLBACK');
      return { requeued: 0, taskIds };
    }

    // Reset attempts and locked_until atomically for the locked rows.
    await client.query(
      `UPDATE crank_tasks
          SET attempts = 0,
              locked_until = NULL,
              status = 'pending',
              updated_at = NOW()
        WHERE id = ANY($1::text[])
          AND status = 'failed'`,
      [taskIds],
    );

    await client.query('COMMIT');
    return { requeued: taskIds.length, taskIds };
  } catch (err) {
    await client.query('ROLLBACK').catch(() => undefined);
    throw err;
  } finally {
    client.release();
  }
}

/**
 * Prune expired `crank_execution_log` rows in bounded batches to avoid
 * PostgreSQL table locks. Defaults to 30-day retention and 5,000 rows/batch.
 */
export async function pruneExecutionLog(
  pool: Pool,
  opts: { days?: number; batchSize?: number; dryRun?: boolean } = {},
): Promise<PruneResult> {
  const days = opts.days ?? DEFAULT_RETENTION_DAYS;
  const batchSize = opts.batchSize ?? DEFAULT_BATCH_SIZE;
  let deleted = 0;
  let batches = 0;

  if (opts.dryRun) {
    const res = await pool.query<{ count: string }>(
      `SELECT COUNT(*)::text AS count
         FROM crank_execution_log
        WHERE executed_at < NOW() - ($1::int * INTERVAL '1 day')`,
      [days],
    );
    return { deleted: Number(res.rows[0]?.count ?? 0), batches: 0 };
  }

  // Loop deleting bounded batches until no expired rows remain.
  for (;;) {
    const res = await pool.query(
      `DELETE FROM crank_execution_log
        WHERE id IN (
          SELECT id
            FROM crank_execution_log
           WHERE executed_at < NOW() - ($1::int * INTERVAL '1 day')
           ORDER BY executed_at ASC
           LIMIT $2
        )`,
      [days, batchSize],
    );
    const affected = res.rowCount ?? 0;
    deleted += affected;
    batches += 1;
    if (affected < batchSize) break;
  }

  return { deleted, batches };
}

function formatTaskLine(t: DlqTaskRow): string {
  return [
    t.id,
    t.task_type,
    `attempts=${t.attempts}/${t.max_attempts}`,
    `status=${t.status}`,
    `updated=${toIso(t.updated_at)}`,
    t.last_error ? `error=${t.last_error}` : '',
  ]
    .filter(Boolean)
    .join('  ');
}

function parseArgs(argv: string[]): { command: string; flags: Record<string, string | boolean> } {
  const [command = '', ...rest] = argv;
  const flags: Record<string, string | boolean> = {};
  for (let i = 0; i < rest.length; i++) {
    const arg = rest[i];
    if (!arg.startsWith('--')) continue;
    const key = arg.slice(2);
    const next = rest[i + 1];
    if (next === undefined || next.startsWith('--')) {
      flags[key] = true;
    } else {
      flags[key] = next;
      i++;
    }
  }
  return { command, flags };
}

export async function runCli(argv: string[], options: DlqCliOptions): Promise<number> {
  const out = options.stdout ?? ((l: string) => process.stdout.write(`${l}\n`));
  const err = options.stderr ?? ((l: string) => process.stderr.write(`${l}\n`));
  const { command, flags } = parseArgs(argv);
  const asJson = flags.json === true;

  try {
    switch (command) {
      case 'list': {
        const taskType = typeof flags.type === 'string' ? flags.type : undefined;
        const limit = parsePositiveInt(
          typeof flags.limit === 'string' ? flags.limit : undefined,
          DEFAULT_LIMIT,
          '--limit',
        );
        const rows = await listDlqTasks(options.pool, { taskType, limit });
        if (asJson) {
          out(JSON.stringify(rows, null, 2));
        } else if (rows.length === 0) {
          out('No dead-lettered tasks found.');
        } else {
          for (const row of rows) out(formatTaskLine(row));
        }
        return 0;
      }

      case 'inspect': {
        const id = typeof flags.id === 'string' ? flags.id : undefined;
        if (!id) {
          err('Usage: inspect --id <task_id> [--json]');
          return 2;
        }
        const { task, logs } = await inspectDlqTask(options.pool, id);
        if (!task) {
          err(`Task not found in DLQ: ${id}`);
          return 1;
        }
        if (asJson) {
          out(JSON.stringify({ task, logs }, null, 2));
        } else {
          out(formatTaskLine(task));
          out(`payload: ${JSON.stringify(task.payload)}`);
          out(`execution log (${logs.length} entries):`);
          for (const log of logs) {
            out(
              `  attempt=${log.attempt} status=${log.status} code=${log.error_code ?? '-'} at=${toIso(
                log.executed_at,
              )} ${log.error_message ?? ''}`.trimEnd(),
            );
          }
        }
        return 0;
      }

      case 'requeue': {
        const id = typeof flags.id === 'string' ? flags.id : undefined;
        const taskType = typeof flags.type === 'string' ? flags.type : undefined;
        if (!id && !taskType) {
          err('Usage: requeue --id <task_id> | --type <task_type> [--limit <n>] [--dry-run]');
          return 2;
        }
        const limit = parsePositiveInt(
          typeof flags.limit === 'string' ? flags.limit : undefined,
          DEFAULT_LIMIT,
          '--limit',
        );
        const dryRun = flags['dry-run'] === true;
        const result = await requeueDlqTasks(options.pool, { id, taskType, limit, dryRun });
        if (asJson) {
          out(JSON.stringify({ ...result, dryRun }, null, 2));
        } else if (dryRun) {
          out(`Dry run: would requeue ${result.taskIds.length} task(s): ${result.taskIds.join(', ')}`);
        } else {
          out(`Requeued ${result.requeued} task(s): ${result.taskIds.join(', ')}`);
        }
        return 0;
      }

      case 'prune': {
        const days = parsePositiveInt(
          typeof flags.days === 'string' ? flags.days : undefined,
          DEFAULT_RETENTION_DAYS,
          '--days',
        );
        const batchSize = parsePositiveInt(
          typeof flags['batch-size'] === 'string' ? flags['batch-size'] : undefined,
          DEFAULT_BATCH_SIZE,
          '--batch-size',
        );
        const dryRun = flags['dry-run'] === true;
        const result = await pruneExecutionLog(options.pool, { days, batchSize, dryRun });
        if (asJson) {
          out(JSON.stringify({ ...result, days, batchSize, dryRun }, null, 2));
        } else if (dryRun) {
          out(`Dry run: ${result.deleted} row(s) older than ${days} day(s) would be pruned.`);
        } else {
          out(`Pruned ${result.deleted} row(s) older than ${days} day(s) in ${result.batches} batch(es).`);
        }
        return 0;
      }

      default:
        err(
          'Usage: dlq-cli <list|inspect|requeue|prune> [options]\n' +
            '  list [--type <task_type>] [--limit <n>] [--json]\n' +
            '  inspect --id <task_id> [--json]\n' +
            '  requeue --id <task_id> | --type <task_type> [--limit <n>] [--dry-run]\n' +
            '  prune [--days <n>] [--batch-size <n>] [--dry-run]',
        );
        return 2;
    }
  } catch (e) {
    err(`Error: ${e instanceof Error ? e.message : String(e)}`);
    return 1;
  }
}

async function main(): Promise<void> {
  const connectionString = process.env.DATABASE_URL;
  if (!connectionString) {
    process.stderr.write('DATABASE_URL is required\n');
    process.exit(2);
  }
  const pool = new Pool({ connectionString });
  try {
    const code = await runCli(process.argv.slice(2), { pool });
    process.exitCode = code;
  } finally {
    await pool.end();
  }
}

const isDirectRun =
  typeof require !== 'undefined' && require.main === module;

if (isDirectRun) {
  main().catch((e) => {
    process.stderr.write(`Fatal: ${e instanceof Error ? e.message : String(e)}\n`);
    process.exit(1);
  });
}