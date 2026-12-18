-- 002_migrations_and_dlq.sql
-- Migration tracking, execution log retention, and dead-letter task inspection.
-- This migration is idempotent and safe to re-run.

BEGIN;

-- ---------------------------------------------------------------------------
-- 1. Schema migration tracking with checksum verification
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS schema_migrations (
    version     TEXT PRIMARY KEY,
    checksum    TEXT NOT NULL,
    applied_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

COMMENT ON TABLE schema_migrations IS
    'Tracks applied SQL migrations for crank-worker. Checksums are verified by src/migrate.ts to detect drift.';
COMMENT ON COLUMN schema_migrations.version IS
    'Migration version identifier, e.g. 001_crank_schedule.';
COMMENT ON COLUMN schema_migrations.checksum IS
    'SHA-256 hex digest of the migration file contents at apply time.';
COMMENT ON COLUMN schema_migrations.applied_at IS
    'Timestamp when the migration was applied.';

-- ---------------------------------------------------------------------------
-- 2. Retention support for crank_execution_log
-- ---------------------------------------------------------------------------
CREATE INDEX IF NOT EXISTS idx_crank_execution_log_executed_at
    ON crank_execution_log (executed_at);

COMMENT ON INDEX idx_crank_execution_log_executed_at IS
    'Supports bounded-batch retention pruning of crank_execution_log by executed_at.';

-- Configurable retention window (days). Defaults to 30 days.
CREATE TABLE IF NOT EXISTS crank_retention_config (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO crank_retention_config (key, value)
VALUES ('crank_execution_log_retention_days', '30')
ON CONFLICT (key) DO NOTHING;

COMMENT ON TABLE crank_retention_config IS
    'Runtime configuration for crank-worker maintenance jobs (e.g. execution log retention).';

-- Bounded-batch pruning function. Deletes at most p_batch_size rows per call
-- to avoid long-held locks / large transactions on crank_execution_log.
-- Call repeatedly until it returns 0, or let the scheduled job loop.
CREATE OR REPLACE FUNCTION prune_crank_execution_log(
    p_retention_days INTEGER DEFAULT NULL,
    p_batch_size     INTEGER DEFAULT 5000
)
RETURNS INTEGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_retention_days INTEGER;
    v_cutoff         TIMESTAMPTZ;
    v_deleted        INTEGER;
BEGIN
    IF p_retention_days IS NULL THEN
        SELECT COALESCE(
                   NULLIF(value, '')::INTEGER,
                   30
               )
          INTO v_retention_days
          FROM crank_retention_config
         WHERE key = 'crank_execution_log_retention_days';
        v_retention_days := COALESCE(v_retention_days, 30);
    ELSE
        v_retention_days := p_retention_days;
    END IF;

    IF v_retention_days < 0 THEN
        RAISE EXCEPTION 'retention days must be >= 0, got %', v_retention_days;
    END IF;

    IF p_batch_size IS NULL OR p_batch_size <= 0 THEN
        p_batch_size := 5000;
    END IF;

    v_cutoff := NOW() - make_interval(days => v_retention_days);

    WITH doomed AS (
        SELECT ctid
          FROM crank_execution_log
         WHERE executed_at < v_cutoff
         ORDER BY executed_at
         LIMIT p_batch_size
         FOR UPDATE SKIP LOCKED
    )
    DELETE FROM crank_execution_log
     WHERE ctid IN (SELECT ctid FROM doomed);

    GET DIAGNOSTICS v_deleted = ROW_COUNT;
    RETURN v_deleted;
END;
$$;

COMMENT ON FUNCTION prune_crank_execution_log(INTEGER, INTEGER) IS
    'Deletes crank_execution_log rows older than the configured retention window in bounded batches (default 5000 rows). Returns the number of rows deleted in this call.';

-- ---------------------------------------------------------------------------
-- 3. Dead-letter task view
-- ---------------------------------------------------------------------------
CREATE OR REPLACE VIEW crank_dead_letter_tasks AS
SELECT
    t.id,
    t.task_type,
    t.status,
    t.attempts,
    t.max_attempts,
    t.locked_until,
    t.last_error,
    t.created_at,
    t.updated_at
FROM crank_schedule_tasks t
WHERE t.status = 'failed'
  AND t.attempts >= t.max_attempts;

COMMENT ON VIEW crank_dead_letter_tasks IS
    'Tasks that exhausted their retry budget (status = failed and attempts >= max_attempts). Used by src/dlq-cli.ts for inspection and requeue.';

COMMIT;