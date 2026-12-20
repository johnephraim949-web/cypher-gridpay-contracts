import { FeeBumpTransaction, Transaction, TransactionBuilder } from "@stellar/stellar-sdk";
import { parseSponsorRequest } from "./config.js";
import { ChannelPool } from "./channelPool.js";
import {
  ConfirmationError,
  PolicyViolationError,
  RelayerError,
  SafetyHaltError,
  SubmissionError,
} from "./errors.js";
import { consumeReservations, PolicyEngine, releaseReservations } from "./policyEngine.js";
import type {
  AlertSink,
  Logger,
  RelayerConfig,
  SorobanRpc,
  SponsorResult,
  SponsorshipRecord,
  SponsorSigner,
  SponsorshipLedger,
} from "./types.js";

interface PendingReconciliation {
  hash: string;
  reservations: import("./types.js").QuotaReservation[];
  record: SponsorshipRecord;
  expiresAtMs?: number;
}

export type BuildFeeBump = (
  inner: Transaction,
  feeSource: string,
  baseFee: string,
  networkPassphrase: string,
) => FeeBumpTransaction;

export interface RelayerDeps {
  config: RelayerConfig;
  policy: PolicyEngine;
  pool: ChannelPool;
  rpc: SorobanRpc;
  signer: SponsorSigner;
  ledger: SponsorshipLedger;
  alerts: AlertSink;
  logger: Logger;
  buildFeeBump?: BuildFeeBump;
  sleep?: (milliseconds: number) => Promise<void>;
}

export function isBadSequence(errorResult: unknown, status: string): boolean {
  if (status === "tx_bad_seq") return true;
  if (typeof errorResult === "string") return errorResult.includes("tx_bad_seq");
  return JSON.stringify(errorResult ?? "").includes("tx_bad_seq");
}

export class RelayerService {
  private readonly buildBump: BuildFeeBump;
  private readonly sleep: (milliseconds: number) => Promise<void>;
  private readonly pendingReconciliations = new Map<string, PendingReconciliation>();
  private readonly reconciliationJobs = new Map<string, Promise<void>>();
  private readonly reconciledHashes = new Map<string, "SUCCESS" | "FAILED" | "EXPIRED">();
  private readonly settlementLocks = new Set<string>();

  constructor(private readonly deps: RelayerDeps) {
    this.buildBump = deps.buildFeeBump ?? ((inner, feeSource, baseFee, passphrase) =>
      TransactionBuilder.buildFeeBumpTransaction(feeSource, baseFee, inner, passphrase));
    this.sleep = deps.sleep ?? ((ms) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  }

  private createFeeBump(inner: Transaction, feeSource: string): FeeBumpTransaction {
    const bump = this.buildBump(
      inner,
      feeSource,
      String(this.deps.config.feeBumpBaseFeeStroops),
      this.deps.config.networkPassphrase,
    );
    const totalFee = Number(bump.fee);
    if (!Number.isSafeInteger(totalFee) || totalFee > this.deps.config.maxSponsoredStroops) {
      throw new PolicyViolationError("EXCESSIVE_FEE", "Fee-bump total exceeds MAX_SPONSORED_STROOPS", {
        fee: totalFee,
        maximum: this.deps.config.maxSponsoredStroops,
      });
    }
    return bump;
  }

  private async confirm(hash: string): Promise<"SUCCESS" | "FAILED" | "TIMEOUT"> {
    const deadline = Date.now() + this.deps.config.confirmationTimeoutMs;
    for (;;) {
      const result = await this.deps.rpc.getTransaction(hash);
      if (result.status === "SUCCESS") return "SUCCESS";
      if (result.status === "FAILED") return "FAILED";
      if (Date.now() >= deadline) return "TIMEOUT";
      await this.sleep(this.deps.config.pollIntervalMs);
    }
  }

  private finiteTimebound(transaction: Transaction): number | undefined {
    const timed = transaction as unknown as {
      timeBounds?: unknown;
      _timeBounds?: { minTime: string | number; maxTime: string | number } | null;
    };
    const candidate = timed.timeBounds;
    const bounds = typeof candidate === "function"
      ? (candidate as () => { minTime: string | number; maxTime: string | number } | null)()
      : (candidate as { minTime: string | number; maxTime: string | number } | null | undefined)
        ?? timed._timeBounds
        ?? null;
    if (bounds === null) return undefined;
    const maxTime = Number(bounds.maxTime);
    if (!Number.isSafeInteger(maxTime) || maxTime <= 0) return undefined;
    return maxTime * 1000;
  }

  private async markPending(
    hash: string,
    reservations: import("./types.js").QuotaReservation[],
    record: SponsorshipRecord,
    expiresAtMs?: number,
  ): Promise<void> {
    if (this.reconciledHashes.has(hash)) return;
    if (!this.pendingReconciliations.has(hash)) {
      this.pendingReconciliations.set(hash, { hash, reservations, record, expiresAtMs });
      await Promise.all(reservations.map(async (reservation) => {
        if (reservation.markPendingReconciliation !== undefined) {
          await reservation.markPendingReconciliation(hash);
        }
      }));
    }
  }

  private enqueueReconciliation(hash: string): void {
    if (this.reconciliationJobs.has(hash) || this.reconciledHashes.has(hash)) return;
    const job = this.pollReconciliation(hash);
    this.reconciliationJobs.set(hash, job);
    void job.finally(() => {
      this.reconciliationJobs.delete(hash);
    });
  }

  private async expirePending(hash: string): Promise<void> {
    if (this.reconciledHashes.has(hash) || this.settlementLocks.has(hash)) return;
    this.settlementLocks.add(hash);
    try {
      if (this.reconciledHashes.has(hash)) return;
      const pending = this.pendingReconciliations.get(hash);
      if (pending !== undefined) {
        await Promise.all(pending.reservations.map(async (reservation) => {
          if (reservation.expire !== undefined) {
            await reservation.expire(hash);
          } else {
            await reservation.release();
          }
        }));
      }
      this.pendingReconciliations.delete(hash);
      this.reconciledHashes.set(hash, "EXPIRED");
    } finally {
      this.settlementLocks.delete(hash);
    }
  }

  private async settleOnLedger(
    hash: string,
    status: "SUCCESS" | "FAILED",
  ): Promise<void> {
    if (this.reconciledHashes.has(hash) || this.settlementLocks.has(hash)) return;
    this.settlementLocks.add(hash);
    try {
      if (this.reconciledHashes.has(hash)) return;
      const pending = this.pendingReconciliations.get(hash);
      if (pending !== undefined) {
        await this.deps.ledger.record(pending.record);
        await consumeReservations(pending.reservations);
      }
      this.pendingReconciliations.delete(hash);
      this.reconciledHashes.set(hash, status);
    } finally {
      this.settlementLocks.delete(hash);
    }
  }

  private async pollReconciliation(hash: string): Promise<void> {
    for (;;) {
      if (this.reconciledHashes.has(hash)) return;
      const pending = this.pendingReconciliations.get(hash);
      if (pending === undefined) return;
      try {
        const result = await this.deps.rpc.getTransaction(hash);
        if (result.status === "SUCCESS") {
          await this.settleOnLedger(hash, "SUCCESS");
          this.deps.logger.info("ambiguous sponsorship reconciled", { hash, status: "SUCCESS" });
          return;
        }
        if (result.status === "FAILED") {
          await this.settleOnLedger(hash, "FAILED");
          this.deps.logger.warn("ambiguous sponsorship reconciled", { hash, status: "FAILED" });
          return;
        }
        if (result.status === "EXPIRED") {
          await this.expirePending(hash);
          this.deps.logger.info("ambiguous sponsorship expired", { hash });
          return;
        }
      } catch (error) {
        this.deps.logger.warn("reconciliation poll failed", { hash, error: String(error) });
      }
      if (pending.expiresAtMs !== undefined && Date.now() >= pending.expiresAtMs) {
        await this.expirePending(hash);
        this.deps.logger.info("sponsorship transaction proved expired", { hash });
        return;
      }
      await this.sleep(this.deps.config.pollIntervalMs);
    }
  }

  public async reconcile(hash: string): Promise<"SUCCESS" | "FAILED" | "EXPIRED" | "PENDING"> {
    const settled = this.reconciledHashes.get(hash);
    if (settled !== undefined) return settled;
    const pending = this.pendingReconciliations.get(hash);
    if (pending === undefined) return "PENDING";

    try {
      const result = await this.deps.rpc.getTransaction(hash);
      if (result.status === "SUCCESS") {
        await this.settleOnLedger(hash, "SUCCESS");
        return "SUCCESS";
      }
      if (result.status === "FAILED") {
        await this.settleOnLedger(hash, "FAILED");
        return "FAILED";
      }
      if (result.status === "EXPIRED") {
        await this.expirePending(hash);
        return "EXPIRED";
      }
    } catch (error) {
      this.deps.logger.warn("reconciliation check failed", { hash, error: String(error) });
    }
    if (pending.expiresAtMs !== undefined && Date.now() >= pending.expiresAtMs) {
      await this.expirePending(hash);
      return "EXPIRED";
    }
    return "PENDING";
  }

  public reconcileTransaction(hash: string): Promise<"SUCCESS" | "FAILED" | "EXPIRED" | "PENDING"> {
    return this.reconcile(hash);
  }

  async sponsor(payload: unknown): Promise<SponsorResult> {
    const request = parseSponsorRequest(payload, this.deps.config.maxXdrChars);
    const decision = await this.deps.policy.evaluate(request);
    const lease = await this.deps.pool.acquire();
    let quotasCommitted = false;
    let submissionHash: string | undefined;
    let bumpFeeStroops = 0;

    try {
      const account = await this.deps.rpc.getAccount(lease.accountId);
      this.deps.pool.setSequence(lease.accountId, account.sequence);
      if (account.nativeBalanceStroops < this.deps.config.safetyFloorStroops) {
        await this.deps.alerts.alert("Relayer balance below safety floor; sponsorship halted", {
          accountId: lease.accountId,
          nativeBalanceStroops: account.nativeBalanceStroops,
          safetyFloorStroops: this.deps.config.safetyFloorStroops,
        });
        throw new SafetyHaltError("Relayer account balance is below the configured safety floor", {
          accountId: lease.accountId,
        });
      }

      let bump = this.createFeeBump(decision.transaction, lease.accountId);
      bumpFeeStroops = Number(bump.fee);
      let signed = await this.deps.signer.sign(bump);
      let submission = await this.deps.rpc.sendTransaction(signed);

      if (isBadSequence(submission.errorResult, submission.status)) {
        await this.deps.pool.refresh(lease.accountId, "tx_bad_seq");
        bump = this.createFeeBump(decision.transaction, lease.accountId);
        bumpFeeStroops = Number(bump.fee);
        signed = await this.deps.signer.sign(bump);
        submission = await this.deps.rpc.sendTransaction(signed);
        if (isBadSequence(submission.errorResult, submission.status)) {
          throw new SubmissionError("BAD_SEQUENCE", "Fee-bump submission hit tx_bad_seq after a retry", {
            hash: submission.hash,
          });
        }
      }

      if (submission.status !== "PENDING" || submission.hash === undefined) {
        throw new SubmissionError("SUBMISSION_FAILED", "Soroban RPC did not accept the fee-bump transaction", {
          status: submission.status,
          errorResult: submission.errorResult,
        });
      }
      submissionHash = submission.hash;

      const confirmation = await this.confirm(submission.hash);
      if (confirmation === "FAILED") {
        const feeStroops = Number(bump.fee);
        const innerFeeStroops = Number(decision.transaction.fee);
        const record: SponsorshipRecord = {
          timestamp: new Date().toISOString(),
          hash: submission.hash,
          innerHash: Buffer.from(decision.transaction.hash()).toString("hex"),
          customer: decision.customer,
          ...(request.merchantId === undefined ? {} : { merchant: request.merchantId }),
          contractIds: decision.contractIds,
          entrypoints: decision.entrypoints,
          feeStroops,
          innerFeeStroops,
          incrementalStroops: feeStroops - innerFeeStroops,
          channelAccount: lease.accountId,
        };
        await this.deps.ledger.record(record);
        await consumeReservations(decision.reservations);
        quotasCommitted = true;
        this.reconciledHashes.set(submission.hash, "FAILED");
        throw new ConfirmationError("ON_LEDGER_FAILURE", "Sponsored transaction failed on-ledger", {
          hash: submission.hash,
        });
      }
      if (confirmation === "TIMEOUT") {
        const feeStroops = Number(bump.fee);
        const innerFeeStroops = Number(decision.transaction.fee);
        const record: SponsorshipRecord = {
          timestamp: new Date().toISOString(),
          hash: submission.hash,
          innerHash: Buffer.from(decision.transaction.hash()).toString("hex"),
          customer: decision.customer,
          ...(request.merchantId === undefined ? {} : { merchant: request.merchantId }),
          contractIds: decision.contractIds,
          entrypoints: decision.entrypoints,
          feeStroops,
          innerFeeStroops,
          incrementalStroops: feeStroops - innerFeeStroops,
          channelAccount: lease.accountId,
        };
        await this.markPending(
          submission.hash,
          decision.reservations,
          record,
          this.finiteTimebound(decision.transaction),
        );
        this.enqueueReconciliation(submission.hash);
        throw new ConfirmationError("CONFIRMATION_TIMEOUT", "Timed out waiting for sponsored transaction", {
          hash: submission.hash,
        });
      }

      const feeStroops = Number(bump.fee);
      const innerFeeStroops = Number(decision.transaction.fee);
      const record = {
        timestamp: new Date().toISOString(),
        hash: submission.hash,
        innerHash: Buffer.from(decision.transaction.hash()).toString("hex"),
        customer: decision.customer,
        ...(request.merchantId === undefined ? {} : { merchant: request.merchantId }),
        contractIds: decision.contractIds,
        entrypoints: decision.entrypoints,
        feeStroops,
        innerFeeStroops,
        incrementalStroops: feeStroops - innerFeeStroops,
        channelAccount: lease.accountId,
      };
      await this.deps.ledger.record(record);
      await consumeReservations(decision.reservations);
      quotasCommitted = true;
      lease.succeed();
      this.deps.logger.info("sponsorship confirmed", record);

      return {
        hash: record.hash,
        innerHash: record.innerHash,
        feeStroops,
        innerFeeStroops,
        incrementalStroops: record.incrementalStroops,
        channelAccount: lease.accountId,
        contractIds: decision.contractIds,
        entrypoints: decision.entrypoints,
      };
    } catch (error) {
      if (!quotasCommitted) {
        if (submissionHash !== undefined) {
          if (!this.pendingReconciliations.has(submissionHash)) {
            const timeoutError = error instanceof ConfirmationError
              && error.code === "CONFIRMATION_TIMEOUT";
            if (timeoutError) {
              // Timeout handling above has already created the reconciliation entry.
            } else {
              const feeStroops = bumpFeeStroops;
              const innerFeeStroops = Number(decision.transaction.fee);
              const record: SponsorshipRecord = {
                timestamp: new Date().toISOString(),
                hash: submissionHash,
                innerHash: Buffer.from(decision.transaction.hash()).toString("hex"),
                customer: decision.customer,
                ...(request.merchantId === undefined ? {} : { merchant: request.merchantId }),
                contractIds: decision.contractIds,
                entrypoints: decision.entrypoints,
                feeStroops,
                innerFeeStroops,
                incrementalStroops: feeStroops - innerFeeStroops,
                channelAccount: lease.accountId,
              };
              await this.markPending(
                submissionHash,
                decision.reservations,
                record,
                this.finiteTimebound(decision.transaction),
              );
              this.enqueueReconciliation(submissionHash);
            }
          }
        } else {
          await releaseReservations(decision.reservations);
        }
      }
      lease.fail(error instanceof RelayerError ? error.code : "INTERNAL_ERROR");
      this.deps.logger.error("sponsorship rejected", {
        error: String(error),
        contractIds: decision.contractIds,
        entrypoints: decision.entrypoints,
      });
      throw error;
    }
  }
}
