/**
 * useContract.ts
 *
 * Contract hook for the GridPay web app.
 *
 * Consumes the `ContractProvider` context (see
 * `apps/web/src/providers/ContractProvider.tsx`) and exposes the initialized
 * Soroban RPC server, the configured contract IDs, memoized typed contract
 * clients and the live ledger sequence / timestamp ticker.
 */

import { useContractContext } from "../providers/ContractProvider";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type ContractClient = Record<string, (...args: any[]) => Promise<any>>;

/**
 * Typed client for the refund-policy contract.
 */
export interface RefundPolicyContractClient extends ContractClient {
  getRefundPolicy: (...args: unknown[]) => Promise<unknown>;
  getPlatformDefaultRefundPolicy: (...args: unknown[]) => Promise<unknown>;
  listPolicyTemplates: (...args: unknown[]) => Promise<unknown>;
  setRefundPolicy: (...args: unknown[]) => Promise<unknown>;
  getRefundPolicyHistory: (...args: unknown[]) => Promise<unknown>;
  getRefundPolicyAtTime: (...args: unknown[]) => Promise<unknown>;
}

export interface ContractIds {
  paymentContractId: string | undefined;
  escrowContractId: string | undefined;
  refundContractId: string | undefined;
  adminContractId: string | undefined;
}

export interface UseContractResult {
  /**
   * The instantiated contract client.
   * null when the wallet is not connected or the contract has not been
   * initialised yet.
   */
  contract: ContractClient | null;
  /**
   * The ledger close timestamp (unix seconds) from the most recent Soroban
   * RPC simulation or ledger event.  Used to guard time-sensitive operations
   * such as loyalty-point expiry checks.
   */
  ledgerTimestamp: number | undefined;
  /** The most recently observed ledger sequence number. */
  ledgerSequence: number | undefined;
  /** The initialized Soroban RPC server, or null when not configured. */
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  server: any | null;
  /** Configured contract IDs read from validated environment config. */
  contractIds: ContractIds;
  /** Memoized typed contract clients keyed by contract role. */
  clients: {
    payment: ContractClient | null;
    escrow: ContractClient | null;
    refund: RefundPolicyContractClient | null;
    admin: ContractClient | null;
  };
  /** True when the provider configuration is valid and usable. */
  isConfigured: boolean;
  /** Human-readable configuration problems, if any. */
  configErrors: string[];
}

/**
 * Returns the active contract client, RPC server, contract IDs and live
 * ledger timestamp.
 *
 * @throws Error when used outside of a `ContractProvider`.
 */
export function useContract(): UseContractResult {
  const context = useContractContext();

  if (!context) {
    throw new Error(
      "useContract() must be used within a <ContractProvider>. " +
        "Wrap your application (or the component tree) in ContractProvider " +
        "and ensure VITE_SOROBAN_RPC_URL and the VITE_*_CONTRACT_ID variables " +
        "are configured.",
    );
  }

  return {
    contract: context.contract,
    ledgerTimestamp: context.ledgerTimestamp,
    ledgerSequence: context.ledgerSequence,
    server: context.server,
    contractIds: context.contractIds,
    clients: context.clients,
    isConfigured: context.isConfigured,
    configErrors: context.configErrors,
  };
}
</｜｜DSML｜｜ parameter>
</｜｜DSML｜｜ invoke>
</｜｜DSML｜｜ calls>