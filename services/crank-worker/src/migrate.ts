#!/usr/bin/env node
/**
 * SQL migration runner for crank-worker.
 *
 * Usage:
 *   npm run migrate                # apply pending migrations
 *   npm run migrate -- --dry-run   # list what would be applied
 *
 * Behaviour:
 *   - Reads *.sql files from ../sql sorted by filename (001_, 002_, ...).
 *   - Computes a SHA-256 checksum of each file's contents.
 *   - Skips versions already recorded in `schema_migrations` (verifying checksum).
 *   - Applies pending migrations inside a single transaction per file and records
 *     version / checksum / applied_at.
 *   - Idempotent on an empty database: creates `schema_migrations` if missing.
 */

import { createHash } from 'node:crypto';
import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { Client } from 'pg';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const SQL_DIR = path.resolve(__dirname, '..', 'sql');
const MIGRATION_FILE_RE = /^(\d+)_.*\.sql$/;

export interface MigrationFile {
  version: string;
  filename: string;
  filepath: string;
  sql: string;
  checksum: string;
}

export interface AppliedMigration {
  version: string;
  checksum: string;
  applied_at: Date | string;
}

export function computeChecksum(contents: string): string {
  return createHash('sha256').update(contents, 'utf8').digest('hex');
}

export async function loadMigrations(sqlDir: string = SQL_DIR): Promise<MigrationFile[]> {
  let entries: string[];
  try {
    entries = await readdir(sqlDir);
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === 'ENOENT') {
      return [];
    }
    throw err;
  }

  const files = entries
    .filter((name) => MIGRATION_FILE_RE.test(name))
    .sort((a, b) => {
      const va = Number(MIGRATION_FILE_RE.exec(a)![1]);
      const vb = Number(MIGRATION_FILE_RE.exec(b)![1]);
      if (va !== vb) return va - vb;
      return a.localeCompare(b);
    });

  const migrations: MigrationFile[] = [];
  for (const filename of files) {
    const filepath = path.join(sqlDir, filename);
    const sql = await readFile(filepath, 'utf8');
    const version = MIGRATION_FILE_RE.exec(filename)![1];
    migrations.push({
      version,
      filename,
      filepath,
      sql,
      checksum: computeChecksum(sql),
    });
  }
  return migrations;
}

export async function ensureMigrationsTable(client: Client): Promise<void> {
  await client.query(`
    CREATE TABLE IF NOT EXISTS schema_migrations (
      version     TEXT PRIMARY KEY,
      checksum    TEXT NOT NULL,
      applied_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
    )
  `);
}

export async function getAppliedMigrations(client: Client): Promise<Map<string, AppliedMigration>> {
  const { rows } = await client.query<AppliedMigration>(
    'SELECT version, checksum, applied_at FROM schema_migrations ORDER BY version',
  );
  const map = new Map<string, AppliedMigration>();
  for (const row of rows) {
    map.set(row.version, row);
  }
  return map;
}

export interface MigrateOptions {
  sqlDir?: string;
  dryRun?: boolean;
  client?: Client;
  connectionString?: string;
  log?: (msg: string) => void;
}

export interface MigrateResult {
  applied: string[];
  skipped: string[];
}

export async function runMigrations(options: MigrateOptions = {}): Promise<MigrateResult> {
  const log = options.log ?? ((msg: string) => console.log(msg));
  const sqlDir = options.sqlDir ?? SQL_DIR;
  const dryRun = options.dryRun ?? false;

  const migrations = await loadMigrations(sqlDir);
  const result: MigrateResult = { applied: [], skipped: [] };

  if (migrations.length === 0) {
    log(`No migration files found in ${sqlDir}`);
    return result;
  }

  const ownsClient = !options.client;
  const client =
    options.client ??
    new Client({
      connectionString:
        options.connectionString ??
        process.env.DATABASE_URL ??
        process.env.CRANK_DATABASE_URL,
    });

  if (ownsClient) {
    await client.connect();
  }

  try {
    await ensureMigrationsTable(client);
    const applied = await getAppliedMigrations(client);

    for (const migration of migrations) {
      const existing = applied.get(migration.version);
      if (existing) {
        if (existing.checksum !== migration.checksum) {
          throw new Error(
            `Checksum mismatch for migration ${migration.version} (${migration.filename}): ` +
              `recorded=${existing.checksum} current=${migration.checksum}. ` +
              'Refusing to continue; migrations must be immutable once applied.',
          );
        }
        log(`skip  ${migration.version} (${migration.filename}) — already applied`);
        result.skipped.push(migration.version);
        continue;
      }

      if (dryRun) {
        log(`would apply ${migration.version} (${migration.filename})`);
        result.applied.push(migration.version);
        continue;
      }

      log(`apply ${migration.version} (${migration.filename})`);
      await client.query('BEGIN');
      try {
        await client.query(migration.sql);
        await client.query(
          'INSERT INTO schema_migrations (version, checksum) VALUES ($1, $2)',
          [migration.version, migration.checksum],
        );
        await client.query('COMMIT');
      } catch (err) {
        await client.query('ROLLBACK');
        throw new Error(
          `Failed to apply migration ${migration.version} (${migration.filename}): ${
            (err as Error).message
          }`,
        );
      }
      result.applied.push(migration.version);
    }

    return result;
  } finally {
    if (ownsClient) {
      await client.end();
    }
  }
}

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  const dryRun = args.includes('--dry-run') || args.includes('-n');
  const sqlDirArg = args.find((a) => a.startsWith('--sql-dir='));
  const sqlDir = sqlDirArg ? sqlDirArg.slice('--sql-dir='.length) : SQL_DIR;

  const result = await runMigrations({ sqlDir, dryRun });
  console.log(
    `Migrations complete: ${result.applied.length} applied, ${result.skipped.length} skipped.`,
  );
}

const isEntrypoint =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === path.resolve(__filename);

if (isEntrypoint) {
  main().catch((err) => {
    console.error(`Migration failed: ${(err as Error).message}`);
    process.exit(1);
  });
}