import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { useQueryClient } from '@tanstack/react-query';

export type WalletConnectorId = 'freighter' | 'xbull' | 'albedo' | 'passkey';

export type WalletNetwork = 'TESTNET' | 'MAINNET' | 'LOCAL';

export interface SignTransactionOptions {
  networkPassphrase?: string;
  address?: string;
  [key: string]: unknown;
}

export interface WalletConnector {
  id: WalletConnectorId;
  name: string;
  isAvailable: () => boolean | Promise<boolean>;
  connect: () => Promise<{ address: string; networkPassphrase?: string }>;
  disconnect?: () => Promise<void>;
  signTransaction: (
    xdr: string,
    opts?: SignTransactionOptions,
  ) => Promise<string>;
}

export interface WalletContextValue {
  connectorId: WalletConnectorId | null;
  address: string | null;
  connected: boolean;
  network: WalletNetwork;
  networkPassphrase: string;
  networkMismatch: boolean;
  walletNetworkPassphrase: string | null;
  connecting: boolean;
  error: string | null;
  connect: (connectorId: WalletConnectorId) => Promise<void>;
  disconnect: () => Promise<void>;
  signTransaction: (
    xdr: string,
    opts?: SignTransactionOptions,
  ) => Promise<string>;
  clearError: () => void;
}

const NETWORK_PASSPHRASES: Record<WalletNetwork, string> = {
  TESTNET: 'Test SDF Network ; September 2015',
  MAINNET: 'Public Global Stellar Network ; September 2015',
  LOCAL: 'Standalone Network ; February 2017',
};

const STORAGE_KEY = 'wallet:lastConnector';

const WalletContext = createContext<WalletContextValue | undefined>(undefined);

function getConfiguredNetwork(): WalletNetwork {
  const raw = (
    process.env.NEXT_PUBLIC_STELLAR_NETWORK ||
    process.env.REACT_APP_STELLAR_NETWORK ||
    'TESTNET'
  ).toUpperCase();
  if (raw === 'MAINNET' || raw === 'PUBLIC') return 'MAINNET';
  if (raw === 'LOCAL' || raw === 'STANDALONE') return 'LOCAL';
  return 'TESTNET';
}

function getConfiguredPassphrase(network: WalletNetwork): string {
  const envPassphrase =
    process.env.NEXT_PUBLIC_STELLAR_NETWORK_PASSPHRASE ||
    process.env.REACT_APP_STELLAR_NETWORK_PASSPHRASE;
  if (envPassphrase && envPassphrase.trim().length > 0) {
    return envPassphrase.trim();
  }
  return NETWORK_PASSPHRASES[network];
}

function isValidStellarAddress(address: unknown): address is string {
  return typeof address === 'string' && /^G[A-Z2-7]{55}$/.test(address);
}

function readStoredConnector(): WalletConnectorId | null {
  try {
    if (typeof window === 'undefined' || !window.sessionStorage) return null;
    const value = window.sessionStorage.getItem(STORAGE_KEY);
    if (
      value === 'freighter' ||
      value === 'xbull' ||
      value === 'albedo' ||
      value === 'passkey'
    ) {
      return value;
    }
    return null;
  } catch {
    return null;
  }
}

function writeStoredConnector(connectorId: WalletConnectorId | null): void {
  try {
    if (typeof window === 'undefined' || !window.sessionStorage) return;
    if (connectorId) {
      window.sessionStorage.setItem(STORAGE_KEY, connectorId);
    } else {
      window.sessionStorage.removeItem(STORAGE_KEY);
    }
  } catch {
    // sessionStorage may be unavailable (private mode, SSR); ignore.
  }
}

function getFreighterApi(): any | null {
  if (typeof window === 'undefined') return null;
  const w = window as any;
  return w.freighterApi || w.freighter || null;
}

function getXBullApi(): any | null {
  if (typeof window === 'undefined') return null;
  const w = window as any;
  return w.xBullSdk || w.xbull || null;
}

function getAlbedoApi(): any | null {
  if (typeof window === 'undefined') return null;
  const w = window as any;
  return w.albedo || null;
}

function createConnectors(): Record<WalletConnectorId, WalletConnector> {
  return {
    freighter: {
      id: 'freighter',
      name: 'Freighter',
      isAvailable: () => {
        const api = getFreighterApi();
        return Boolean(api);
      },
      connect: async () => {
        const api = getFreighterApi();
        if (!api) {
          throw new Error('Freighter wallet extension is not available.');
        }
        let address: string | undefined;
        if (typeof api.requestAccess === 'function') {
          const result = await api.requestAccess();
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        } else if (typeof api.getPublicKey === 'function') {
          address = await api.getPublicKey();
        } else if (typeof api.getAddress === 'function') {
          const result = await api.getAddress();
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        }
        if (!isValidStellarAddress(address)) {
          throw new Error('Freighter did not return a valid Stellar address.');
        }
        let networkPassphrase: string | undefined;
        try {
          if (typeof api.getNetworkDetails === 'function') {
            const details = await api.getNetworkDetails();
            networkPassphrase =
              details?.networkPassphrase || details?.network_passphrase;
          } else if (typeof api.getNetwork === 'function') {
            const net = await api.getNetwork();
            if (typeof net === 'string') {
              const upper = net.toUpperCase();
              networkPassphrase =
                NETWORK_PASSPHRASES[upper as WalletNetwork] || net;
            } else {
              networkPassphrase =
                net?.networkPassphrase || net?.network_passphrase;
            }
          }
        } catch {
          // Network details are optional; mismatch detection will fall back.
        }
        return { address, networkPassphrase };
      },
      disconnect: async () => {
        const api = getFreighterApi();
        if (api && typeof api.disconnect === 'function') {
          await api.disconnect();
        }
      },
      signTransaction: async (xdr, opts) => {
        const api = getFreighterApi();
        if (!api) {
          throw new Error('Freighter wallet extension is not available.');
        }
        const signOpts = {
          networkPassphrase: opts?.networkPassphrase,
          address: opts?.address,
          ...opts,
        };
        if (typeof api.signTransaction === 'function') {
          const result = await api.signTransaction(xdr, signOpts);
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          if (result?.xdr) return result.xdr;
          throw new Error('Freighter returned an invalid signed transaction.');
        }
        if (typeof api.signXdr === 'function') {
          const result = await api.signXdr(xdr, signOpts);
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          throw new Error('Freighter returned an invalid signed transaction.');
        }
        throw new Error('Freighter signing is not supported.');
      },
    },
    xbull: {
      id: 'xbull',
      name: 'xBull',
      isAvailable: () => Boolean(getXBullApi()),
      connect: async () => {
        const api = getXBullApi();
        if (!api) {
          throw new Error('xBull wallet extension is not available.');
        }
        let address: string | undefined;
        if (typeof api.getPublicKey === 'function') {
          const result = await api.getPublicKey();
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        } else if (typeof api.connect === 'function') {
          const result = await api.connect();
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        }
        if (!isValidStellarAddress(address)) {
          throw new Error('xBull did not return a valid Stellar address.');
        }
        let networkPassphrase: string | undefined;
        try {
          if (typeof api.getNetwork === 'function') {
            const net = await api.getNetwork();
            networkPassphrase =
              typeof net === 'string'
                ? NETWORK_PASSPHRASES[net.toUpperCase() as WalletNetwork] || net
                : net?.networkPassphrase || net?.network_passphrase;
          }
        } catch {
          // optional
        }
        return { address, networkPassphrase };
      },
      disconnect: async () => {
        const api = getXBullApi();
        if (api && typeof api.disconnect === 'function') {
          await api.disconnect();
        }
      },
      signTransaction: async (xdr, opts) => {
        const api = getXBullApi();
        if (!api) {
          throw new Error('xBull wallet extension is not available.');
        }
        const signOpts = {
          networkPassphrase: opts?.networkPassphrase,
          address: opts?.address,
          ...opts,
        };
        if (typeof api.signTransaction === 'function') {
          const result = await api.signTransaction(xdr, signOpts);
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          if (result?.xdr) return result.xdr;
          throw new Error('xBull returned an invalid signed transaction.');
        }
        if (typeof api.signXdr === 'function') {
          const result = await api.signXdr(xdr, signOpts);
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          throw new Error('xBull returned an invalid signed transaction.');
        }
        throw new Error('xBull signing is not supported.');
      },
    },
    albedo: {
      id: 'albedo',
      name: 'Albedo',
      isAvailable: () => Boolean(getAlbedoApi()),
      connect: async () => {
        const api = getAlbedoApi();
        if (!api) {
          throw new Error('Albedo wallet is not available.');
        }
        let address: string | undefined;
        if (typeof api.publicKey === 'function') {
          const result = await api.publicKey({});
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        } else if (typeof api.getPublicKey === 'function') {
          const result = await api.getPublicKey();
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        }
        if (!isValidStellarAddress(address)) {
          throw new Error('Albedo did not return a valid Stellar address.');
        }
        let networkPassphrase: string | undefined;
        try {
          if (typeof api.getNetwork === 'function') {
            const net = await api.getNetwork();
            networkPassphrase =
              typeof net === 'string'
                ? NETWORK_PASSPHRASES[net.toUpperCase() as WalletNetwork] || net
                : net?.networkPassphrase || net?.network_passphrase;
          }
        } catch {
          // optional
        }
        return { address, networkPassphrase };
      },
      disconnect: async () => {
        const api = getAlbedoApi();
        if (api && typeof api.disconnect === 'function') {
          await api.disconnect();
        }
      },
      signTransaction: async (xdr, opts) => {
        const api = getAlbedoApi();
        if (!api) {
          throw new Error('Albedo wallet is not available.');
        }
        const signOpts = {
          networkPassphrase: opts?.networkPassphrase,
          address: opts?.address,
          ...opts,
        };
        if (typeof api.signTransaction === 'function') {
          const result = await api.signTransaction({ xdr, ...signOpts });
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          if (result?.xdr) return result.xdr;
          throw new Error('Albedo returned an invalid signed transaction.');
        }
        if (typeof api.signXdr === 'function') {
          const result = await api.signXdr(xdr, signOpts);
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          throw new Error('Albedo returned an invalid signed transaction.');
        }
        throw new Error('Albedo signing is not supported.');
      },
    },
    passkey: {
      id: 'passkey',
      name: 'Passkey',
      isAvailable: () => {
        if (typeof window === 'undefined') return false;
        const w = window as any;
        return Boolean(w.passkeyWallet || w.PasskeyWallet);
      },
      connect: async () => {
        if (typeof window === 'undefined') {
          throw new Error('Passkey wallet is not available.');
        }
        const w = window as any;
        const api = w.passkeyWallet || w.PasskeyWallet;
        if (!api) {
          throw new Error('Passkey wallet is not available.');
        }
        let address: string | undefined;
        if (typeof api.connect === 'function') {
          const result = await api.connect();
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        } else if (typeof api.getPublicKey === 'function') {
          const result = await api.getPublicKey();
          address =
            typeof result === 'string'
              ? result
              : result?.address || result?.publicKey;
        }
        if (!isValidStellarAddress(address)) {
          throw new Error('Passkey wallet did not return a valid Stellar address.');
        }
        let networkPassphrase: string | undefined;
        try {
          if (typeof api.getNetwork === 'function') {
            const net = await api.getNetwork();
            networkPassphrase =
              typeof net === 'string'
                ? NETWORK_PASSPHRASES[net.toUpperCase() as WalletNetwork] || net
                : net?.networkPassphrase || net?.network_passphrase;
          }
        } catch {
          // optional
        }
        return { address, networkPassphrase };
      },
      disconnect: async () => {
        if (typeof window === 'undefined') return;
        const w = window as any;
        const api = w.passkeyWallet || w.PasskeyWallet;
        if (api && typeof api.disconnect === 'function') {
          await api.disconnect();
        }
      },
      signTransaction: async (xdr, opts) => {
        if (typeof window === 'undefined') {
          throw new Error('Passkey wallet is not available.');
        }
        const w = window as any;
        const api = w.passkeyWallet || w.PasskeyWallet;
        if (!api) {
          throw new Error('Passkey wallet is not available.');
        }
        const signOpts = {
          networkPassphrase: opts?.networkPassphrase,
          address: opts?.address,
          ...opts,
        };
        if (typeof api.signTransaction === 'function') {
          const result = await api.signTransaction(xdr, signOpts);
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          if (result?.xdr) return result.xdr;
          throw new Error('Passkey wallet returned an invalid signed transaction.');
        }
        if (typeof api.signXdr === 'function') {
          const result = await api.signXdr(xdr, signOpts);
          if (typeof result === 'string') return result;
          if (result?.signedTxXdr) return result.signedTxXdr;
          if (result?.signedXDR) return result.signedXDR;
          throw new Error('Passkey wallet returned an invalid signed transaction.');
        }
        throw new Error('Passkey wallet signing is not supported.');
      },
    },
  };
}

export interface WalletProviderProps {
  children: React.ReactNode;
  network?: WalletNetwork;
  networkPassphrase?: string;
  connectors?: Partial<Record<WalletConnectorId, WalletConnector>>;
  onAccountChange?: (address: string | null) => void;
  onDisconnect?: () => void;
}

export function WalletProvider({
  children,
  network: networkProp,
  networkPassphrase: networkPassphraseProp,
  connectors: connectorsProp,
  onAccountChange,
  onDisconnect,
}: WalletProviderProps) {
  const queryClient = useQueryClient();

  const network = useMemo<WalletNetwork>(
    () => networkProp ?? getConfiguredNetwork(),
    [networkProp],
  );

  const networkPassphrase = useMemo(
    () => networkPassphraseProp ?? getConfiguredPassphrase(network),
    [networkPassphraseProp, network],
  );

  const connectors = useMemo(() => {
    const base = createConnectors();
    if (!connectorsProp) return base;
    return {
      ...base,
      ...connectorsProp,
    } as Record<WalletConnectorId, WalletConnector>;
  }, [connectorsProp]);

  const [connectorId, setConnectorId] = useState<WalletConnectorId | null>(null);
  const [address, setAddress] = useState<string | null>(null);
  const [walletNetworkPassphrase, setWalletNetworkPassphrase] = useState<
    string | null
  >(null);
  const [connecting, setConnecting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const addressRef = useRef<string | null>(null);
  const connectorIdRef = useRef<WalletConnectorId | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const clearAccountScopedData = useCallback(() => {
    try {
      queryClient?.clear?.();
    } catch {
      // ignore
    }
    try {
      if (typeof window !== 'undefined') {
        window.dispatchEvent(
          new CustomEvent('wallet:clear-account-data', {
            detail: { reason: 'account-change' },
          }),
        );
        window.dispatchEvent(
          new CustomEvent('wallet:close-signing-drawers', {
            detail: { reason: 'account-change' },
          }),
        );
      }
    } catch {
      // ignore
    }
  }, [queryClient]);

  const applyAccount = useCallback(
    (nextAddress: string | null, nextConnectorId: WalletConnectorId | null) => {
      const previous = addressRef.current;
      addressRef.current = nextAddress;
      connectorIdRef.current = nextConnectorId;
      setAddress(nextAddress);
      setConnectorId(nextConnectorId);

      if (previous !== nextAddress) {
        clearAccountScopedData();
        onAccountChange?.(nextAddress);
      }
    },
    [clearAccountScopedData, onAccountChange],
  );

  const disconnect = useCallback(async () => {
    const currentConnectorId = connectorIdRef.current;
    if (currentConnectorId) {
      try {
        await connectors[currentConnectorId]?.disconnect?.();
      } catch {
        // ignore disconnect errors
      }
    }
    writeStoredConnector(null);
    setWalletNetworkPassphrase(null);
    setError(null);
    applyAccount(null, null);
    onDisconnect?.();
  }, [connectors, applyAccount, onDisconnect]);

  const connect = useCallback(
    async (requestedConnectorId: WalletConnectorId) => {
      setError(null);
      setConnecting(true);
      try {
        const connector = connectors[requestedConnectorId];
        if (!connector) {
          throw new Error(`Unknown wallet connector: ${requestedConnectorId}`);
        }
        const available = await connector.isAvailable();
        if (!available) {
          throw new Error(`${connector.name} wallet extension is not available.`);
        }
        const session = await connector.connect();
        if (!isValidStellarAddress(session.address)) {
          throw new Error(
            `${connector.name} did not return a valid Stellar address.`,
          );
        }
        if (!mountedRef.current) return;
        writeStoredConnector(requestedConnectorId);
        setWalletNetworkPassphrase(session.networkPassphrase ?? null);
        applyAccount(session.address, requestedConnectorId);
      } catch (err) {
        const message =
          err instanceof Error ? err.message : 'Failed to connect wallet.';
        if (mountedRef.current) {
          setError(message);
        }
        throw err;
      } finally {
        if (mountedRef.current) {
          setConnecting(false);
        }
      }
    },
    [connectors, applyAccount],
  );

  const networkMismatch = useMemo(() => {
    if (!walletNetworkPassphrase) return false;
    return walletNetworkPassphrase !== networkPassphrase;
  }, [walletNetworkPassphrase, networkPassphrase]);

  const signTransaction = useCallback(
    async (xdr: string, opts?: SignTransactionOptions): Promise<string> => {
      const currentConnectorId = connectorIdRef.current;
      const currentAddress = addressRef.current;
      if (!currentConnectorId || !currentAddress) {
        throw new Error('Wallet is not connected.');
      }
      if (networkMismatch) {
        throw new Error(
          'Network mismatch: wallet network passphrase does not match the configured Soroban RPC network. Resolve the mismatch before signing.',
        );
      }
      const connector = connectors[currentConnectorId];
      if (!connector) {
        throw new Error(`Unknown wallet connector: ${currentConnectorId}`);
      }
      const available = await connector.isAvailable();
      if (!available) {
        throw new Error(`${connector.name} wallet extension is not available.`);
      }
      return connector.signTransaction(xdr, {
        ...opts,
        address: opts?.address ?? currentAddress,
        networkPassphrase: opts?.networkPassphrase ?? networkPassphrase,
      });
    },
    [connectors, networkMismatch, networkPassphrase],
  );

  const clearError = useCallback(() => setError(null), []);

  // Automatic reconnection check using persisted last-used connector.
  useEffect(() => {
    let cancelled = false;
    const stored = readStoredConnector();
    if (!stored) return;
    const connector = connectors[stored];
    if (!connector) return;

    (async () => {
      try {
        const available = await connector.isAvailable();
        if (!available || cancelled) return;
        const session = await connector.connect();
        if (cancelled || !mountedRef.current) return;
        if (!isValidStellarAddress(session.address)) return;
        setWalletNetworkPassphrase(session.networkPassphrase ?? null);
        applyAccount(session.address, stored);
      } catch {
        // Silent failure: user can reconnect manually.
        if (!cancelled && mountedRef.current) {
          writeStoredConnector(null);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
    // Only run on mount / connector map identity change.
  }, [connectors, applyAccount]);

  const value = useMemo<WalletContextValue>(
    () => ({
      connectorId,
      address,
      connected: Boolean(address),
      network,
      networkPassphrase,
      networkMismatch,
      walletNetworkPassphrase,
      connecting,
      error,
      connect,
      disconnect,
      signTransaction,
      clearError,
    }),
    [
      connectorId,
      address,
      network,
      networkPassphrase,
      networkMismatch,
      walletNetworkPassphrase,
      connecting,
      error,
      connect,
      disconnect,
      signTransaction,
      clearError,
    ],
  );

  return (
    <WalletContext.Provider value={value}>{children}</WalletContext.Provider>
  );
}

export function useWalletContext(): WalletContextValue {
  const ctx = useContext(WalletContext);
  if (!ctx) {
    throw new Error('useWallet must be used within a WalletProvider.');
  }
  return ctx;
}

export { WalletContext, NETWORK_PASSPHRASES, STORAGE_KEY };
export default WalletProvider;