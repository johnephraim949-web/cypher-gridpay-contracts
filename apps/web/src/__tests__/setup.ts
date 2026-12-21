import '@testing-library/jest-dom'
import { webcrypto } from 'node:crypto'

// Ensure WebCrypto (crypto.subtle and crypto.getRandomValues) is available in
// the Node/jsdom Vitest environment before any test module is evaluated.
const globalCrypto = (globalThis as { crypto?: Crypto }).crypto

if (!globalCrypto || !globalCrypto.subtle || typeof globalCrypto.getRandomValues !== 'function') {
  const resolved = (globalCrypto ?? webcrypto) as Crypto

  if (!resolved.subtle) {
    Object.defineProperty(resolved, 'subtle', {
      value: webcrypto.subtle,
      configurable: true,
      writable: true,
    })
  }

  if (typeof resolved.getRandomValues !== 'function') {
    Object.defineProperty(resolved, 'getRandomValues', {
      value: webcrypto.getRandomValues.bind(webcrypto),
      configurable: true,
      writable: true,
    })
  }

  Object.defineProperty(globalThis, 'crypto', {
    value: resolved,
    configurable: true,
    writable: true,
  })
}
</｜｜DSML｜｜ parameter>