import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  ApiClient,
  ApiError,
  createApiClient,
  type AuthProvider,
} from '../api/client';

type FetchMock = ReturnType<typeof vi.fn>;

const originalFetch = globalThis.fetch;

function jsonResponse(
  body: unknown,
  init: { status?: number; headers?: Record<string, string> } = {},
): Response {
  const { status = 200, headers = {} } = init;
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json', ...headers },
  });
}

function installFetchMock(): FetchMock {
  const mock = vi.fn();
  globalThis.fetch = mock as unknown as typeof fetch;
  return mock;
}

describe('ApiClient', () => {
  let fetchMock: FetchMock;

  beforeEach(() => {
    fetchMock = installFetchMock();
  });

  afterEach(() => {
    globalThis.fetch = originalFetch;
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  describe('auth headers and correlation id', () => {
    it('attaches bearer token from the auth provider', async () => {
      fetchMock.mockResolvedValueOnce(jsonResponse({ ok: true }));

      const authProvider: AuthProvider = {
        getToken: () => 'secret-token',
      };

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        authProvider,
      });

      await client.get('/merchants');

      expect(fetchMock).toHaveBeenCalledTimes(1);
      const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
      expect(url).toBe('https://api.example.com/merchants');
      const headers = new Headers(init.headers);
      expect(headers.get('Authorization')).toBe('Bearer secret-token');
    });

    it('attaches API key header when provider supplies one', async () => {
      fetchMock.mockResolvedValueOnce(jsonResponse({ ok: true }));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        authProvider: {
          getApiKey: () => 'api-key-123',
        },
      });

      await client.get('/merchants');

      const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
      const headers = new Headers(init.headers);
      expect(headers.get('X-API-Key')).toBe('api-key-123');
    });

    it('attaches a unique X-Request-Id header per request', async () => {
      fetchMock
        .mockResolvedValueOnce(jsonResponse({ ok: true }))
        .mockResolvedValueOnce(jsonResponse({ ok: true }));

      const client = new ApiClient({ baseUrl: 'https://api.example.com' });

      await client.get('/a');
      await client.get('/b');

      const headersA = new Headers(
        (fetchMock.mock.calls[0] as [string, RequestInit])[1].headers,
      );
      const headersB = new Headers(
        (fetchMock.mock.calls[1] as [string, RequestInit])[1].headers,
      );

      const idA = headersA.get('X-Request-Id');
      const idB = headersB.get('X-Request-Id');

      expect(idA).toBeTruthy();
      expect(idB).toBeTruthy();
      expect(idA).not.toBe(idB);
    });

    it('never logs authorization headers or API keys on errors', async () => {
      const consoleError = vi
        .spyOn(console, 'error')
        .mockImplementation(() => undefined);
      const consoleLog = vi
        .spyOn(console, 'log')
        .mockImplementation(() => undefined);
      const consoleWarn = vi
        .spyOn(console, 'warn')
        .mockImplementation(() => undefined);

      fetchMock.mockRejectedValueOnce(new Error('network down'));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        authProvider: {
          getToken: () => 'super-secret-token',
          getApiKey: () => 'super-secret-key',
        },
      });

      await expect(client.get('/merchants')).rejects.toBeInstanceOf(ApiError);

      const logged = [
        ...consoleError.mock.calls,
        ...consoleLog.mock.calls,
        ...consoleWarn.mock.calls,
      ]
        .flat()
        .map((arg) => (typeof arg === 'string' ? arg : JSON.stringify(arg)))
        .join(' ');

      expect(logged).not.toContain('super-secret-token');
      expect(logged).not.toContain('super-secret-key');
    });
  });

  describe('timeouts', () => {
    it('aborts the request when the configured timeout elapses', async () => {
      vi.useFakeTimers();

      fetchMock.mockImplementationOnce(
        (_url: string, init: RequestInit) =>
          new Promise((_resolve, reject) => {
            const signal = init.signal;
            if (!signal) {
              return;
            }
            signal.addEventListener('abort', () => {
              reject(
                new DOMException('The operation was aborted.', 'AbortError'),
              );
            });
          }),
      );

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        timeoutMs: 1000,
        retry: { maxRetries: 0 },
      });

      const promise = client.get('/slow');
      const assertion = expect(promise).rejects.toMatchObject({
        name: 'ApiError',
      });

      await vi.advanceTimersByTimeAsync(1100);
      await assertion;

      const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
      expect(init.signal).toBeDefined();
      expect(init.signal?.aborted).toBe(true);
    });

    it('passes an AbortSignal to fetch', async () => {
      fetchMock.mockResolvedValueOnce(jsonResponse({ ok: true }));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        timeoutMs: 5000,
      });

      await client.get('/fast');

      const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
      expect(init.signal).toBeInstanceOf(AbortSignal);
    });
  });

  describe('retries', () => {
    it('retries GET on 429 and honors Retry-After', async () => {
      vi.useFakeTimers();

      fetchMock
        .mockResolvedValueOnce(
          jsonResponse(
            { code: 'RATE_LIMITED', message: 'Too many requests' },
            { status: 429, headers: { 'Retry-After': '1' } },
          ),
        )
        .mockResolvedValueOnce(jsonResponse({ ok: true }));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        retry: { maxRetries: 2, baseDelayMs: 10, maxDelayMs: 5000 },
      });

      const promise = client.get('/merchants');

      // Should not have retried before Retry-After elapses.
      await vi.advanceTimersByTimeAsync(500);
      expect(fetchMock).toHaveBeenCalledTimes(1);

      await vi.advanceTimersByTimeAsync(1000);
      const result = await promise;

      expect(result).toEqual({ ok: true });
      expect(fetchMock).toHaveBeenCalledTimes(2);
    });

    it('retries GET on 503 and eventually succeeds', async () => {
      vi.useFakeTimers();

      fetchMock
        .mockResolvedValueOnce(jsonResponse({}, { status: 503 }))
        .mockResolvedValueOnce(jsonResponse({}, { status: 503 }))
        .mockResolvedValueOnce(jsonResponse({ ok: true }));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        retry: { maxRetries: 3, baseDelayMs: 10, maxDelayMs: 100 },
      });

      const promise = client.get('/merchants');
      await vi.runAllTimersAsync();
      const result = await promise;

      expect(result).toEqual({ ok: true });
      expect(fetchMock).toHaveBeenCalledTimes(3);
    });

    it('does not retry POST requests by default', async () => {
      fetchMock.mockResolvedValueOnce(
        jsonResponse(
          { code: 'RATE_LIMITED', message: 'Too many requests' },
          { status: 429, headers: { 'Retry-After': '1' } },
        ),
      );

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        retry: { maxRetries: 3, baseDelayMs: 10, maxDelayMs: 100 },
      });

      await expect(client.post('/merchants', { name: 'x' })).rejects.toBeInstanceOf(
        ApiError,
      );

      expect(fetchMock).toHaveBeenCalledTimes(1);
    });

    it('retries POST when an Idempotency-Key header is supplied', async () => {
      vi.useFakeTimers();

      fetchMock
        .mockResolvedValueOnce(jsonResponse({}, { status: 503 }))
        .mockResolvedValueOnce(jsonResponse({ id: 'm_1' }));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        retry: { maxRetries: 2, baseDelayMs: 10, maxDelayMs: 100 },
      });

      const promise = client.post(
        '/merchants',
        { name: 'x' },
        { headers: { 'Idempotency-Key': 'idem-123' } },
      );

      await vi.runAllTimersAsync();
      const result = await promise;

      expect(result).toEqual({ id: 'm_1' });
      expect(fetchMock).toHaveBeenCalledTimes(2);
    });

    it('does not retry DELETE requests by default', async () => {
      fetchMock.mockResolvedValueOnce(jsonResponse({}, { status: 503 }));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        retry: { maxRetries: 3, baseDelayMs: 10, maxDelayMs: 100 },
      });

      await expect(client.delete('/merchants/m_1')).rejects.toBeInstanceOf(
        ApiError,
      );

      expect(fetchMock).toHaveBeenCalledTimes(1);
    });
  });

  describe('typed ApiError', () => {
    it('propagates HTTP status and backend error code', async () => {
      fetchMock.mockResolvedValueOnce(
        jsonResponse(
          { code: 'MERCHANT_NOT_FOUND', message: 'Merchant not found' },
          { status: 404 },
        ),
      );

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        retry: { maxRetries: 0 },
      });

      let caught: unknown;
      try {
        await client.get('/merchants/missing');
      } catch (err) {
        caught = err;
      }

      expect(caught).toBeInstanceOf(ApiError);
      const apiError = caught as ApiError;
      expect(apiError.status).toBe(404);
      expect(apiError.code).toBe('MERCHANT_NOT_FOUND');
      expect(apiError.message).toContain('Merchant not found');
    });

    it('wraps network failures in ApiError', async () => {
      fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));

      const client = new ApiClient({
        baseUrl: 'https://api.example.com',
        retry: { maxRetries: 0 },
      });

      await expect(client.get('/merchants')).rejects.toBeInstanceOf(ApiError);
    });
  });

  describe('createApiClient factory', () => {
    it('uses the provided base URL', async () => {
      fetchMock.mockResolvedValueOnce(jsonResponse({ ok: true }));

      const client = createApiClient({
        baseUrl: 'https://live.example.com',
        retry: { maxRetries: 0 },
      });

      await client.get('/health');

      const [url] = fetchMock.mock.calls[0] as [string, RequestInit];
      expect(url).toBe('https://live.example.com/health');
    });
  });
});

describe('merchant API live vs mock mode switching', () => {
  let fetchMock: FetchMock;

  beforeEach(() => {
    fetchMock = installFetchMock();
    vi.resetModules();
  });

  afterEach(() => {
    globalThis.fetch = originalFetch;
    vi.unstubAllEnvs();
    vi.restoreAllMocks();
  });

  it('routes through ApiClient when VITE_API_BASE_URL is set and mock is disabled', async () => {
    vi.stubEnv('VITE_API_BASE_URL', 'https://api.gridpay.test');
    vi.stubEnv('VITE_USE_MOCK_API', 'false');

    fetchMock.mockResolvedValueOnce(
      jsonResponse({ merchants: [{ id: 'm_live', name: 'Live Merchant' }] }),
    );

    const merchantModule = await import('../api/merchant');
    const result = await merchantModule.listMerchants();

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url.startsWith('https://api.gridpay.test')).toBe(true);
    expect(result).toEqual([{ id: 'm_live', name: 'Live Merchant' }]);
  });

  it('uses the mock store when VITE_USE_MOCK_API=true', async () => {
    vi.stubEnv('VITE_API_BASE_URL', 'https://api.gridpay.test');
    vi.stubEnv('VITE_USE_MOCK_API', 'true');

    const merchantModule = await import('../api/merchant');
    const result = await merchantModule.listMerchants();

    expect(fetchMock).not.toHaveBeenCalled();
    expect(Array.isArray(result)).toBe(true);
  });

  it('falls back to the mock store when no base URL is configured', async () => {
    vi.stubEnv('VITE_API_BASE_URL', '');
    vi.stubEnv('VITE_USE_MOCK_API', '');

    const merchantModule = await import('../api/merchant');
    const result = await merchantModule.listMerchants();

    expect(fetchMock).not.toHaveBeenCalled();
    expect(Array.isArray(result)).toBe(true);
  });
});