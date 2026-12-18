import test from "node:test";
import assert from "node:assert/strict";
import {
  formatTraceparent,
  initTelemetry,
  parseTraceparent,
  redactTelemetryValue,
  shutdownTelemetry,
} from "../dist/telemetry.js";

const SECRET = "S" + "A".repeat(55);

test("no-op mode when no endpoint is configured", async () => {
  const lines = [];
  const telemetry = initTelemetry({ serviceName: "test-svc", sink: (line) => lines.push(line) });
  assert.equal(telemetry.enabled, false);
  const span = telemetry.startSpan("unit-op");
  assert.match(span.context.traceId, /^[0-9a-f]{32}$/);
  assert.match(span.context.spanId, /^[0-9a-f]{16}$/);
  telemetry.logger.info("hello", { authorization: "Bearer abc123", seed: SECRET });
  span.end();
  await shutdownTelemetry(telemetry, 100);
  assert.equal(lines.length, 1);
  const record = JSON.parse(lines[0]);
  assert.equal(record.service, "test-svc");
  assert.equal(record.trace_id, span.context.traceId);
  assert.equal(record.authorization, "[REDACTED]");
  assert.ok(!lines[0].includes(SECRET));
  assert.ok(!lines[0].includes("abc123"));
});

test("exports spans over OTLP/HTTP and redacts attributes", async () => {
  const requests = [];
  const telemetry = initTelemetry({
    serviceName: "test-svc",
    otlpEndpoint: "http://collector:4318",
    sink: () => {},
    fetchImpl: async (url, init) => {
      requests.push({ url, body: JSON.parse(init.body) });
      return { ok: true };
    },
  });
  assert.equal(telemetry.enabled, true);
  await telemetry.withSpan("sponsor", async (span) => {
    span.setAttribute("x-api-key", "super-secret-key");
    span.setAttribute("note", `seed ${SECRET}`);
  });
  await shutdownTelemetry(telemetry, 1000);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].url, "http://collector:4318/v1/traces");
  const spans = requests[0].body.resourceSpans[0].scopeSpans[0].spans;
  assert.equal(spans.length, 1);
  assert.equal(spans[0].name, "sponsor");
  const serialized = JSON.stringify(requests[0].body);
  assert.ok(!serialized.includes("super-secret-key"));
  assert.ok(!serialized.includes(SECRET));
});

test("exporter failures never throw and shutdown is bounded", async () => {
  const telemetry = initTelemetry({
    serviceName: "test-svc",
    otlpEndpoint: "http://collector:4318",
    shutdownTimeoutMs: 50,
    sink: () => {},
    fetchImpl: async () => { throw new Error("collector down"); },
  });
  telemetry.startSpan("op").end();
  await shutdownTelemetry(telemetry);
});

test("traceparent round-trips and redaction scrubs nested secrets", () => {
  const context = parseTraceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01");
  assert.equal(context.sampled, true);
  assert.equal(
    formatTraceparent(context),
    "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
  );
  assert.equal(parseTraceparent("not-a-traceparent"), undefined);
  const redacted = redactTelemetryValue({ headers: { "x-api-key": "k", ok: "v" } });
  assert.equal(redacted.headers["x-api-key"], "[REDACTED]");
  assert.equal(redacted.headers.ok, "v");
});
