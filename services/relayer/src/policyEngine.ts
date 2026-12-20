import { FeeBumpTransaction, StrKey, Transaction, TransactionBuilder } from "@stellar/stellar-sdk";
import { BadRequestError, PolicyViolationError } from "./errors.js";
import { normalizeContractId } from "./config.js";
import type {
  PolicyDecision,
  QuotaReservation,
  RelayerConfig,
  SorobanRpc,
  SponsorRequest,
  QuotaStore,
} from "./types.js";

interface HostFunctionLike {
  type?: string;
  switch?(): { name: string };
  invokeContract?: (() => {
    contractAddress(): { switch(): { name: string }; contractId(): Buffer };
    functionName(): string;
    args(): unknown[];
  }) | {
    contractAddress: {
      type: string;
      contractId: { value: Uint8Array };
    };
    functionName: { toString(): string };
  };
}

interface InvokeOperationLike {
  type: string;
  func: HostFunctionLike;
}

export interface PolicyEngineDeps {
  rpc: SorobanRpc;
  quotaStore: QuotaStore;
  config: RelayerConfig;
}

export function parseInnerTransaction(xdr: string, networkPassphrase: string): Transaction {
  let parsed: Transaction | FeeBumpTransaction;
  try {
    parsed = TransactionBuilder.fromXDR(xdr, networkPassphrase);
  } catch (error) {
    throw new BadRequestError("INVALID_XDR", "Unable to parse the supplied transaction XDR", {
      reason: String(error),
    });
  }
  if (parsed instanceof FeeBumpTransaction) {
    throw new PolicyViolationError("INNER_FEE_BUMP_REJECTED", "Inner transaction must not be a fee-bump transaction");
  }
  return parsed;
}

export async function releaseReservations(reservations: QuotaReservation[]): Promise<void> {
  for (const reservation of reservations) {
    await reservation.release();
  }
}

export async function consumeReservations(reservations: QuotaReservation[]): Promise<void> {
  for (const reservation of reservations) {
    await reservation.consume();
  }
}

export class PolicyEngine {
  constructor(private readonly deps: PolicyEngineDeps) {}

  async evaluate(request: SponsorRequest): Promise<PolicyDecision> {
    const { config, rpc, quotaStore } = this.deps;
    const transaction = parseInnerTransaction(request.transactionXdr, config.networkPassphrase);
    const operations = transaction.operations ?? [];
    if (operations.length === 0) {
      throw new PolicyViolationError("NO_OPERATIONS", "Inner transaction contains no operations");
    }

    const contractIds: string[] = [];
    const entrypoints: string[] = [];
    for (const operation of operations) {
      const invoke = operation as unknown as InvokeOperationLike;
      if (invoke.type !== "invokeHostFunction") {
        throw new PolicyViolationError("DISALLOWED_OPERATION", "Only InvokeHostFunction operations may be sponsored", {
          type: invoke.type,
        });
      }
      const hostFunctionType = invoke.func?.switch?.()?.name ?? invoke.func?.type;
      if (hostFunctionType !== "hostFunctionTypeInvokeContract") {
        throw new PolicyViolationError(
          "DISALLOWED_HOST_FUNCTION",
          "Only contract invocations may be sponsored",
          { type: hostFunctionType },
        );
      }
      const args = typeof invoke.func.invokeContract === "function"
        ? invoke.func.invokeContract()
        : invoke.func.invokeContract;
      if (args === undefined) {
        throw new PolicyViolationError("DISALLOWED_HOST_FUNCTION", "Only contract invocations may be sponsored");
      }
      const address = typeof (args as { contractAddress?: unknown }).contractAddress === "function"
        ? (args as { contractAddress(): unknown }).contractAddress()
        : (args as { contractAddress: unknown }).contractAddress;
      const addressName = typeof (address as { switch?: unknown }).switch === "function"
        ? (address as { switch(): { name: string } }).switch().name
        : (address as { type?: string }).type;
      if (addressName !== "scAddressTypeContract") {
        throw new PolicyViolationError("UNWHITELISTED_CONTRACT", "Host function target is not a contract address");
      }
      let contractBytes: Uint8Array;
      if (typeof (address as { contractId?: unknown }).contractId === "function") {
        contractBytes = (address as { contractId(): Uint8Array }).contractId();
      } else {
        contractBytes = (address as { contractId: { value: Uint8Array } }).contractId.value;
      }
      const contractId = Buffer.from(contractBytes).toString("hex");
      if (!config.allowedContracts.has(normalizeContractId(contractId))) {
        throw new PolicyViolationError("UNWHITELISTED_CONTRACT", "Contract target is not whitelisted", {
          contractId,
        });
      }
      const entrypoint = typeof (args as { functionName?: unknown }).functionName === "function"
        ? String((args as { functionName(): unknown }).functionName())
        : String((args as { functionName: { toString(): string } }).functionName);
      if (!config.allowedEntrypoints.has(entrypoint)) {
        throw new PolicyViolationError("UNAPPROVED_ENTRYPOINT", "Contract entrypoint is not approved", {
          entrypoint,
        });
      }
      contractIds.push(contractId);
      entrypoints.push(entrypoint);
    }

    const fee = Number(transaction.fee);
    if (!Number.isSafeInteger(fee) || fee < 0) {
      throw new BadRequestError("INVALID_REQUEST", "Inner transaction fee is invalid");
    }
    if (fee > config.maxSponsoredStroops) {
      throw new PolicyViolationError("EXCESSIVE_FEE", "Inner transaction fee exceeds MAX_SPONSORED_STROOPS", {
        fee,
        maximum: config.maxSponsoredStroops,
      });
    }

    const customer = request.customerId ?? transaction.source;
    if (typeof customer !== "string" || !StrKey.isValidEd25519PublicKey(customer)) {
      throw new BadRequestError("INVALID_REQUEST", "Customer identity must be a valid Stellar account address", {
        customer,
      });
    }

    const simulation = await rpc.simulateTransaction(transaction);
    if (simulation.error !== undefined && simulation.error !== "") {
      throw new PolicyViolationError("SIMULATION_FAILED", "Soroban simulation failed", {
        error: simulation.error,
      });
    }
    if (simulation.restoreRequired) {
      throw new PolicyViolationError(
        "SIMULATION_RESTORE_REQUIRED",
        "Transaction requires ledger entry restoration before sponsorship",
      );
    }
    const reverted = simulation.results.find((result) => result.error !== undefined && result.error !== "");
    if (reverted !== undefined) {
      throw new PolicyViolationError("SIMULATION_REVERTED", "Soroban simulation reverted", {
        error: reverted.error,
      });
    }

    const reservations: QuotaReservation[] = [];
    try {
      if (config.customerDailyLimit > 0) {
        reservations.push(await quotaStore.reserve("customer", customer, 1));
      }
      if (request.merchantId !== undefined && config.merchantDailyLimit > 0) {
        reservations.push(await quotaStore.reserve("merchant", request.merchantId, 1));
      }
    } catch (error) {
      await releaseReservations(reservations);
      throw error;
    }

    return {
      transaction,
      customer,
      contractIds,
      entrypoints,
      simulation,
      reservations,
    };
  }
}
