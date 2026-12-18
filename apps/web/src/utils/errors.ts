import {
  decodeGridPayError as decodeSdkGridPayError,
  type GridPayErrorCategory,
} from '@cypher-gridpay/contracts-sdk';

export type ToastSeverity = 'info' | 'warning' | 'error';

export interface DecodedGridPayError {
  code?: string;
  message: string;
  recovery?: string;
  category?: GridPayErrorCategory | string;
  severity: ToastSeverity;
  ctaPath?: string;
  ctaLabel?: string;
}

const FALLBACK_MESSAGE = 'The transaction could not be completed.';
const FALLBACK_RECOVERY = 'Review the transaction details and try again.';

interface UiPresentation {
  severity: ToastSeverity;
  ctaPath?: string;
  ctaLabel?: string;
}

/**
 * UI-only presentation metadata layered on top of the SDK's canonical error
 * categories. No numeric contract error codes live here — those are owned by
 * `@cypher-gridpay/contracts-sdk`.
 */
const PRESENTATION_BY_CATEGORY: Record<string, UiPresentation> = {
  payment: {
    severity: 'error',
    ctaPath: '/payments',
    ctaLabel: 'View payments',
  },
  escrow: {
    severity: 'warning',
    ctaPath: '/escrow',
    ctaLabel: 'Open escrow',
  },
  refund: {
    severity: 'warning',
    ctaPath: '/refunds',
    ctaLabel: 'Review refunds',
  },
  admin: {
    severity: 'error',
    ctaPath: '/admin',
    ctaLabel: 'Open admin console',
  },
  host: {
    severity: 'error',
    ctaPath: '/support',
    ctaLabel: 'Contact support',
  },
  unknown: {
    severity: 'error',
  },
};

function presentationFor(category?: string): UiPresentation {
  if (!category) return PRESENTATION_BY_CATEGORY.unknown;
  return PRESENTATION_BY_CATEGORY[category.toLowerCase()] ?? PRESENTATION_BY_CATEGORY.unknown;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== 'object' || value === null) return null;
  return value as Record<string, unknown>;
}

function pickString(source: Record<string, unknown>, keys: string[]): string | undefined {
  for (const key of keys) {
    const candidate = source[key];
    if (typeof candidate === 'string' && candidate.trim() !== '') return candidate;
    if (typeof candidate === 'number' || typeof candidate === 'bigint') {
      return String(candidate);
    }
  }
  return undefined;
}

/**
 * Extracts a raw Soroban host error name (e.g. `BudgetExceeded`,
 * `ArchivedEntry`) from a thrown value so it can be surfaced gracefully.
 */
function extractHostError(error: unknown): string | undefined {
  const record = asRecord(error);
  const nested = record ? asRecord(record.error ?? record.response) : null;
  const source = nested ?? record ?? {};
  const raw = pickString(source, ['hostError', 'hostErrorName', 'trap', 'name']);
  if (raw) return raw;
  if (error instanceof Error && error.name && error.name !== 'Error') {
    return error.name;
  }
  return undefined;
}

/**
 * Converts a thrown SDK/RPC/contract error into the shape consumed by the
 * subscription UX components. Contract error decoding is delegated to the
 * canonical catalog in `@cypher-gridpay/contracts-sdk`; this module only adds
 * UI presentation metadata (toast severity, CTA links).
 */
export function decodeGridPayError(error: unknown): DecodedGridPayError {
  let decoded: { code?: string; message?: string; recovery?: string; category?: string } | null = null;

  try {
    decoded = decodeSdkGridPayError(error) as typeof decoded;
  } catch {
    decoded = null;
  }

  const record = asRecord(error);
  const nested = record ? asRecord(record.error ?? record.response) : null;
  const source = nested ?? record ?? {};

  const code =
    decoded?.code ?? pickString(source, ['code', 'errorCode', 'status']);
  const category = decoded?.category;
  const hostError = extractHostError(error);

  const message =
    decoded?.message ??
    pickString(source, ['message', 'recoveryMessage', 'reason', 'error']) ??
    (error instanceof Error ? error.message : undefined) ??
    (hostError ? `Soroban host error: ${hostError}` : undefined) ??
    FALLBACK_MESSAGE;

  const recovery =
    decoded?.recovery ??
    pickString(source, ['recovery', 'recoveryHint', 'suggestion']) ??
    (hostError
      ? 'The network rejected the transaction. Refresh the on-chain state and try again.'
      : FALLBACK_RECOVERY);

  const presentation = presentationFor(category);

  return {
    code,
    message,
    recovery,
    category,
    severity: presentation.severity,
    ctaPath: presentation.ctaPath,
    ctaLabel: presentation.ctaLabel,
  };
}

export default decodeGridPayError;
