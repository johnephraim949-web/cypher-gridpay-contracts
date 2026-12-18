import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { webcrypto } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

import * as commitRevealCrypto from '../utils/commitRevealCrypto';

// ---------------------------------------------------------------------------
// WebCrypto availability under Node/jsdom
// ---------------------------------------------------------------------------
// Vitest runs in a jsdom environment where `crypto.subtle` may be missing.
// Ensure the Node WebCrypto implementation is installed before any test runs.
if (!(globalThis as any).crypto || !(globalThis as any).crypto.subtle) {
  Object.defineProperty(globalThis, 'crypto', {
    value: webcrypto,
    configurable: true,
    writable: true,
  });
}

// ---------------------------------------------------------------------------
// Types & fixture loading
// ---------------------------------------------------------------------------
interface CommitRevealVector {
  name?: string;
  description?: string;
  caseId: string;
  vote: string | number | boolean;
  saltHex: string;
  expectedPreimageHex: string;
  expectedCommitmentHex: string;
  [key: string]: unknown;
}

interface CommitRevealVectorsFixture {
  vectors: CommitRevealVector[];
  [key: string]: unknown;
}

const FIXTURE_PATH = resolve(
  __dirname,
  '../../../../docs/test-vectors/commit-reveal-vectors.json',
);

const fixture: CommitRevealVectorsFixture = JSON.parse(
  readFileSync(FIXTURE_PATH, 'utf8'),
);

const vectors: CommitRevealVector[] = fixture.vectors ?? [];

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------
const SALT_BYTES = 32;

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
}

function hexToBytes(hex: string): Uint8Array {
  const clean = hex.startsWith('0x') ? hex.slice(2) : hex;
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

/**
 * Assert that an error message never leaks secret salt material.
 */
function assertNoSaltLeak(err: unknown, saltHex: string): void {
  const message =
    err instanceof Error ? err.message : typeof err === 'string' ? err : String(err);
  const normalizedSalt = saltHex.startsWith('0x') ? saltHex.slice(2) : saltHex;

  expect(message.toLowerCase()).not.toContain(normalizedSalt.toLowerCase());

  // Also ensure raw salt bytes (as comma-separated decimal or hex) are absent.
  const rawBytes = hexToBytes(normalizedSalt);
  const decimalList = Array.from(rawBytes).join(',');
  expect(message).not.toContain(decimalList);
}

/**
 * Deterministic getRandomValues stub that fills the buffer with a fixed pattern.
 */
function mockGetRandomValues(fillByte: number) {
  return vi
    .spyOn(globalThis.crypto, 'getRandomValues')
    .mockImplementation(<T extends ArrayBufferView | null>(array: T): T => {
      if (array && 'byteLength' in array) {
        const view = new Uint8Array(
          (array as unknown as ArrayBufferView).buffer,
          (array as unknown as ArrayBufferView).byteOffset,
          (array as unknown as ArrayBufferView).byteLength,
        );
        view.fill(fillByte);
      }
      return array;
    });
}

// ---------------------------------------------------------------------------
// Module surface sanity
// ---------------------------------------------------------------------------
describe('commitRevealCrypto module surface', () => {
  it('exposes the expected functions', () => {
    expect(typeof commitRevealCrypto.buildCommitmentPreimage).toBe('function');
    expect(typeof commitRevealCrypto.computeVoteCommitment).toBe('function');
    expect(typeof commitRevealCrypto.generateSalt).toBe('function');
  });
});

// ---------------------------------------------------------------------------
// Shared cross-language test vectors
// ---------------------------------------------------------------------------
describe('shared Rust test vectors', () => {
  it('loads at least one vector from the shared fixture', () => {
    expect(Array.isArray(vectors)).toBe(true);
    expect(vectors.length).toBeGreaterThan(0);
  });

  it.each(vectors.map((v, i) => [v.name ?? `vector-${i}`, v] as const))(
    'matches preimage and commitment byte-for-byte: %s',
    async (_name, vector) => {
      const saltBytes = hexToBytes(vector.saltHex);

      const preimage = await commitRevealCrypto.buildCommitmentPreimage(
        vector.caseId,
        vector.vote as any,
        saltBytes,
      );

      const preimageHex =
        typeof preimage === 'string' ? preimage : bytesToHex(preimage as Uint8Array);
      expect(preimageHex.toLowerCase()).toBe(vector.expectedPreimageHex.toLowerCase());

      const commitment = await commitRevealCrypto.computeVoteCommitment(
        vector.caseId,
        vector.vote as any,
        saltBytes,
      );

      const commitmentHex =
        typeof commitment === 'string'
          ? commitment
          : bytesToHex(commitment as Uint8Array);
      expect(commitmentHex.toLowerCase()).toBe(vector.expectedCommitmentHex.toLowerCase());
    },
  );
});

// ---------------------------------------------------------------------------
// Salt generation & validation
// ---------------------------------------------------------------------------
describe('salt generation and validation', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('generateSalt returns 32 random bytes', async () => {
    const salt = await commitRevealCrypto.generateSalt();
    const bytes = typeof salt === 'string' ? hexToBytes(salt) : (salt as Uint8Array);
    expect(bytes.length).toBe(SALT_BYTES);
  });

  it('generateSalt produces distinct salts across calls', async () => {
    const a = await commitRevealCrypto.generateSalt();
    const b = await commitRevealCrypto.generateSalt();
    const hexA = typeof a === 'string' ? a : bytesToHex(a as Uint8Array);
    const hexB = typeof b === 'string' ? b : bytesToHex(b as Uint8Array);
    expect(hexA).not.toBe(hexB);
  });

  it('rejects a salt that is not exactly 32 bytes', async () => {
    const shortSalt = new Uint8Array(16).fill(0xab);
    await expect(
      commitRevealCrypto.computeVoteCommitment('case-1', 'refund', shortSalt),
    ).rejects.toThrow();

    const longSalt = new Uint8Array(64).fill(0xcd);
    await expect(
      commitRevealCrypto.computeVoteCommitment('case-1', 'refund', longSalt),
    ).rejects.toThrow();
  });

  it('rejects malformed hex salts without leaking salt material', async () => {
    const malformed = 'zzzz-not-hex';
    let caught: unknown;
    try {
      await commitRevealCrypto.computeVoteCommitment('case-1', 'refund', malformed as any);
    } catch (err) {
      caught = err;
    }
    expect(caught).toBeInstanceOf(Error);
    assertNoSaltLeak(caught, malformed);
  });
});

// ---------------------------------------------------------------------------
// Encrypted salt backup round-trip
// ---------------------------------------------------------------------------
describe('encrypted salt backup round-trip', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('deterministically encrypts and decrypts a salt backup', async () => {
    // Deterministic randomness for IV/salt derivation.
    mockGetRandomValues(0x42);

    const originalSalt = await commitRevealCrypto.generateSalt();
    const originalHex =
      typeof originalSalt === 'string'
        ? originalSalt
        : bytesToHex(originalSalt as Uint8Array);

    const passphrase = 'correct horse battery staple';

    const encrypted = await commitRevealCrypto.encryptSaltBackup(
      originalSalt as any,
      passphrase,
    );

    const decrypted = await commitRevealCrypto.decryptSaltBackup(
      encrypted as any,
      passphrase,
    );

    const decryptedHex =
      typeof decrypted === 'string'
        ? decrypted
        : bytesToHex(decrypted as Uint8Array);

    expect(decryptedHex.toLowerCase()).toBe(originalHex.toLowerCase());
  });

  it('produces identical ciphertext for identical inputs under fixed randomness', async () => {
    mockGetRandomValues(0x11);
    const salt = new Uint8Array(SALT_BYTES).fill(0x07);
    const passphrase = 'fixed-passphrase';

    const first = await commitRevealCrypto.encryptSaltBackup(salt as any, passphrase);
    vi.restoreAllMocks();
    mockGetRandomValues(0x11);
    const second = await commitRevealCrypto.encryptSaltBackup(salt as any, passphrase);

    const serialize = (v: unknown) =>
      typeof v === 'string' ? v : JSON.stringify(v, (_k, val) =>
        val instanceof Uint8Array ? bytesToHex(val) : val,
      );

    expect(serialize(first)).toBe(serialize(second));
  });
});

// ---------------------------------------------------------------------------
// Negative / tamper tests
// ---------------------------------------------------------------------------
describe('negative and tamper resistance', () => {
  const passphrase = 'super-secret-passphrase';
  let saltHex: string;
  let saltBytes: Uint8Array;

  beforeEach(() => {
    saltBytes = new Uint8Array(SALT_BYTES);
    for (let i = 0; i < SALT_BYTES; i++) saltBytes[i] = i + 1;
    saltHex = bytesToHex(saltBytes);
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('rejects decryption with the wrong passphrase without leaking salt', async () => {
    const encrypted = await commitRevealCrypto.encryptSaltBackup(
      saltBytes as any,
      passphrase,
    );

    let caught: unknown;
    try {
      await commitRevealCrypto.decryptSaltBackup(encrypted as any, 'wrong-passphrase');
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(Error);
    assertNoSaltLeak(caught, saltHex);
  });

  it('rejects tampered ciphertext without leaking salt', async () => {
    const encrypted = await commitRevealCrypto.encryptSaltBackup(
      saltBytes as any,
      passphrase,
    );

    // Flip a byte in the serialized ciphertext payload.
    let tampered: any;
    if (typeof encrypted === 'string') {
      const bytes = hexToBytes(encrypted);
      bytes[bytes.length - 1] ^= 0xff;
      tampered = bytesToHex(bytes);
    } else if (encrypted instanceof Uint8Array) {
      const copy = new Uint8Array(encrypted);
      copy[copy.length - 1] ^= 0xff;
      tampered = copy;
    } else {
      // Object form: mutate the ciphertext field.
      tampered = { ...(encrypted as Record<string, unknown>) };
      const ctKey = ['ciphertext', 'cipherText', 'data', 'payload'].find(
        (k) => k in tampered,
      );
      if (ctKey) {
        const val = tampered[ctKey];
        if (typeof val === 'string') {
          const bytes = hexToBytes(val);
          bytes[bytes.length - 1] ^= 0xff;
          tampered[ctKey] = bytesToHex(bytes);
        } else if (val instanceof Uint8Array) {
          const copy = new Uint8Array(val);
          copy[copy.length - 1] ^= 0xff;
          tampered[ctKey] = copy;
        }
      }
    }

    let caught: unknown;
    try {
      await commitRevealCrypto.decryptSaltBackup(tampered, passphrase);
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(Error);
    assertNoSaltLeak(caught, saltHex);
  });

  it('rejects malformed hex salt input without leaking salt', async () => {
    const malformed = '0x1234'; // wrong length / malformed
    let caught: unknown;
    try {
      await commitRevealCrypto.computeVoteCommitment('case-1', 'refund', malformed as any);
    } catch (err) {
      caught = err;
    }
    expect(caught).toBeInstanceOf(Error);
    assertNoSaltLeak(caught, malformed);
  });

  it('prevents cross-case replay: commitment for one caseId does not verify for another', async () => {
    const caseA = 'case-alpha';
    const caseB = 'case-beta';
    const vote = 'refund';

    const commitmentA = await commitRevealCrypto.computeVoteCommitment(
      caseA,
      vote,
      saltBytes,
    );
    const commitmentB = await commitRevealCrypto.computeVoteCommitment(
      caseB,
      vote,
      saltBytes,
    );

    const hexA =
      typeof commitmentA === 'string'
        ? commitmentA
        : bytesToHex(commitmentA as Uint8Array);
    const hexB =
      typeof commitmentB === 'string'
        ? commitmentB
        : bytesToHex(commitmentB as Uint8Array);

    // Commitments must differ across case IDs.
    expect(hexA.toLowerCase()).not.toBe(hexB.toLowerCase());

    // If a verify helper exists, it must reject the cross-case replay.
    const verifyFn =
      (commitRevealCrypto as any).verifyVoteCommitment ??
      (commitRevealCrypto as any).verifyCommitment;

    if (typeof verifyFn === 'function') {
      const result = await verifyFn(caseB, vote, saltBytes, commitmentA);
      expect(result).toBe(false);
    }
  });
});