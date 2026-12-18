# @cypher-gridpay/telemetry

Shared telemetry for the Cypher GridPay backend services (`services/relayer`,
`services/crank-worker`): W3C `traceparent` propagation, span creation,
OTLP/HTTP JSON trace export, structured JSON logging with `trace_id`/`span_id`
correlation, and redaction of Authorization / `x-api-key` values, bearer
tokens and Stellar secret seeds.

When `OTEL_EXPORTER_OTLP_ENDPOINT` is unset (or `enabled: false`) the exporter
is a graceful no-op: logging and local span creation still work, nothing is
sent, and exporter failures never crash the host process. `shutdownTelemetry`
flushes buffered spans with a bounded timeout.

The services currently carry a synced service-local copy at
`src/telemetry.ts` because they are installed standalone with their own
lockfiles; CI fast-lint verifies the copies match this package's source.
