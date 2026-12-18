import test from "node:test";
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { createServer } from "../dist/index.js";
import { hashApiKey } from "../dist/auth.js";
import { makeRelayer, silentLogger } from "./helpers.mjs";

const API_KEY = "test-merchant-api-key";
const JWT_SECRET = "test-jwt-secret";

function authConfig() {
  return {
    apiKeys: [
      { merchantId: "merchant-1", keyHash: hashApiKey(API_KEY), scopes: ["relayer:sponsor"] },
      { merchantId: "merchant-2", keyHash: hashApiKey("no-scope-key"), scopes: ["relayer:read"] },
    ],
    jwtSecret: JWT_SECRET,
  };
}

async function withServer(t, relayer, deps = {}) {
  const server = createServer({
    relayer,
    logger: silentLogger(),
    maxBodyBytes: 1024,
    auth: authConfig(),
    corsOrigins: ["https://merchant.example"],
    ...deps,
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => server.close(resolve)));
  return { base: `http://127.0.0.1:${server.address().port}`, server };
}

function sponsor(base, headers = {}, body = { transactionXdr: "xdr" }) {
  return fetch(`${base}/v1/relayer/sponsor`, {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: JSON.stringify(body),
  });
}

function signJwt(payload) {
  const encode = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const header = encode({ alg: "HS256", typ: "JWT" });
  const body = encode(payload);
  const signature = createHmac("sha256", JWT_SECRET).update(`${header}.${body}`).digest("base64url");
  return `${header}.${body}.${signature}`;
}

test("missing or invalid credentials fail with 401", async (t) => {
  const { base } = await withServer(t, {
    async sponsor() { throw new Error("must not be called"); },
  });
  assert.equal((await sponsor(base)).status, 401);
  assert.equal((await sponsor(base, { "x-api-key": "wrong-key" })).status, 401);
  const response = await sponsor(base);
  assert.equal(response.headers.get("x-content-type-options"), "nosniff");
  assert.equal(response.headers.get("cache-control"), "no-store");
  assert.equal(response.headers.get("x-frame-options"), "DENY");
});

test("valid API key binds the authenticated merchant identity", async (t) => {
  let seenAuth;
  const { base } = await withServer(t, {
    async sponsor(payload, auth) {
      seenAuth = auth;
      return { hash: "abc", merchantId: auth.merchantId };
    },
  });
  const response = await sponsor(base, { "x-api-key": API_KEY });
  assert.equal(response.status, 200);
  assert.deepEqual(await response.json(), { hash: "abc", merchantId: "merchant-1" });
  assert.equal(seenAuth.method, "api-key");
});

test("credentials without the sponsor scope fail with 403", async (t) => {
  const { base } = await withServer(t, {
    async sponsor() { throw new Error("must not be called"); },
  });
  assert.equal((await sponsor(base, { "x-api-key": "no-scope-key" })).status, 403);
});

test("signed JWT with relayer:sponsor scope is accepted, expired JWT is not", async (t) => {
  const { base } = await withServer(t, {
    async sponsor(payload, auth) { return { merchantId: auth.merchantId, method: auth.method }; },
  });
  const now = Math.floor(Date.now() / 1000);
  const valid = signJwt({ sub: "merchant-9", scope: "relayer:sponsor", exp: now + 600 });
  const response = await sponsor(base, { authorization: `Bearer ${valid}` });
  assert.equal(response.status, 200);
  assert.deepEqual(await response.json(), { merchantId: "merchant-9", method: "jwt" });

  const expired = signJwt({ sub: "merchant-9", scope: "relayer:sponsor", exp: now - 10 });
  assert.equal((await sponsor(base, { authorization: `Bearer ${expired}` })).status, 401);
});

test("oversized bodies fail with 413 after authentication", async (t) => {
  const { base } = await withServer(t, {
    async sponsor() { return {}; },
  }, { maxBodyBytes: 64 });
  const response = await sponsor(
    base,
    { "x-api-key": API_KEY },
    { transactionXdr: "x".repeat(200) },
  );
  assert.equal(response.status, 413);
});

test("CORS preflight only allows allowlisted origins and timeouts are set", async (t) => {
  const { base, server } = await withServer(t, {
    async sponsor() { return {}; },
  }, { requestTimeoutMs: 12_345, headersTimeoutMs: 5_000 });
  assert.equal(server.requestTimeout, 12_345);
  assert.equal(server.headersTimeout, 5_000);

  const allowed = await fetch(`${base}/v1/relayer/sponsor`, {
    method: "OPTIONS",
    headers: { origin: "https://merchant.example" },
  });
  assert.equal(allowed.status, 204);
  assert.equal(allowed.headers.get("access-control-allow-origin"), "https://merchant.example");

  const denied = await fetch(`${base}/v1/relayer/sponsor`, {
    method: "OPTIONS",
    headers: { origin: "https://evil.example" },
  });
  assert.equal(denied.status, 403);
  assert.equal(denied.headers.get("access-control-allow-origin"), null);
});

test("merchant quota identity cannot be spoofed through the request body", async () => {
  const { service } = makeRelayer();
  await assert.rejects(
    service.sponsor(
      { transactionXdr: "xdr", merchantId: "merchant-2" },
      { merchantId: "merchant-1", scopes: ["relayer:sponsor"], method: "api-key" },
    ),
    (error) => error.httpStatus === 403 && error.code === "FORBIDDEN",
  );
});
