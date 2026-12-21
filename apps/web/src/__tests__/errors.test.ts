import { describe, it, expect } from 'vitest';
import { decodeGridPayError } from '@cypher-gridpay/contracts-sdk';
import {
  decodeContractError,
  getErrorPresentation,
  type GridPayErrorCategory,
} from '../utils/errors';

describe('utils/errors – SDK delegation', () => {
  describe('Payment domain', () => {
    it('decodes a representative payment error with exact SDK message and remediation', () => {
      const code = 1;
      const sdk = decodeGridPayError(code);
      const result = decodeContractError(code);

      expect(result).toBeDefined();
      expect(result.message).toBe(sdk.message);
      expect(result.remediation).toBe(sdk.remediation);
      expect(result.category).toBe(sdk.category);
    });

    it('decodes all payment error codes exposed by the SDK catalog', () => {
      const paymentCodes = [1, 2, 3, 4, 5];
      for (const code of paymentCodes) {
        const sdk = decodeGridPayError(code);
        const result = decodeContractError(code);
        expect(result.message).toBe(sdk.message);
        expect(result.remediation).toBe(sdk.remediation);
        expect(result.category).toBe(sdk.category);
      }
    });
  });

  describe('Escrow domain', () => {
    it('decodes a representative escrow error with exact SDK message and remediation', () => {
      const code = 100;
      const sdk = decodeGridPayError(code);
      const result = decodeContractError(code);

      expect(result.message).toBe(sdk.message);
      expect(result.remediation).toBe(sdk.remediation);
      expect(result.category).toBe(sdk.category);
    });

    it('decodes all escrow error codes exposed by the SDK catalog', () => {
      const escrowCodes = [100, 101, 102, 103, 104];
      for (const code of escrowCodes) {
        const sdk = decodeGridPayError(code);
        const result = decodeContractError(code);
        expect(result.message).toBe(sdk.message);
        expect(result.remediation).toBe(sdk.remediation);
        expect(result.category).toBe(sdk.category);
      }
    });
  });

  describe('Refund domain', () => {
    it('decodes a representative refund error with exact SDK message and remediation', () => {
      const code = 200;
      const sdk = decodeGridPayError(code);
      const result = decodeContractError(code);

      expect(result.message).toBe(sdk.message);
      expect(result.remediation).toBe(sdk.remediation);
      expect(result.category).toBe(sdk.category);
    });

    it('decodes all refund error codes exposed by the SDK catalog', () => {
      const refundCodes = [200, 201, 202, 203, 204];
      for (const code of refundCodes) {
        const sdk = decodeGridPayError(code);
        const result = decodeContractError(code);
        expect(result.message).toBe(sdk.message);
        expect(result.remediation).toBe(sdk.remediation);
        expect(result.category).toBe(sdk.category);
      }
    });
  });

  describe('Admin domain', () => {
    it('decodes a representative admin error with exact SDK message and remediation', () => {
      const code = 300;
      const sdk = decodeGridPayError(code);
      const result = decodeContractError(code);

      expect(result.message).toBe(sdk.message);
      expect(result.remediation).toBe(sdk.remediation);
      expect(result.category).toBe(sdk.category);
    });

    it('decodes all admin error codes exposed by the SDK catalog', () => {
      const adminCodes = [300, 301, 302, 303, 304];
      for (const code of adminCodes) {
        const sdk = decodeGridPayError(code);
        const result = decodeContractError(code);
        expect(result.message).toBe(sdk.message);
        expect(result.remediation).toBe(sdk.remediation);
        expect(result.category).toBe(sdk.category);
      }
    });
  });

  describe('Unknown / future error codes', () => {
    it('falls back gracefully for an unknown numeric code without throwing', () => {
      const unknownCode = 999_999;
      expect(() => decodeContractError(unknownCode)).not.toThrow();

      const result = decodeContractError(unknownCode);
      expect(result).toBeDefined();
      expect(typeof result.message).toBe('string');
      expect(result.message.length).toBeGreaterThan(0);
      expect(result.category).toBe('unknown');
    });

    it('falls back gracefully for a negative code without throwing', () => {
      expect(() => decodeContractError(-1)).not.toThrow();
      const result = decodeContractError(-1);
      expect(result.category).toBe('unknown');
    });

    it('falls back gracefully for zero without throwing', () => {
      expect(() => decodeContractError(0)).not.toThrow();
      const result = decodeContractError(0);
      expect(result).toBeDefined();
      expect(typeof result.message).toBe('string');
    });
  });

  describe('Raw Soroban host errors', () => {
    it('handles BudgetExceeded host trap without throwing', () => {
      expect(() => decodeContractError('BudgetExceeded')).not.toThrow();
      const result = decodeContractError('BudgetExceeded');
      expect(result).toBeDefined();
      expect(typeof result.message).toBe('string');
      expect(result.message.length).toBeGreaterThan(0);
      expect(result.category).toBe('host');
    });

    it('handles ArchivedEntry host trap without throwing', () => {
      expect(() => decodeContractError('ArchivedEntry')).not.toThrow();
      const result = decodeContractError('ArchivedEntry');
      expect(result).toBeDefined();
      expect(typeof result.message).toBe('string');
      expect(result.message.length).toBeGreaterThan(0);
      expect(result.category).toBe('host');
    });

    it('handles arbitrary raw host error strings without throwing', () => {
      const rawHostErrors = [
        'BudgetExceeded',
        'ArchivedEntry',
        'InvalidAction',
        'WasmVmError',
        'SomeFutureHostTrap',
      ];
      for (const raw of rawHostErrors) {
        expect(() => decodeContractError(raw)).not.toThrow();
        const result = decodeContractError(raw);
        expect(result).toBeDefined();
        expect(typeof result.message).toBe('string');
        expect(result.message.length).toBeGreaterThan(0);
      }
    });

    it('handles null and undefined inputs without throwing', () => {
      expect(() => decodeContractError(null)).not.toThrow();
      expect(() => decodeContractError(undefined)).not.toThrow();
      const nullResult = decodeContractError(null);
      const undefinedResult = decodeContractError(undefined);
      expect(nullResult.category).toBe('unknown');
      expect(undefinedResult.category).toBe('unknown');
    });
  });

  describe('UI presentation metadata', () => {
    it('layers presentation metadata on top of SDK categories', () => {
      const presentation = getErrorPresentation(1);
      expect(presentation).toBeDefined();
      expect(presentation.severity).toBeDefined();
      expect(['error', 'warning', 'info']).toContain(presentation.severity);
    });

    it('provides a fallback presentation for unknown codes', () => {
      const presentation = getErrorPresentation(999_999);
      expect(presentation).toBeDefined();
      expect(presentation.severity).toBeDefined();
    });

    it('provides a fallback presentation for host errors', () => {
      const presentation = getErrorPresentation('BudgetExceeded');
      expect(presentation).toBeDefined();
      expect(presentation.severity).toBeDefined();
    });

    it('maps every SDK category to a valid UI severity', () => {
      const categories: GridPayErrorCategory[] = [
        'payment',
        'escrow',
        'refund',
        'admin',
        'host',
        'unknown',
      ];
      for (const category of categories) {
        const presentation = getErrorPresentation(category);
        expect(presentation).toBeDefined();
        expect(['error', 'warning', 'info']).toContain(presentation.severity);
      }
    });
  });
});