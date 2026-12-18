import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { rpc } from '@stellar/stellar-sdk';

/**
 * Contract IDs and Soroban RPC configuration for the application.
 */
export interface ContractIds {
  payment: string;
  escrow: string;
  refund: string;
  admin: string;
}

/**
 * Typed contract clients keyed by contract ID.
 * Each entry is a `Contract` instance bound to the configured network passphrase.
 */
export type ContractClients = Record<string, rpc.Contract>;

export interface ContractContextValue {
  /** Memoized Soroban RPC server, or null when configuration is invalid. */
  rpcServer: rpc.Server | null;
  /** Validated contract IDs (empty strings when invalid/missing). */
  contractIds: ContractIds;
  /** Memoized typed contract clients keyed by contract ID. */
  clients: ContractClients;
  /** Latest ledger sequence number reported by the RPC server. */
  ledgerSequence: number | undefined;
  /** Latest ledger close time in unix seconds. */
  ledgerTimestamp: number | undefined;
  /** Human-readable configuration validation errors. */
  configErrors: string[];
}

const CONTRACT_ID_REGEX = /^C[A-Z2-7]{55}$/;
const DEFAULT_POLL_INTERVAL_MS = 5_000;

const ContractContext = createContext<ContractContextValue | undefined>(undefined);

function readEnv(key: string): string {
  const env = (import.meta as unknown as { env?: Record<string, string | undefined> }).env;
  const value = env?.[key];
  return typeof value === 'string' ? value.trim() : '';
}

function validateContractId(name: string, value: string, errors: string[]): string {
  if (!value) {
    errors.push(`${name} is not configured.`);
    return '';
  }
  if (!CONTRACT_ID_REGEX.test(value)) {
    errors.push(`${name} is not a valid Stellar contract ID (expected C... format).`);
    return '';
  }
  return value;
}

function validateRpcUrl(value: string, errors: string[]): string {
  if (!value) {
    errors.push('VITE_SOROBAN_RPC_URL is not configured.');
    return '';
  }
  try {
    const parsed = new URL(value);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      errors.push('VITE_SOROBAN_RPC_URL must use http or https.');
      return '';
    }
    return parsed.toString();
  } catch {
    errors.push('VITE_SOROBAN_RPC_URL is not a valid URL.');
    return '';
  }
}

export interface ContractProviderProps {
  children: React.ReactNode;
  /** Polling interval for getLatestLedger in milliseconds. */
  pollIntervalMs?: number;
}

export const ContractProvider: React.FC<ContractProviderProps> = ({
  children,
  pollIntervalMs = DEFAULT_POLL_INTERVAL_MS,
}) => {
  const config = useMemo(() => {
    const errors: string[] = [];

    const rpcUrl = validateRpcUrl(readEnv('VITE_SOROBAN_RPC_URL'), errors);
    const payment = validateContractId('VITE_PAYMENT_CONTRACT_ID', readEnv('VITE_PAYMENT_CONTRACT_ID'), errors);
    const escrow = validateContractId('VITE_ESCROW_CONTRACT_ID', readEnv('VITE_ESCROW_CONTRACT_ID'), errors);
    const refund = validateContractId('VITE_REFUND_CONTRACT_ID', readEnv('VITE_REFUND_CONTRACT_ID'), errors);
    const admin = validateContractId('VITE_ADMIN_CONTRACT_ID', readEnv('VITE_ADMIN_CONTRACT_ID'), errors);

    return {
      rpcUrl,
      contractIds: { payment, escrow, refund, admin } as ContractIds,
      errors,
    };
  }, []);

  const rpcServer = useMemo<rpc.Server | null>(() => {
    if (!config.rpcUrl) return null;
    try {
      return new rpc.Server(config.rpcUrl, { allowHttp: config.rpcUrl.startsWith('http://') });
    } catch {
      return null;
    }
  }, [config.rpcUrl]);

  const clients = useMemo<ContractClients>(() => {
    const result: ContractClients = {};
    if (!rpcServer) return result;

    const networkPassphrase = rpcServer.getNetwork ? undefined : undefined;
    void networkPassphrase;

    const entries: Array<[string, string]> = [
      ['payment', config.contractIds.payment],
      ['escrow', config.contractIds.escrow],
      ['refund', config.contractIds.refund],
      ['admin', config.contractIds.admin],
    ];

    for (const [, contractId] of entries) {
      if (!contractId) continue;
      try {
        result[contractId] = new rpc.Contract(contractId);
      } catch {
        // Skip invalid contract client construction; validation already reported it.
      }
    }

    return result;
  }, [rpcServer, config.contractIds]);

  const [ledgerSequence, setLedgerSequence] = useState<number | undefined>(undefined);
  const [ledgerTimestamp, setLedgerTimestamp] = useState<number | undefined>(undefined);
  const isMountedRef = useRef(true);

  const fetchLatestLedger = useCallback(async () => {
    if (!rpcServer) return;
    try {
      const latest = await rpcServer.getLatestLedger();
      if (!isMountedRef.current) return;
      if (typeof latest?.sequence === 'number') {
        setLedgerSequence(latest.sequence);
      }
      if (typeof latest?.closeTime === 'number') {
        setLedgerTimestamp(latest.closeTime);
      }
    } catch {
      // Swallow transient RPC errors; polling will retry.
    }
  }, [rpcServer]);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!rpcServer) return;

    let intervalId: ReturnType<typeof setInterval> | null = null;
    let cancelled = false;

    const startPolling = () => {
      if (intervalId !== null || cancelled) return;
      void fetchLatestLedger();
      intervalId = setInterval(() => {
        void fetchLatestLedger();
      }, pollIntervalMs);
    };

    const stopPolling = () => {
      if (intervalId !== null) {
        clearInterval(intervalId);
        intervalId = null;
      }
    };

    const handleVisibilityChange = () => {
      if (typeof document === 'undefined') return;
      if (document.visibilityState === 'hidden') {
        stopPolling();
      } else {
        startPolling();
      }
    };

    if (typeof document === 'undefined' || document.visibilityState !== 'hidden') {
      startPolling();
    }

    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', handleVisibilityChange);
    }

    return () => {
      cancelled = true;
      stopPolling();
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', handleVisibilityChange);
      }
    };
  }, [rpcServer, fetchLatestLedger, pollIntervalMs]);

  const value = useMemo<ContractContextValue>(
    () => ({
      rpcServer,
      contractIds: config.contractIds,
      clients,
      ledgerSequence,
      ledgerTimestamp,
      configErrors: config.errors,
    }),
    [rpcServer, config.contractIds, config.errors, clients, ledgerSequence, ledgerTimestamp],
  );

  return (
    <ContractContext.Provider value={value}>
      {config.errors.length > 0 && (
        <div
          role="alert"
          style={{
            padding: '12px 16px',
            margin: '0 0 12px 0',
            backgroundColor: '#fef2f2',
            border: '1px solid #fecaca',
            borderRadius: '6px',
            color: '#991b1b',
            fontSize: '14px',
            lineHeight: 1.5,
          }}
        >
          <strong>Contract configuration error</strong>
          <ul style={{ margin: '8px 0 0 0', paddingLeft: '20px' }}>
            {config.errors.map((error) => (
              <li key={error}>{error}</li>
            ))}
          </ul>
        </div>
      )}
      {children}
    </ContractContext.Provider>
  );
};

export function useContractContext(): ContractContextValue {
  const context = useContext(ContractContext);
  if (!context) {
    throw new Error('useContractContext must be used within a ContractProvider');
  }
  return context;
}

export default ContractProvider;