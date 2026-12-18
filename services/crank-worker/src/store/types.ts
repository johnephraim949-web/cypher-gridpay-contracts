import type { CrankTask, CrankTaskInput, ExecutionOutcome } from "../types.js";

export type CircuitStateValue = "closed" | "open" | "half_open";

export interface CircuitState {
  subscriptionId: string;
  state: CircuitStateValue;
  failures: number;
  nextProbeAt: Date;
  lastError?: string;
}

export interface ScheduleStore {
  initialize(): Promise<void>;
  enqueue(input: CrankTaskInput): Promise<void>;
  findDue(now: Date, lookaheadMs: number, limit: number): Promise<CrankTask[]>;
  countDue(now: Date, lookaheadMs: number): Promise<number>;
  acquireLock(key: string, owner: string, now: Date, ttlMs: number): Promise<boolean>;
  releaseLock(key: string, owner: string): Promise<void>;
  /**
   * Extend the lease on a claimed task, but only if it is still owned by
   * `workerId` (optimistic ownership check). Returns `true` when the lease was
   * extended, `false` when ownership was lost (e.g. GC pause, network
   * partition, or the task was reclaimed by another replica).
   */
  renewLease(taskId: string, workerId: string, extendMs: number): Promise<boolean>;
  recordOutcome(task: CrankTask, outcome: ExecutionOutcome, now: Date): Promise<void>;
  getCircuit(subscriptionId: string): Promise<CircuitState | undefined>;
  saveCircuit(state: CircuitState): Promise<void>;
  close(): Promise<void>;
}