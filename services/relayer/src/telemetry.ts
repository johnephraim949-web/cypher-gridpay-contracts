import type { Logger, RelayerConfig } from "./types.js";

export interface TelemetryHandle {
  logger: Logger;
  shutdown(): Promise<void>;
}

export function initTelemetry(_config: RelayerConfig): TelemetryHandle | undefined {
  return undefined;
}
