import { createServer as createHttpServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { InMemoryQuotaStore, RedisQuotaStore } from "./quotaStore.js";
import { ChannelPool } from "./channelPool.js";
import { authenticateRequest, type AuthConfig, type AuthContext } from "./auth.js";
import { loadConfig } from "./config.js";
import { BadRequestError, RelayerError } from "./errors.js";
import { ConsoleLogger, JsonlSponsorshipLedger, LoggingAlertSink, WebhookAlertSink } from "./observability.js";
import { PolicyEngine } from "./policyEngine.js";
import { RelayerService } from "./relayer.js";
import { HttpSorobanRpc } from "./rpc.js";
import { RemoteKmsSigner } from "./signer.js";
import { initTelemetry, type TelemetryHandle } from "./telemetry.js";
import type { AlertSink, Logger, RelayerConfig, SponsorResult, SponsorshipLedger } from "./types.js";

class PayloadTooLargeError extends RelayerError {
  constructor() {
    super("INVALID_REQUEST", "Request body exceeds the configured size limit", 413);
  }
}

export interface ServerDeps {
  relayer: { sponsor(payload: unknown, auth?: AuthContext): Promise<SponsorResult> };
  logger: Logger;
  maxBodyBytes: number;
  /** Required unless `allowUnauthenticated` is explicitly set (local dev). */
  auth?: AuthConfig;
  allowUnauthenticated?: boolean;
  corsOrigins?: string[];
  requestTimeoutMs?: number;
  headersTimeoutMs?: number;
}

export const DEFAULT_MAX_BODY_BYTES = 65_536;

const SECURITY_HEADERS: Record<string, string> = {
  "x-content-type-options": "nosniff",
  "cache-control": "no-store",
  "x-frame-options": "DENY",
  "referrer-policy": "no-referrer",
};

async function readBody(request: IncomingMessage, maxBodyBytes: number): Promise<unknown> {
  const chunks: Buffer[] = [];
  let length = 0;
  for await (const chunk of request) {
    const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk as string);
    length += buffer.length;
    if (length > maxBodyBytes) throw new PayloadTooLargeError();
    chunks.push(buffer);
  }
  if (length === 0) throw new BadRequestError("INVALID_REQUEST", "Request body is empty");
  try {
    return JSON.parse(Buffer.concat(chunks).toString("utf8")) as unknown;
  } catch {
    throw new BadRequestError("INVALID_REQUEST", "Request body is not valid JSON");
  }
}

function extractCorrelation(request: IncomingMessage): Record<string, string> {
  const correlation: Record<string, string> = {};
  const traceparent = request.headers["traceparent"];
  if (typeof traceparent === "string") {
    const parts = traceparent.split("-");
    if (parts.length >= 3 && parts[1] !== undefined && parts[2] !== undefined) {
      correlation["trace_id"] = parts[1];
      correlation["span_id"] = parts[2];
    }
  }
  const requestId = request.headers["x-request-id"];
  if (typeof requestId === "string") correlation["request_id"] = requestId;
  return correlation;
}

function sendJson(
  response: ServerResponse,
  status: number,
  body: unknown,
  extraHeaders: Record<string, string> = {},
): void {
  const payload = JSON.stringify(body);
  response.writeHead(status, {
    ...SECURITY_HEADERS,
    ...extraHeaders,
    "content-type": "application/json; charset=utf-8",
    "content-length": Buffer.byteLength(payload),
  });
  response.end(payload);
}

function corsHeaders(request: IncomingMessage, allowedOrigins: string[]): Record<string, string> {
  const origin = request.headers.origin;
  if (typeof origin !== "string" || !allowedOrigins.includes(origin)) return {};
  return {
    "access-control-allow-origin": origin,
    "access-control-allow-methods": "POST, OPTIONS",
    "access-control-allow-headers": "content-type, x-api-key, authorization, x-request-id, traceparent",
    "access-control-max-age": "600",
    vary: "Origin",
  };
}

export function createServer(deps: ServerDeps): Server {
  const corsOrigins = deps.corsOrigins ?? [];
  const server = createHttpServer((request, response) => {
    const path = (request.url ?? "").split("?")[0];
    const cors = corsHeaders(request, corsOrigins);
    if (request.method === "OPTIONS") {
      if (Object.keys(cors).length === 0) {
        sendJson(response, 403, { error: { code: "FORBIDDEN", message: "Origin is not allowlisted" } });
        return;
      }
      response.writeHead(204, { ...SECURITY_HEADERS, ...cors });
      response.end();
      return;
    }
    if (request.method === "GET" && path === "/healthz") {
      sendJson(response, 200, { status: "ok" }, cors);
      return;
    }
    if (path !== "/v1/relayer/sponsor") {
      sendJson(response, 404, { error: { code: "NOT_FOUND", message: "Unknown endpoint" } }, cors);
      return;
    }
    if (request.method !== "POST") {
      response.writeHead(405, { ...SECURITY_HEADERS, ...cors, allow: "POST" });
      response.end();
      return;
    }
    void (async () => {
      const correlation = extractCorrelation(request);
      try {
        let auth: AuthContext | undefined;
        if (deps.auth !== undefined && deps.auth.allowUnauthenticated !== true) {
          auth = authenticateRequest(request, deps.auth);
        } else if (deps.allowUnauthenticated !== true && deps.auth?.allowUnauthenticated !== true) {
          // Secure by default: a server built without credentials rejects
          // sponsor requests instead of silently serving them unauthenticated.
          auth = authenticateRequest(request, deps.auth ?? { apiKeys: [] });
        }
        const payload = await readBody(request, deps.maxBodyBytes);
        const result = await deps.relayer.sponsor(payload, auth);
        sendJson(response, 200, result, cors);
      } catch (error) {
        if (error instanceof RelayerError) {
          deps.logger.warn("relayer request rejected", {
            ...correlation,
            code: error.code,
            status: error.httpStatus,
          });
          sendJson(
            response,
            error.httpStatus,
            { error: { code: error.code, message: error.message, details: error.details } },
            {
              ...cors,
              ...(error.httpStatus === 401 ? { "www-authenticate": 'Bearer realm="relayer", ApiKey' } : {}),
            },
          );
          return;
        }
        deps.logger.error("unhandled relayer failure", { ...correlation, error: String(error) });
        sendJson(response, 500, { error: { code: "INTERNAL_ERROR", message: "Internal relayer error" } }, cors);
      }
    })();
  });
  server.requestTimeout = deps.requestTimeoutMs ?? 30_000;
  server.headersTimeout = Math.min(deps.headersTimeoutMs ?? 10_000, server.requestTimeout);
  server.timeout = server.requestTimeout;
  return server;
}

export function buildRelayer(config: RelayerConfig, logger: Logger = new ConsoleLogger()): RelayerService {
  const quotaStore = config.redisUrl
    ? new RedisQuotaStore(
      config.redisUrl,
      { customer: config.customerDailyLimit, merchant: config.merchantDailyLimit },
      config.redisKeyPrefix,
    )
    : new InMemoryQuotaStore(
      { customer: config.customerDailyLimit, merchant: config.merchantDailyLimit },
      config.redisKeyPrefix,
    );
  if (config.redisUrl === undefined) {
    logger.warn("REDIS_URL is not set; daily quotas are process-local and must not be used in production");
  }
  const alerts: AlertSink = config.alertWebhookUrl
    ? new WebhookAlertSink(config.alertWebhookUrl)
    : new LoggingAlertSink(logger);
  const ledger: SponsorshipLedger = new JsonlSponsorshipLedger(config.accountingLogPath);
  const pool = new ChannelPool(config.channels, {
    acquireTimeoutMs: config.acquireTimeoutMs,
    rpc: new HttpSorobanRpc(config.rpcUrl),
    logger,
  });
  const policy = new PolicyEngine({
    config,
    quotaStore,
    rpc: new HttpSorobanRpc(config.rpcUrl),
  });
  return new RelayerService({
    config,
    policy,
    pool,
    rpc: new HttpSorobanRpc(config.rpcUrl),
    signer: new RemoteKmsSigner({
      url: config.kmsSignUrl,
      keys: config.kmsKeys,
      timeoutMs: config.kmsTimeoutMs,
      headers: config.kmsHeaders,
    }),
    ledger,
    alerts,
    logger,
  });
}

export function main(): void {
  const config = loadConfig();
  let telemetry: TelemetryHandle | undefined;
  try {
    telemetry = initTelemetry(config);
  } catch (error) {
    // Tracing must never prevent the relayer from starting.
    process.stderr.write(`telemetry initialization failed: ${String(error)}\n`);
  }
  const logger = telemetry?.logger ?? new ConsoleLogger();
  const server = createServer({
    relayer: buildRelayer(config, logger),
    logger,
    maxBodyBytes: config.maxBodyBytes,
    auth: config.auth,
    corsOrigins: config.corsOrigins,
    requestTimeoutMs: config.requestTimeoutMs,
    headersTimeoutMs: config.headersTimeoutMs,
  });
  server.listen(config.port, () => {
    logger.info("relayer listening", { port: config.port, channels: config.channels.length });
  });
  for (const signal of ["SIGINT", "SIGTERM"] as const) {
    process.on(signal, () => {
      server.close(() => {
        void (async () => {
          try {
            await telemetry?.shutdown();
          } catch (error) {
            process.stderr.write(`telemetry shutdown failed: ${String(error)}\n`);
          } finally {
            process.exit(0);
          }
        })();
      });
    });
  }
}

const invokedPath = process.argv[1] === undefined ? "" : resolve(process.argv[1]);
if (invokedPath === resolve(fileURLToPath(import.meta.url))) main();

export type { RelayerConfig };
