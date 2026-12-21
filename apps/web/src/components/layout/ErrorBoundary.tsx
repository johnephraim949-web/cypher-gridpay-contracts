import React from 'react';

export interface ErrorBoundaryProps {
  children: React.ReactNode;
  /** Optional custom fallback renderer. Receives the error, correlation ID, and a reset callback. */
  fallback?: (error: Error, correlationId: string, reset: () => void) => React.ReactNode;
  /** Optional callback invoked when an error is caught. */
  onError?: (error: Error, errorInfo: React.ErrorInfo, correlationId: string) => void;
  /** Optional label describing the boundary scope (e.g. route path). */
  scope?: string;
}

interface ErrorBoundaryState {
  hasError: boolean;
  error: Error | null;
  correlationId: string | null;
}

function generateCorrelationId(): string {
  try {
    if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
      return crypto.randomUUID();
    }
  } catch {
    // fall through to manual generation
  }
  const random = Math.random().toString(36).slice(2, 10);
  const timestamp = Date.now().toString(36);
  return `err-${timestamp}-${random}`;
}

export class ErrorBoundary extends React.Component<ErrorBoundaryProps, ErrorBoundaryState> {
  constructor(props: ErrorBoundaryProps) {
    super(props);
    this.state = { hasError: false, error: null, correlationId: null };
    this.handleReset = this.handleReset.bind(this);
  }

  static getDerivedStateFromError(error: Error): Partial<ErrorBoundaryState> {
    return {
      hasError: true,
      error,
      correlationId: generateCorrelationId(),
    };
  }

  componentDidCatch(error: Error, errorInfo: React.ErrorInfo): void {
    const correlationId = this.state.correlationId ?? generateCorrelationId();
    // Log with correlation ID so operators can trace the failure.
    // eslint-disable-next-line no-console
    console.error(
      `[ErrorBoundary${this.props.scope ? `:${this.props.scope}` : ''}] correlationId=${correlationId}`,
      error,
      errorInfo,
    );
    this.props.onError?.(error, errorInfo, correlationId);
  }

  handleReset(): void {
    this.setState({ hasError: false, error: null, correlationId: null });
  }

  render(): React.ReactNode {
    const { hasError, error, correlationId } = this.state;
    const { children, fallback } = this.props;

    if (!hasError || !error) {
      return children;
    }

    const cid = correlationId ?? generateCorrelationId();

    if (fallback) {
      return fallback(error, cid, this.handleReset);
    }

    return (
      <div
        role="alert"
        aria-live="assertive"
        data-testid="error-boundary-fallback"
        className="flex min-h-[320px] w-full flex-col items-center justify-center gap-4 rounded-lg border border-red-200 bg-red-50 p-8 text-center"
      >
        <div className="flex flex-col items-center gap-2">
          <h2 className="text-lg font-semibold text-red-800">Something went wrong</h2>
          <p className="max-w-md text-sm text-red-700">
            This page encountered an unexpected error. Your wallet connection and notifications are
            unaffected.
          </p>
        </div>

        <div className="rounded-md bg-white px-3 py-2 font-mono text-xs text-red-900 shadow-sm">
          <span className="font-semibold">Correlation ID:</span> {cid}
        </div>

        {error.message ? (
          <p className="max-w-md break-words text-xs text-red-600">{error.message}</p>
        ) : null}

        <button
          type="button"
          onClick={this.handleReset}
          data-testid="error-boundary-retry"
          className="rounded-md bg-red-600 px-4 py-2 text-sm font-medium text-white transition-colors hover:bg-red-700 focus:outline-none focus:ring-2 focus:ring-red-500 focus:ring-offset-2"
        >
          Retry
        </button>
      </div>
    );
  }
}

export default ErrorBoundary;