import path from 'node:path'
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

const STELLAR_SDK_PACKAGES = [
  '@stellar/stellar-sdk',
  '@stellar/stellar-base',
  '@stellar/js-xdr',
  '@stellar/stellar-sdk/',
  'stellar-base',
  'js-xdr',
  'sodium-native',
  'tweetnacl',
  'bignumber.js',
  'lodash',
  'axios',
  'eventsource',
  'toml',
  'urijs',
]

const REACT_VENDOR_PACKAGES = [
  'react',
  'react-dom',
  'react-router',
  'react-router-dom',
  'scheduler',
]

function matchesPackage(id: string, packages: string[]): boolean {
  const normalized = id.replace(/\\/g, '/')
  return packages.some((pkg) => {
    const marker = `/node_modules/${pkg}`
    return (
      normalized.includes(marker) &&
      (normalized.endsWith(marker) ||
        normalized.includes(`${marker}/`) ||
        normalized.includes(`${marker}.`))
    )
  })
}

export default defineConfig({
  plugins: [react()],
  resolve: {
    dedupe: ['@stellar/stellar-sdk', 'react', 'react-dom'],
    alias: {
      '@': path.resolve(__dirname, './src'),
    },
  },
  define: {
    // @stellar/stellar-sdk v17 expects a Node-style Buffer global in the browser.
    // Provide a safe fallback so modules that reference `Buffer` at import time
    // do not throw before the polyfill is attached.
    'globalThis.Buffer': 'globalThis.Buffer',
  },
  optimizeDeps: {
    // Pre-bundle the SDK so its CJS/ESM interop is resolved at dev time and
    // dynamic import() of the SDK does not rely on runtime eval-based codegen.
    include: ['@stellar/stellar-sdk'],
    esbuildOptions: {
      // Ensure Buffer is available when esbuild pre-bundles the SDK.
      define: {
        global: 'globalThis',
      },
    },
  },
  build: {
    target: 'es2020',
    sourcemap: false,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (!id.includes('node_modules')) {
            return undefined
          }

          if (matchesPackage(id, STELLAR_SDK_PACKAGES)) {
            return 'stellar-sdk'
          }

          if (matchesPackage(id, REACT_VENDOR_PACKAGES)) {
            return 'react-vendor'
          }

          return undefined
        },
      },
    },
  },
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/__tests__/setup.ts'],
    include: ['src/**/*.{test,spec}.?(c|m)[jt]s?(x)'],
  },
})