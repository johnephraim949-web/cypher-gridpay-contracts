/**
 * Service-local copy of `@cypher-gridpay/telemetry`
 * (`packages/telemetry/src/index.ts`).
 *
 * The relayer and crank-worker are installed and built standalone with
 * their own package-lock.json files, so they cannot resolve the workspace
 * package until their lockfiles are regenerated with it as a dependency.
 * Keep this file byte-identical to the shared package source below this
 * header; CI fast-lint enforces the sync.
 */

/**
 * Shared OpenTelemetry-compatible telemetry for Cypher GridPay services.
 *
 * This module intentionally has no runtime dependencies: the relayer and
 * crank-worker are built and installed standalone (each has its own
 * package-lock.json), so pulling in the full OpenTelemetry NodeSDK would
 * require lockfile regeneration in both services before either could build.
 * Instead it implements the parts of the OpenTelemetry model the services
 * rely on directly:
 *
 * - W3C `traceparent` propagation (parse/format, sampled flag);
 * - span creation with trace/span id correlation;
 * - OTLP/HTTP JSON trace export to `OTEL_EXPORTER_OTLP_ENDPOINT`
 *   (`<endpoint>/v1/traces`), buffered and flushed on shutdown;
 * - structured JSON logging carrying `trace_id`/`span_id`;
 * - redaction of Authorization / x-api-key values, bearer tokens and
 *   Stellar secret seeds (`S...`) from log fields and span attributes;
 * - a graceful no-op exporter when no endpoint is configured (local dev
 *   and unit tests) and exporter failures that never crash the process.
 */

import { randomBytes } from "node:crypto";

export interface TelemetryLogger {
  info(message: string, fields?: Record<string, unknown>): void;
  warn(message: string, fields?: Record<string, unknown>): void;
  error(message: string, fields?: Record<string, unknown>): void;
}

export interface TelemetryOptions {
  serviceName?: string;
  /** OTLP/HTTP collector base URL, e.g. `http://localhost:4318`. */
  otlpEndpoint?: string;
  /** Alias accepted from the services' existing `otel` config objects. */
  endpoint?: string;
  environment?: string;
  network?: string;
  /** Head sampling ratio in [0, 1]. Defaults to 1 when exporting. */
  sampleRatio?: number;
  /** Explicit opt-out; `false` forces the no-op exporter. */
  enabled?: boolean;
  tracesSampler?: string;
  /** Bounded time `shutdown()` waits for the final flush. Default 5s. */
  shutdownTimeoutMs?: number;
  /** Injectable for tests; defaults to the global `fetch`. */
  fetchImpl?: typeof fetch;
  /** Injectable log sink; defaults to stdout. */
  sink?: (line: string) => void;
}

export interface SpanContext {
  traceId: string;
  spanId: string;
  sampled: boolean;
}

export interface TelemetrySpan {
  readonly name: string;
  readonly context: SpanContext;
  setAttribute(key: string, value: unknown): void;
  end(): void;
}

export interface TelemetryHandle {
  readonly logger: TelemetryLogger;
  readonly serviceName: string;
  /** True when spans are exported to a collector; false in no-op mode. */
  readonly enabled: boolean;
  startSpan(name: string, attributes?: Record<string, unknown>): TelemetrySpan;
  withSpan<T>(name: string, fn: (span: TelemetrySpan) => Promise<T> | T): Promise<T>;
  /** Flush buffered spans; never rejects. */
  flush(): Promise<void>;
  /** Flush with a bounded timeout and stop exporting; never rejects. */
  shutdown(): Promise<void>;
}

const REDACTED = "[REDACTED]";
const SENSITIVE_KEY_PATTERN =
  /^(authorization|proxy-authorization|cookie|set-cookie|x-api-key|api[-_]?key|apikey|secret|hmac|hmac[-_]?secret|signing[-_]?key|private[-_]?key|password|token|access[-_]?token|refresh[-_]?token)$/i;
const STELLAR_SECRET_PATTERN = /\bS[A-Z2-7]{55}\b/g;
const AUTH_HEADER_VALUE_PATTERN = /\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]+/gi;
const QUERY_SECRET_PATTERN = /([?&](?:api[-_]?key|token|secret|hmac)=)[^&\s]+/gi;

function redactString(input: string): string {
  return input
    .replace(STELLAR_SECRET_PATTERN, REDACTED)
    .replace(AUTH_HEADER_VALUE_PATTERN, (_match, scheme: string) => `${scheme} ${REDACTED}`)
    .replace(QUERY_SECRET_PATTERN, (_match, prefix: string) => `${prefix}${REDACTED}`);
}

/** Recursively scrub secrets from a value before logging/exporting it. */
export function redactTelemetryValue(value: unknown, depth = 0): unknown {
  if (depth > 8) return "[TRUNCATED]";
  if (value === null || value === undefined) return value;
  if (typeof value === "string") return redactString(value);
  if (typeof value === "number" || typeof value === "boolean" || typeof value === "bigint") return value;
  if (Array.isArray(value)) return value.map((item) => redactTelemetryValue(item, depth + 1));
  if (value instanceof Error) {
    return { name: value.name, message: redactString(value.message) };
  }
  if (typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
      out[key] = SENSITIVE_KEY_PATTERN.test(key) ? REDACTED : redactTelemetryValue(entry, depth + 1);
    }
    return out;
  }
  return String(value);
}

/** Parse a W3C `traceparent` header; returns undefined when malformed. */
export function parseTraceparent(header: string | undefined): SpanContext | undefined {
  if (header === undefined) return undefined;
  const parts = header.trim().split("-");
  if (parts.length < 4) return undefined;
  const [, traceId, spanId, flags] = parts;
  if (
    traceId === undefined || spanId === undefined || flags === undefined ||
    !/^[0-9a-f]{32}$/.test(traceId) || traceId === "0".repeat(32) ||
    !/^[0-9a-f]{16}$/.test(spanId) || spanId === "0".repeat(16) ||
    !/^[0-9a-f]{2}$/.test(flags)
  ) {
    return undefined;
  }
  return { traceId, spanId, sampled: (parseInt(flags, 16) & 1) === 1 };
}

/** Format a span context as a W3C `traceparent` header value. */
export function formatTraceparent(context: SpanContext): string {
  return `00-${context.traceId}-${context.spanId}-${context.sampled ? "01" : "00"}`;
}

function randomHex(bytes: number): string {
  let hex = randomBytes(bytes).toString("hex");
  while (/^0+$/.test(hex)) hex = randomBytes(bytes).toString("hex");
  return hex;
}

interface FinishedSpan {
  name: string;
  traceId: string;
  spanId: string;
  startTimeUnixNano: string;
  endTimeUnixNano: string;
  attributes: Record<string, unknown>;
}

function toOtlpAttributes(attributes: Record<string, unknown>): Array<{ key: string; value: Record<string, unknown> }> {
  return Object.entries(attributes).map(([key, value]) => {
    if (typeof value === "number") return { key, value: { doubleValue: value } };
    if (typeof value === "boolean") return { key, value: { boolValue: value } };
    return { key, value: { stringValue: value === null || value === undefined ? "" : String(value) } };
  });
}

function normalizeOptions(input: TelemetryOptions | { otel?: TelemetryOptions } | undefined): TelemetryOptions {
  if (input === undefined) return {};
  if ("otel" in input && input.otel !== undefined) return { ...input.otel };
  return input as TelemetryOptions;
}

/**
 * Initialize telemetry. Accepts either flat options
 * (`{ serviceName, otlpEndpoint, environment, sampleRatio }`) or a service
 * config object carrying an `otel` section. When no endpoint is configured
 * (or `enabled` is false) the exporter is a no-op but logging and local
 * span creation keep working. Never throws for exporter problems.
 */
export function initTelemetry(
  input?: TelemetryOptions | { otel?: TelemetryOptions },
): TelemetryHandle {
  const options = normalizeOptions(input);
  const serviceName = options.serviceName?.trim() || "cypher-gridpay";
  const endpoint = (options.otlpEndpoint ?? options.endpoint ?? process.env.OTEL_EXPORTER_OTLP_ENDPOINT)?.trim();
  const enabled = options.enabled !== false && endpoint !== undefined && endpoint !== "";
  const sampleRatio = Math.min(1, Math.max(0, options.sampleRatio ?? 1));
  const shutdownTimeoutMs = options.shutdownTimeoutMs ?? 5_000;
  const fetchImpl = options.fetchImpl ?? fetch;
  const sink = options.sink ?? ((line: string) => process.stdout.write(`${line}\n`));
  const tracesUrl =
    enabled && endpoint !== undefined
      ? `${endpoint.replace(/\/$/, "")}${endpoint.replace(/\/$/, "").endsWith("/v1/traces") ? "" : "/v1/traces"}`
      : undefined;

  const buffer: FinishedSpan[] = [];
  let activeSpan: TelemetrySpan | undefined;
  let stopped = false;

  async function exportSpans(spans: FinishedSpan[]): Promise<void> {
    if (tracesUrl === undefined || spans.length === 0) return;
    const body = JSON.stringify({
      resourceSpans: [
        {
          resource: {
            attributes: toOtlpAttributes({
              "service.name": serviceName,
              ...(options.environment ? { "deployment.environment": options.environment } : {}),
              ...(options.network ? { "stellar.network": options.network } : {}),
            }),
          },
          scopeSpans: [
            {
              scope: { name: "@cypher-gridpay/telemetry" },
              spans: spans.map((span) => ({
                traceId: span.traceId,
                spanId: span.spanId,
                name: span.name,
                kind: 1,
                startTimeUnixNano: span.startTimeUnixNano,
                endTimeUnixNano: span.endTimeUnixNano,
                attributes: toOtlpAttributes(span.attributes),
              })),
            },
          ],
        },
      ],
    });
    try {
      await fetchImpl(tracesUrl, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body,
        signal: AbortSignal.timeout(Math.max(100, shutdownTimeoutMs)),
      });
    } catch {
      // Collector unreachable / timed out: drop the batch silently.
      // Telemetry must never crash or block the host process.
    }
  }

  async function flush(): Promise<void> {
    const spans = buffer.splice(0, buffer.length);
    await exportSpans(spans);
  }

  const logger: TelemetryLogger = {
    info: (message, fields) => emit("info", message, fields),
    warn: (message, fields) => emit("warn", message, fields),
    error: (message, fields) => emit("error", message, fields),
  };

  function emit(level: string, message: string, fields?: Record<string, unknown>): void {
    const record = redactTelemetryValue({
      timestamp: new Date().toISOString(),
      level,
      message: redactString(message),
      service: serviceName,
      trace_id: activeSpan?.context.traceId ?? null,
      span_id: activeSpan?.context.spanId ?? null,
      ...(fields ?? {}),
    }) as Record<string, unknown>;
    try {
      sink(JSON.stringify(record));
    } catch {
      // Logging must never crash the host process.
    }
  }

  function startSpan(name: string, attributes: Record<string, unknown> = {}): TelemetrySpan {
    const sampled = enabled && Math.random() < sampleRatio;
    const context: SpanContext = {
      traceId: activeSpan?.context.traceId ?? randomHex(16),
      spanId: randomHex(8),
      sampled,
    };
    const startedAt = Date.now();
    const spanAttributes: Record<string, unknown> = { ...(redactTelemetryValue(attributes) as Record<string, unknown>) };
    let ended = false;
    const previous = activeSpan;
    const span: TelemetrySpan = {
      name,
      context,
      setAttribute(key, value) {
        spanAttributes[key] = SENSITIVE_KEY_PATTERN.test(key) ? REDACTED : redactTelemetryValue(value);
      },
      end() {
        if (ended) return;
        ended = true;
        if (activeSpan === span) activeSpan = previous;
        if (sampled && !stopped) {
          buffer.push({
            name,
            traceId: context.traceId,
            spanId: context.spanId,
            startTimeUnixNano: String(BigInt(startedAt) * 1_000_000n),
            endTimeUnixNano: String(BigInt(Date.now()) * 1_000_000n),
            attributes: spanAttributes,
          });
          if (buffer.length >= 64) void flush();
        }
      },
    };
    activeSpan = span;
    return span;
  }

  const handle: TelemetryHandle = {
    logger,
    serviceName,
    enabled,
    startSpan,
    async withSpan(name, fn) {
      const span = startSpan(name);
      try {
        return await fn(span);
      } catch (error) {
        span.setAttribute("error", true);
        span.setAttribute("error.message", error instanceof Error ? error.message : String(error));
        throw error;
      } finally {
        span.end();
      }
    },
    flush,
    async shutdown() {
      if (stopped) return;
      stopped = true;
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([
          flush(),
          new Promise<void>((resolve) => {
            timer = setTimeout(resolve, Math.max(0, shutdownTimeoutMs));
          }),
        ]);
      } catch {
        // Shutdown flushing is best-effort and bounded.
      } finally {
        if (timer !== undefined) clearTimeout(timer);
      }
    },
  };
  return handle;
}

/** Flush and stop a telemetry handle with a bounded timeout. Never rejects. */
export async function shutdownTelemetry(
  handle: TelemetryHandle | undefined,
  timeoutMs?: number,
): Promise<void> {
  if (handle === undefined) return;
  if (timeoutMs === undefined) {
    await handle.shutdown();
    return;
  }
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    await Promise.race([
      handle.shutdown(),
      new Promise<void>((resolve) => {
        timer = setTimeout(resolve, Math.max(0, timeoutMs));
      }),
    ]);
  } catch {
    // Best-effort.
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}
