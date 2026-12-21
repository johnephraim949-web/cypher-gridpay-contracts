import React from 'react';
import { render, screen, act, waitFor } from '@testing-library/react';
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

const mockConnectors = vi.hoisted(() => ({
  freighter: {
    id: 'freighter',
    name: 'Freighter',
    isAvailable: vi.fn(),
    getPublicKey: vi.fn(),
    getNetwork: vi.fn(),
    signTransaction: vi.fn(),
  },
  xbull: {
    id: 'xbull',
    name: 'xBull',
    isAvailable: vi.fn(),
    getPublicKey: vi.fn(),
    getNetwork: vi.fn(),
    signTransaction: vi.fn(),
  },
  albedo: {
    id: 'albedo',
    name: 'Albedo',
    isAvailable: vi.fn(),
    getPublicKey: vi.fn(),
    getNetwork: vi.fn(),
    signTransaction: vi.fn(),
  },
  passkey: {
    id: 'passkey',
    name: 'Passkey',
    isAvailable: vi.fn(),
    getPublicKey: vi.fn(),
    getNetwork: vi.fn(),
    signTransaction: vi.fn(),
  },
}));

vi.mock('@/lib/wallet/connectors', () => ({
  getConnector: (id: string) =>
    (mockConnectors as Record<string, unknown>)[id] ?? undefined,
  listConnectors: () => Object.values(mockConnectors),
}));

const mockClearAccountScopedQueries = vi.hoisted(() => vi.fn());
vi.mock('@/lib/queryClient', () => ({
  clearAccountScopedQueries: mockClearAccountScopedQueries,
}));

const mockClosePendingSigningDrawers = vi.hoisted(() => vi.fn());
vi.mock('@/lib/signingDrawers', () => ({
  closePendingSigningDrawers: mockClosePendingSigningDrawers,
}));

const mockConfiguredNetworkPassphrase = vi.hoisted(() => ({
  value: 'Test SDF Network ; September 2015',
}));
vi.mock('@/lib/stellar', () => ({
  getConfiguredNetworkPassphrase: () =>
    mockConfiguredNetworkPassphrase.value,
  NETWORK_PASSPHRASES: {
    TESTNET: 'Test SDF Network ; September 2015',
    MAINNET: 'Public Global Stellar Network ; September 2015',
    LOCAL: 'Standalone Network ; February 2017',
  },
}));

// ---------------------------------------------------------------------------
// Imports under test (after mocks)
// ---------------------------------------------------------------------------

import { WalletProvider } from '@/providers/WalletProvider';
import { useWallet } from '@/hooks/useWallet';

// ---------------------------------------------------------------------------
// Test harness
// ---------------------------------------------------------------------------

const TESTNET_PASSPHRASE = 'Test SDF Network ; September 2015';
const MAINNET_PASSPHRASE = 'Public Global Stellar Network ; September 2015';
const ACCOUNT_A = 'GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF';
const ACCOUNT_B = 'GBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBWHF';

type WalletApi = ReturnType<typeof useWallet>;

function WalletProbe({ onReady }: { onReady: (api: WalletApi) => void }) {
  const wallet = useWallet();
  onReady(wallet);
  return (
    <div>
      <span data-testid="connected">{String(wallet.connected)}</span>
      <span data-testid="address">{wallet.address ?? 'none'}</span>
      <span data-testid="network">{wallet.network ?? 'none'}</span>
      <span data-testid="connector">{wallet.connectorId ?? 'none'}</span>
      <span data-testid="mismatch">{String(wallet.networkMismatch)}</span>
    </div>
  );
}

function renderProvider() {
  let api: WalletApi | undefined;
  const utils = render(
    <WalletProvider>
      <WalletProbe
        onReady={(w) => {
          api = w;
        }}
      />
    </WalletProvider>,
  );
  return {
    ...utils,
    getApi: () => {
      if (!api) throw new Error('Wallet API not captured');
      return api;
    },
  };
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

beforeEach(() => {
  sessionStorage.clear();
  vi.clearAllMocks();
  mockConfiguredNetworkPassphrase.value = TESTNET_PASSPHRASE;

  mockConnectors.freighter.isAvailable.mockReturnValue(true);
  mockConnectors.freighter.getPublicKey.mockResolvedValue(ACCOUNT_A);
  mockConnectors.freighter.getNetwork.mockResolvedValue({
    network: 'TESTNET',
    networkPassphrase: TESTNET_PASSPHRASE,
  });
  mockConnectors.freighter.signTransaction.mockResolvedValue('signed-xdr');

  mockConnectors.xbull.isAvailable.mockReturnValue(true);
  mockConnectors.xbull.getPublicKey.mockResolvedValue(ACCOUNT_B);
  mockConnectors.xbull.getNetwork.mockResolvedValue({
    network: 'TESTNET',
    networkPassphrase: TESTNET_PASSPHRASE,
  });
  mockConnectors.xbull.signTransaction.mockResolvedValue('signed-xdr-xbull');

  mockConnectors.albedo.isAvailable.mockReturnValue(false);
  mockConnectors.passkey.isAvailable.mockReturnValue(false);
});

afterEach(() => {
  sessionStorage.clear();
});

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('WalletProvider', () => {
  it('starts disconnected with no address or network', () => {
    const { getApi } = renderProvider();
    const api = getApi();

    expect(api.connected).toBe(false);
    expect(api.address).toBeUndefined();
    expect(api.network).toBeUndefined();
    expect(api.connectorId).toBeUndefined();
    expect(api.networkMismatch).toBe(false);
    expect(screen.getByTestId('connected').textContent).toBe('false');
    expect(screen.getByTestId('address').textContent).toBe('none');
  });

  it('connects to a wallet connector and exposes address and network', async () => {
    const { getApi } = renderProvider();

    await act(async () => {
      await getApi().connect('freighter');
    });

    await waitFor(() => {
      expect(getApi().connected).toBe(true);
    });

    const api = getApi();
    expect(api.address).toBe(ACCOUNT_A);
    expect(api.network).toBe('TESTNET');
    expect(api.connectorId).toBe('freighter');
    expect(api.networkMismatch).toBe(false);
    expect(mockConnectors.freighter.getPublicKey).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('address').textContent).toBe(ACCOUNT_A);
    expect(screen.getByTestId('network').textContent).toBe('TESTNET');
  });

  it('persists only the last-used connector id in sessionStorage (never secrets)', async () => {
    const { getApi } = renderProvider();

    await act(async () => {
      await getApi().connect('freighter');
    });

    const stored = sessionStorage.getItem('wallet:lastConnector');
    expect(stored).toBe('freighter');
    // Ensure no address/secret material is persisted
    const allValues = Object.keys(sessionStorage).map((k) =>
      sessionStorage.getItem(k),
    );
    expect(allValues.join('|')).not.toContain(ACCOUNT_A);
  });

  it('disconnects and clears account-scoped queries and pending signing drawers', async () => {
    const { getApi } = renderProvider();

    await act(async () => {
      await getApi().connect('freighter');
    });
    expect(getApi().connected).toBe(true);

    await act(async () => {
      await getApi().disconnect();
    });

    await waitFor(() => {
      expect(getApi().connected).toBe(false);
    });

    const api = getApi();
    expect(api.address).toBeUndefined();
    expect(api.network).toBeUndefined();
    expect(api.connectorId).toBeUndefined();
    expect(mockClearAccountScopedQueries).toHaveBeenCalled();
    expect(mockClosePendingSigningDrawers).toHaveBeenCalled();
    expect(sessionStorage.getItem('wallet:lastConnector')).toBeNull();
  });

  it('detects account switch and clears cached data + signing drawers', async () => {
    const { getApi } = renderProvider();

    await act(async () => {
      await getApi().connect('freighter');
    });
    expect(getApi().address).toBe(ACCOUNT_A);

    mockClearAccountScopedQueries.mockClear();
    mockClosePendingSigningDrawers.mockClear();

    // Simulate the wallet switching accounts and emitting an event
    mockConnectors.freighter.getPublicKey.mockResolvedValue(ACCOUNT_B);

    await act(async () => {
      await getApi().refreshAccount?.();
    });

    await waitFor(() => {
      expect(getApi().address).toBe(ACCOUNT_B);
    });

    expect(mockClearAccountScopedQueries).toHaveBeenCalled();
    expect(mockClosePendingSigningDrawers).toHaveBeenCalled();
  });

  it('detects network passphrase mismatch and blocks signing', async () => {
    mockConnectors.freighter.getNetwork.mockResolvedValue({
      network: 'MAINNET',
      networkPassphrase: MAINNET_PASSPHRASE,
    });

    const { getApi } = renderProvider();

    await act(async () => {
      await getApi().connect('freighter');
    });

    await waitFor(() => {
      expect(getApi().networkMismatch).toBe(true);
    });

    expect(getApi().network).toBe('MAINNET');
    expect(screen.getByTestId('mismatch').textContent).toBe('true');

    await expect(
      getApi().signTransaction('AAAA', { networkPassphrase: TESTNET_PASSPHRASE }),
    ).rejects.toThrow(/network/i);

    expect(mockConnectors.freighter.signTransaction).not.toHaveBeenCalled();
  });

  it('signs transactions when connected and network matches', async () => {
    const { getApi } = renderProvider();

    await act(async () => {
      await getApi().connect('freighter');
    });

    let signed: string | undefined;
    await act(async () => {
      signed = await getApi().signTransaction('AAAA', {
        networkPassphrase: TESTNET_PASSPHRASE,
      });
    });

    expect(signed).toBe('signed-xdr');
    expect(mockConnectors.freighter.signTransaction).toHaveBeenCalledTimes(1);
  });

  it('reports wallet extension unavailable state when connector is not installed', async () => {
    mockConnectors.albedo.isAvailable.mockReturnValue(false);

    const { getApi } = renderProvider();

    await expect(
      act(async () => {
        await getApi().connect('albedo');
      }),
    ).rejects.toThrow(/unavailable|not installed|not available/i);

    const api = getApi();
    expect(api.connected).toBe(false);
    expect(api.address).toBeUndefined();
    expect(api.connectorId).toBeUndefined();
  });

  it('rejects connect for an unknown connector id', async () => {
    const { getApi } = renderProvider();

    await expect(
      act(async () => {
        await getApi().connect('does-not-exist');
      }),
    ).rejects.toThrow();

    expect(getApi().connected).toBe(false);
  });

  it('auto-reconnects from sessionStorage on mount when connector is available', async () => {
    sessionStorage.setItem('wallet:lastConnector', 'freighter');

    const { getApi } = renderProvider();

    await waitFor(() => {
      expect(getApi().connected).toBe(true);
    });

    expect(getApi().address).toBe(ACCOUNT_A);
    expect(getApi().connectorId).toBe('freighter');
  });

  it('does not auto-reconnect when the stored connector is unavailable', async () => {
    sessionStorage.setItem('wallet:lastConnector', 'albedo');
    mockConnectors.albedo.isAvailable.mockReturnValue(false);

    const { getApi } = renderProvider();

    await waitFor(() => {
      expect(mockConnectors.albedo.isAvailable).toHaveBeenCalled();
    });

    expect(getApi().connected).toBe(false);
    expect(getApi().address).toBeUndefined();
  });
});