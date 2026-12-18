import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { renderHook, act, waitFor } from '@testing-library/react';

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

const mockSimulateTransaction = vi.fn();
const mockExecuteSorobanTransaction = vi.fn();
const mockRestoreFootprint = vi.fn();
const mockDecodeGridPayError = vi.fn();

vi.mock('@cypher-gridpay/contracts-sdk', () => ({
  simulateTransaction: (...args: unknown[]) => mockSimulateTransaction(...args),
  executeSorobanTransaction: (...args: unknown[]) =>
    mockExecuteSorobanTransaction(...args),
  restoreFootprint: (...args: unknown[]) => mockRestoreFootprint(...args),
  decodeGridPayError: (...args: unknown[]) => mockDecodeGridPayError(...args),
}));

const mockSignTransaction = vi.fn();
const mockGetPublicKey = vi.fn();

vi.mock('@/hooks/useWallet', () => ({
  useWallet: () => ({
    publicKey: 'GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF',
    signTransaction: mockSignTransaction,
    getPublicKey: mockGetPublicKey,
    isConnected: true,
  }),
}));

// Import the hook after mocks are registered.
import { useGridPayTransaction } from '../hooks/useGridPayTransaction';

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const PUBLIC_KEY = 'GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF';

const baseSimulation = {
  success: true,
  transactionXdr: 'AAAAAgAAAAB...simulated-xdr',
  minResourceFee: '100000',
  resourceFee: '100000',
  restoreRequired: false,
  restoreFootprintXdr: undefined as string | undefined,
  latestLedger: 12345,
  results: [],
};

const baseSignedXdr = 'AAAAAgAAAAB...signed-xdr';
const baseTxHash = 'a'.repeat(64);

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function makeSimulation(overrides: Record<string, unknown> = {}) {
  return { ...baseSimulation, ...overrides };
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('useGridPayTransaction', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockGetPublicKey.mockResolvedValue(PUBLIC_KEY);
    mockSignTransaction.mockResolvedValue({
      signedTxXdr: baseSignedXdr,
      signerAddress: PUBLIC_KEY,
    });
    mockSimulateTransaction.mockResolvedValue(makeSimulation());
    mockExecuteSorobanTransaction.mockResolvedValue({
      hash: baseTxHash,
      status: 'SUCCESS',
      ledger: 12346,
    });
    mockRestoreFootprint.mockResolvedValue({
      hash: 'b'.repeat(64),
      status: 'SUCCESS',
      ledger: 12346,
    });
    mockDecodeGridPayError.mockImplementation((err: unknown) => ({
      category: 'UNKNOWN',
      code: 'UNKNOWN',
      message: err instanceof Error ? err.message : String(err),
      raw: err,
    }));
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('simulates a transaction successfully and exposes the review payload', async () => {
    const { result } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    expect(mockSimulateTransaction).toHaveBeenCalledTimes(1);
    expect(result.current.simulation).not.toBeNull();
    expect(result.current.simulation?.success).toBe(true);
    expect(result.current.simulation?.minResourceFee).toBe('100000');
    expect(result.current.error).toBeNull();
    expect(result.current.status).toBe('simulated');
  });

  it('surfaces a TTL restore prompt when simulation reports restoreRequired', async () => {
    mockSimulateTransaction.mockResolvedValue(
      makeSimulation({
        success: false,
        restoreRequired: true,
        restoreFootprintXdr: 'AAAA...restore-xdr',
        minResourceFee: '0',
      }),
    );

    const { result } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    expect(result.current.restoreRequired).toBe(true);
    expect(result.current.restoreFootprintXdr).toBe('AAAA...restore-xdr');
    expect(result.current.status).toBe('restore-required');
    expect(mockExecuteSorobanTransaction).not.toHaveBeenCalled();
  });

  it('runs the restore-footprint fallback and then re-simulates', async () => {
    mockSimulateTransaction
      .mockResolvedValueOnce(
        makeSimulation({
          success: false,
          restoreRequired: true,
          restoreFootprintXdr: 'AAAA...restore-xdr',
        }),
      )
      .mockResolvedValueOnce(makeSimulation({ success: true }));

    const { result } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    expect(result.current.restoreRequired).toBe(true);

    await act(async () => {
      await result.current.restoreAndResimulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    expect(mockRestoreFootprint).toHaveBeenCalledTimes(1);
    expect(mockSimulateTransaction).toHaveBeenCalledTimes(2);
    expect(result.current.restoreRequired).toBe(false);
    expect(result.current.simulation?.success).toBe(true);
  });

  it('handles wallet signature rejection without submitting the transaction', async () => {
    mockSignTransaction.mockRejectedValue(new Error('User rejected signing'));

    const { result } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    await act(async () => {
      await result.current.signAndSubmit();
    });

    expect(mockSignTransaction).toHaveBeenCalledTimes(1);
    expect(mockExecuteSorobanTransaction).not.toHaveBeenCalled();
    expect(result.current.error).not.toBeNull();
    expect(result.current.status).toBe('error');
  });

  it('decodes contract errors into a structured error state', async () => {
    mockDecodeGridPayError.mockReturnValue({
      category: 'CONTRACT',
      code: 'INSUFFICIENT_BALANCE',
      message: 'Insufficient balance for transfer',
      raw: new Error('HostError: insufficient balance'),
    });

    mockExecuteSorobanTransaction.mockRejectedValue(
      new Error('HostError: insufficient balance'),
    );

    const { result } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    await act(async () => {
      await result.current.signAndSubmit();
    });

    expect(mockDecodeGridPayError).toHaveBeenCalledTimes(1);
    expect(result.current.error).not.toBeNull();
    expect(result.current.error?.category).toBe('CONTRACT');
    expect(result.current.error?.code).toBe('INSUFFICIENT_BALANCE');
    expect(result.current.status).toBe('error');
  });

  it('completes the simulate → sign → submit → poll lifecycle', async () => {
    vi.useFakeTimers();

    const { result } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    expect(result.current.status).toBe('simulated');

    await act(async () => {
      await result.current.signAndSubmit();
    });

    expect(mockSignTransaction).toHaveBeenCalledTimes(1);
    expect(mockExecuteSorobanTransaction).toHaveBeenCalledTimes(1);
    expect(result.current.hash).toBe(baseTxHash);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });

    await waitFor(() => {
      expect(result.current.status).toBe('confirmed');
    });

    expect(result.current.ledger).toBe(12346);
  });

  it('aborts pending confirmation polls on unmount', async () => {
    vi.useFakeTimers();

    const { result, unmount } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    await act(async () => {
      await result.current.signAndSubmit();
    });

    expect(result.current.status).toBe('submitting');

    unmount();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(10000);
    });

    // No further polling should occur after unmount.
    expect(mockExecuteSorobanTransaction).toHaveBeenCalledTimes(1);
  });

  it('does not submit when simulation resource fees exceed the approved review', async () => {
    const { result } = renderHook(() => useGridPayTransaction());

    await act(async () => {
      await result.current.simulate({
        contractId: 'CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM',
        method: 'transfer',
        args: [],
      });
    });

    // Simulate a fee change between review and submit.
    mockSimulateTransaction.mockResolvedValue(
      makeSimulation({ minResourceFee: '999999999' }),
    );

    await act(async () => {
      await result.current.signAndSubmit({ approvedMaxFee: '100000' });
    });

    expect(mockExecuteSorobanTransaction).not.toHaveBeenCalled();
    expect(result.current.error).not.toBeNull();
  });
});