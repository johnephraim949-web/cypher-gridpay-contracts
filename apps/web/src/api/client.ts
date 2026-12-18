export type HttpMethod = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'

export interface ApiError extends Error {
  status?: number
  code?: string
  requestId?: string
  retryAfterMs?: number
}

export class ApiError extends Error {
  status?: number
  code?: string
  requestId?: string
  retryAfterMs?: number

  constructor(
    message: string,
    options: { status?: number; code?: string; requestId?: string; retryAfterMs?: number } = {},
  ) {
    super(message)
    this.name = 'ApiError'
    this.status = options.status
    this.code = options.code
    this.requestId = options.requestId
    this.retryAfterMs = options.retryAfterMs
    Object.setPrototypeOf(this, ApiError.prototype)
  }
}

export interface AuthCredentials {
  token?: string
  apiKey?: string
}

export type AuthProvider = () => AuthCredentials | Promise<AuthCredentials> | null | undefined

export interface RetryPolicy {
  /** Maximum number of retry attempts (not counting the initial request). */
  maxRetries: number
  /** Base delay in milliseconds for exponential backoff. */
  baseDelayMs: number
  /** Maximum delay in milliseconds for a single backoff wait. */
  maxDelayMs: number
  /** HTTP statuses eligible for retry. */
  retryableStatuses: number[]
}

export interface ApiClientOptions {
  baseUrl?: string
  isProduction?: boolean
  /** Default per-request timeout in milliseconds. */
  timeoutMs?: number
  /** Pluggable provider for bearer tokens / API keys. */
  authProvider?: AuthProvider
  /** Retry policy for transient failures. */
  retryPolicy?: Partial<RetryPolicy>
  /** Optional request ID generator (useful for tests). */
  requestIdGenerator?: () => string
}

export interface RequestOptions {
  method?: HttpMethod
  body?: unknown
  headers?: Record<string, string>
  /** Per-request timeout override in milliseconds. */
  timeoutMs?: number
  /** Caller-supplied abort controller, linked to the internal timeout signal. */
  signal?: AbortSignal
  /** Per-request retry policy override. */
  retryPolicy?: Partial<RetryPolicy>
}

const DEFAULT_TIMEOUT_MS = 15_000

const DEFAULT_RETRY_POLICY: RetryPolicy = {
  maxRetries: 3,
  baseDelayMs: 250,
  maxDelayMs: 5_000,
  retryableStatuses: [429, 502, 503, 504],
}

const SENSITIVE_HEADERS = ['authorization', 'x-api-key', 'cookie', 'set-cookie']

function generateRequestId(): string {
  const cryptoObj = (globalThis as { crypto?: Crypto }).crypto
  if (cryptoObj && typeof cryptoObj.randomUUID === 'function') {
    return cryptoObj.randomUUID()
  }
  return `req-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
}

function parseRetryAfter(headerValue: string | null): number | undefined {
  if (!headerValue) return undefined
  const trimmed = headerValue.trim()
  if (trimmed === '') return undefined

  // Numeric seconds form.
  const seconds = Number(trimmed)
  if (Number.isFinite(seconds) && seconds >= 0) {
    return Math.round(seconds * 1000)
  }

  // HTTP-date form.
  const dateMs = Date.parse(trimmed)
  if (!Number.isNaN(dateMs)) {
    return Math.max(0, dateMs - Date.now())
  }
  return undefined
}

function computeBackoffDelay(attempt: number, policy: RetryPolicy): number {
  const exponential = Math.min(policy.maxDelayMs, policy.baseDelayMs * 2 ** attempt)
  // Full jitter: random value in [0, exponential].
  return Math.round(Math.random() * exponential)
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(signal.reason ?? new DOMException('Aborted', 'AbortError'))
      return
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort)
      resolve()
    }, ms)
    const onAbort = () => {
      clearTimeout(timer)
      reject(signal?.reason ?? new DOMException('Aborted', 'AbortError'))
    }
    signal?.addEventListener('abort', onAbort, { once: true })
  })
}

function isAbortError(error: unknown): boolean {
  if (!error || typeof error !== 'object') return false
  const name = (error as { name?: string }).name
  return name === 'AbortError' || name === 'TimeoutError'
}

function redactHeaders(headers: Record<string, string>): Record<string, string> {
  const redacted: Record<string, string> = {}
  for (const [key, value] of Object.entries(headers)) {
    if (SENSITIVE_HEADERS.includes(key.toLowerCase())) {
      redacted[key] = '[REDACTED]'
    } else {
      redacted[key] = value
    }
  }
  return redacted
}

export class ApiClient {
  protected baseUrl: string
  protected isProduction: boolean
  protected timeoutMs: number
  protected authProvider?: AuthProvider
  protected retryPolicy: RetryPolicy
  protected requestIdGenerator: () => string

  constructor(baseUrlOrOptions: string | ApiClientOptions = '', isProduction = false) {
    const options: ApiClientOptions =
      typeof baseUrlOrOptions === 'string'
        ? { baseUrl: baseUrlOrOptions, isProduction }
        : baseUrlOrOptions

    this.baseUrl = options.baseUrl ?? ''
    this.isProduction = options.isProduction ?? false
    this.timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS
    this.authProvider = options.authProvider
    this.retryPolicy = { ...DEFAULT_RETRY_POLICY, ...(options.retryPolicy ?? {}) }
    this.requestIdGenerator = options.requestIdGenerator ?? generateRequestId
  }

  /** Replace the auth provider at runtime (e.g. after login/logout). */
  setAuthProvider(provider: AuthProvider | undefined): void {
    this.authProvider = provider
  }

  protected async resolveAuthHeaders(): Promise<Record<string, string>> {
    if (!this.authProvider) return {}
    let credentials: AuthCredentials | null | undefined
    try {
      credentials = await this.authProvider()
    } catch {
      // Never surface provider errors with sensitive details.
      return {}
    }
    const authHeaders: Record<string, string> = {}
    if (credentials?.token) {
      authHeaders['Authorization'] = `Bearer ${credentials.token}`
    }
    if (credentials?.apiKey) {
      authHeaders['X-API-Key'] = credentials.apiKey
    }
    return authHeaders
  }

  protected shouldRetry(
    method: HttpMethod,
    status: number,
    headers: Record<string, string>,
    policy: RetryPolicy,
  ): boolean {
    if (!policy.retryableStatuses.includes(status)) return false
    if (method === 'GET') return true
    // Non-idempotent requests are only retried when explicitly idempotent.
    const hasIdempotencyKey = Object.keys(headers).some(
      (key) => key.toLowerCase() === 'idempotency-key' && headers[key].trim() !== '',
    )
    return hasIdempotencyKey
  }

  protected async request<T>(path: string, options: RequestOptions = {}): Promise<T> {
    const { method = 'GET', body, headers = {}, timeoutMs, signal } = options
    const policy: RetryPolicy = { ...this.retryPolicy, ...(options.retryPolicy ?? {}) }
    const effectiveTimeout = timeoutMs ?? this.timeoutMs
    const url = this.baseUrl + path
    const requestId = this.requestIdGenerator()

    const authHeaders = await this.resolveAuthHeaders()
    const baseHeaders: Record<string, string> = {
      'Content-Type': 'application/json',
      'X-Request-Id': requestId,
      ...authHeaders,
      ...headers,
    }
    // Ensure a caller-supplied X-Request-Id is preserved for correlation.
    if (!Object.keys(headers).some((key) => key.toLowerCase() === 'x-request-id')) {
      baseHeaders['X-Request-Id'] = requestId
    }

    let attempt = 0
    // eslint-disable-next-line no-constant-condition
    while (true) {
      const controller = new AbortController()
      let timedOut = false

      const onCallerAbort = () => controller.abort(signal?.reason)
      if (signal) {
        if (signal.aborted) {
          controller.abort(signal.reason)
        } else {
          signal.addEventListener('abort', onCallerAbort, { once: true })
        }
      }

      const timeoutHandle = setTimeout(() => {
        timedOut = true
        controller.abort(new DOMException('Request timed out', 'TimeoutError'))
      }, effectiveTimeout)

      try {
        const res = await fetch(url, {
          method,
          headers: baseHeaders,
          body: body !== undefined && body !== null ? JSON.stringify(body) : undefined,
          signal: controller.signal,
        })

        if (!res.ok) {
          const retryAfterMs = parseRetryAfter(res.headers.get('Retry-After'))
          const canRetry =
            attempt < policy.maxRetries && this.shouldRetry(method, res.status, baseHeaders, policy)

          if (canRetry) {
            const delay =
              retryAfterMs !== undefined
                ? Math.min(policy.maxDelayMs, retryAfterMs)
                : computeBackoffDelay(attempt, policy)
            attempt += 1
            await sleep(delay, signal)
            continue
          }

          const err = new ApiError(`API error ${res.status}: ${res.statusText}`, {
            status: res.status,
            requestId,
            retryAfterMs,
          })
          try {
            const errorBody = await res.json()
            err.code = errorBody?.code
            err.message = errorBody?.error ?? err.message
          } catch {
            // ignore non-json error bodies
          }
          throw err
        }

        if (res.status === 204) return undefined as T
        return (await res.json()) as T
      } catch (error) {
        if (error instanceof ApiError) throw error

        if (isAbortError(error)) {
          if (timedOut) {
            throw new ApiError(`Request timed out after ${effectiveTimeout}ms`, {
              status: 408,
              code: 'REQUEST_TIMEOUT',
              requestId,
            })
          }
          throw new ApiError('Request aborted', {
            status: 499,
            code: 'REQUEST_ABORTED',
            requestId,
          })
        }

        // Network-level failure: retry for idempotent requests.
        const canRetryNetwork =
          attempt < policy.maxRetries && this.shouldRetry(method, 503, baseHeaders, policy)
        if (canRetryNetwork) {
          const delay = computeBackoffDelay(attempt, policy)
          attempt += 1
          await sleep(delay, signal)
          continue
        }

        const message =
          error instanceof Error ? error.message : 'Network request failed'
        throw new ApiError(message, {
          status: 0,
          code: 'NETWORK_ERROR',
          requestId,
        })
      } finally {
        clearTimeout(timeoutHandle)
        if (signal) {
          signal.removeEventListener('abort', onCallerAbort)
        }
      }
    }
  }

  /** Exposed for diagnostics; sensitive headers are always redacted. */
  protected describeRequest(path: string, headers: Record<string, string>): string {
    return `${this.baseUrl}${path} ${JSON.stringify(redactHeaders(headers))}`
  }
}