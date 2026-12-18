import { createHash, createHmac, timingSafeEqual } from "node:crypto";
import type { IncomingMessage } from "node:http";
import { RelayerError } from "./errors.js";

export const SPONSOR_SCOPE = "relayer:sponsor";

/** A merchant API key, stored only as its SHA-256 hex digest. */
export interface ApiKeyCredential {
  merchantId: string;
  /** Lowercase hex SHA-256 of the raw API key. Raw keys are never stored. */
  keyHash: string;
  scopes: string[];
}

export interface AuthConfig {
  apiKeys: ApiKeyCredential[];
  /** HS256 secret for signed JWTs carrying a `relayer:sponsor` scope. */
  jwtSecret?: string;
  /** Explicit local-dev opt-out; never enable in production. */
  allowUnauthenticated?: boolean;
}

export interface AuthContext {
  merchantId: string;
  scopes: string[];
  method: "api-key" | "jwt";
}

export class UnauthorizedError extends RelayerError {
  constructor(message = "Missing or invalid credentials") {
    super("UNAUTHORIZED", message, 401);
  }
}

export class ForbiddenError extends RelayerError {
  constructor(message = "Credentials do not grant the required scope") {
    super("FORBIDDEN", message, 403);
  }
}

export function hashApiKey(rawKey: string): string {
  return createHash("sha256").update(rawKey, "utf8").digest("hex");
}

function digestEquals(aHex: string, bHex: string): boolean {
  const a = Buffer.from(aHex, "hex");
  const b = Buffer.from(bHex, "hex");
  if (a.length !== b.length || a.length === 0) return false;
  return timingSafeEqual(a, b);
}

function headerValue(request: IncomingMessage, name: string): string | undefined {
  const value = request.headers[name];
  if (Array.isArray(value)) return value[0];
  return value;
}

function authenticateApiKey(rawKey: string, config: AuthConfig): AuthContext | undefined {
  const presented = hashApiKey(rawKey);
  let match: ApiKeyCredential | undefined;
  // Compare against every configured digest with a constant-time comparison
  // and do not exit early, so timing does not reveal which merchant matched.
  for (const credential of config.apiKeys) {
    if (digestEquals(presented, credential.keyHash.toLowerCase())) {
      match = credential;
    }
  }
  if (match === undefined) return undefined;
  return { merchantId: match.merchantId, scopes: [...match.scopes], method: "api-key" };
}

function base64UrlDecode(segment: string): Buffer {
  return Buffer.from(segment.replace(/-/g, "+").replace(/_/g, "/"), "base64");
}

function parseJwtSegment(segment: string): Record<string, unknown> {
  const parsed: unknown = JSON.parse(base64UrlDecode(segment).toString("utf8"));
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new UnauthorizedError("Invalid bearer token");
  }
  return parsed as Record<string, unknown>;
}

function authenticateJwt(token: string, secret: string, nowSeconds: number): AuthContext {
  const segments = token.split(".");
  if (segments.length !== 3) throw new UnauthorizedError("Invalid bearer token");
  const [headerSegment, payloadSegment, signatureSegment] = segments as [string, string, string];
  let header: Record<string, unknown>;
  let payload: Record<string, unknown>;
  try {
    header = parseJwtSegment(headerSegment);
    payload = parseJwtSegment(payloadSegment);
  } catch (error) {
    if (error instanceof UnauthorizedError) throw error;
    throw new UnauthorizedError("Invalid bearer token");
  }
  if (header.alg !== "HS256") throw new UnauthorizedError("Invalid bearer token");
  const expected = createHmac("sha256", secret)
    .update(`${headerSegment}.${payloadSegment}`)
    .digest();
  const presented = base64UrlDecode(signatureSegment);
  if (presented.length !== expected.length || !timingSafeEqual(presented, expected)) {
    throw new UnauthorizedError("Invalid bearer token");
  }
  const exp = payload.exp;
  if (typeof exp !== "number" || exp <= nowSeconds) {
    throw new UnauthorizedError("Bearer token is expired");
  }
  const nbf = payload.nbf;
  if (typeof nbf === "number" && nbf > nowSeconds) {
    throw new UnauthorizedError("Bearer token is not yet valid");
  }
  const merchantId = payload.merchantId ?? payload.sub;
  if (typeof merchantId !== "string" || merchantId.trim() === "") {
    throw new UnauthorizedError("Bearer token has no merchant identity");
  }
  const rawScope = payload.scope ?? payload.scp;
  const scopes = Array.isArray(rawScope)
    ? rawScope.filter((entry): entry is string => typeof entry === "string")
    : typeof rawScope === "string"
      ? rawScope.split(/\s+/).filter((entry) => entry.length > 0)
      : [];
  return { merchantId: merchantId.trim(), scopes, method: "jwt" };
}

/**
 * Authenticate a sponsor request from `x-api-key` or a Bearer JWT and
 * require the `relayer:sponsor` scope. Throws 401 for missing/invalid
 * credentials and 403 for valid credentials without the scope. Raw
 * credentials are never included in errors or logs.
 */
export function authenticateRequest(
  request: IncomingMessage,
  config: AuthConfig,
  nowSeconds: number = Math.floor(Date.now() / 1000),
): AuthContext {
  const apiKey = headerValue(request, "x-api-key")?.trim();
  const authorization = headerValue(request, "authorization")?.trim();
  let context: AuthContext | undefined;
  if (apiKey !== undefined && apiKey !== "") {
    context = authenticateApiKey(apiKey, config);
    if (context === undefined) throw new UnauthorizedError();
  } else if (authorization !== undefined && /^Bearer\s+/i.test(authorization)) {
    if (config.jwtSecret === undefined || config.jwtSecret === "") {
      throw new UnauthorizedError();
    }
    context = authenticateJwt(authorization.replace(/^Bearer\s+/i, ""), config.jwtSecret, nowSeconds);
  }
  if (context === undefined) throw new UnauthorizedError();
  if (!context.scopes.includes(SPONSOR_SCOPE)) {
    throw new ForbiddenError(`Credentials do not grant the ${SPONSOR_SCOPE} scope`);
  }
  return context;
}

export function hasConfiguredCredentials(config: AuthConfig): boolean {
  return config.apiKeys.length > 0 || (config.jwtSecret !== undefined && config.jwtSecret !== "");
}
