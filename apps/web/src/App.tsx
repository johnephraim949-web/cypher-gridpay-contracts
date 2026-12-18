import {
  Component,
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useMemo,
  useState,
  type ErrorInfo,
  type ReactNode,
} from 'react'
import {
  BrowserRouter,
  Link,
  Navigate,
  Outlet,
  Route,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from 'react-router-dom'

import { AppShell } from './components/layout/AppShell'
import { TableSkeleton } from './components/ui/TableSkeleton'
import { ProtocolStatusBanner } from './components/protocol/ProtocolStatusBanner'
import { LedgerStatusIndicator } from './components/ledger/LedgerStatusIndicator'
import { NotificationCenter } from './components/notifications/NotificationCenter'
import { CommandPalette } from './components/command/CommandPalette'
import { WalletSelectorModal } from './components/wallet/WalletSelectorModal'

/* -------------------------------------------------------------------------- */
/*                              Lazy route pages                              */
/* -------------------------------------------------------------------------- */

const CheckoutPage = lazy(() => import('./pages/checkout/[sessionId]'))
const MerchantDashboardPage = lazy(() => import('./pages/merchant/DashboardPage'))
const SettingsPage = lazy(() => import('./pages/merchant/SettingsPage'))
const AnalyticsPage = lazy(() => import('./pages/merchant/AnalyticsPage'))
const RefundPolicyStudioPage = lazy(() => import('./pages/merchant/RefundPolicyStudioPage'))
const SplitsPage = lazy(() => import('./pages/merchant/SplitsPage'))
const SubscriptionsPage = lazy(() => import('./pages/merchant/SubscriptionsPage'))
const EscrowListPage = lazy(() => import('./pages/escrow/EscrowListPage'))
const EscrowDetailPage = lazy(() => import('./pages/escrow/EscrowDetailPage'))
const DisputeWorkspacePage = lazy(() => import('./pages/dispute/DisputeWorkspacePage'))
const ArbitratorWorkbenchPage = lazy(() => import('./pages/arbitrator/ArbitratorWorkbenchPage'))
const StreamingChannelsPage = lazy(() => import('./pages/streaming/StreamingChannelsPage'))
const AdminOrchestratorConsolePage = lazy(() => import('./pages/admin/AdminOrchestratorConsolePage'))
const ContractSandboxPage = lazy(() => import('./pages/sandbox/ContractSandboxPage'))
const InstallmentPlansPage = lazy(() => import('./pages/installments/InstallmentPlansPage'))
const CustomerSubscriptionsPage = lazy(() => import('./pages/customer/CustomerSubscriptionsPage'))
const RewardsVouchersPage = lazy(() => import('./pages/rewards/RewardsVouchersPage'))

/* -------------------------------------------------------------------------- */
/*                             Route ErrorBoundary                            */
/* -------------------------------------------------------------------------- */

interface ErrorBoundaryProps {
  children: ReactNode
  /** Optional label used to scope the boundary (e.g. route path). */
  scope?: string
  /** Optional callback invoked when the user retries. */
  onReset?: () => void
}

interface ErrorBoundaryState {
  error: Error | null
  correlationId: string | null
}

function generateCorrelationId(): string {
  const cryptoObj = typeof globalThis !== 'undefined' ? (globalThis as { crypto?: Crypto }).crypto : undefined
  if (cryptoObj && typeof cryptoObj.randomUUID === 'function') {
    return cryptoObj.randomUUID()
  }
  return `err-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
}

export class RouteErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null, correlationId: null }

  static getDerivedStateFromError(error: Error): Partial<ErrorBoundaryState> {
    return { error, correlationId: generateCorrelationId() }
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    // eslint-disable-next-line no-console
    console.error(
      `[RouteErrorBoundary${this.props.scope ? `:${this.props.scope}` : ''}]`,
      error,
      info.componentStack,
      { correlationId: this.state.correlationId },
    )
  }

  private handleRetry = (): void => {
    this.props.onReset?.()
    this.setState({ error: null, correlationId: null })
  }

  render(): ReactNode {
    const { error, correlationId } = this.state
    if (!error) return this.props.children

    return (
      <div
        role="alert"
        className="mx-auto my-12 max-w-xl rounded-lg border border-red-200 bg-red-50 p-6 text-red-900 shadow-sm"
      >
        <h2 className="text-lg font-semibold">Something went wrong on this page</h2>
        <p className="mt-2 text-sm">
          The rest of the application (wallet, notifications, and navigation) is still available.
        </p>
        <p className="mt-3 break-all font-mono text-xs text-red-700">
          Correlation ID: <span data-testid="correlation-id">{correlationId}</span>
        </p>
        {error.message ? (
          <p className="mt-2 break-words text-xs text-red-700">{error.message}</p>
        ) : null}
        <div className="mt-4 flex gap-3">
          <button
            type="button"
            onClick={this.handleRetry}
            className="rounded-md bg-red-600 px-4 py-2 text-sm font-medium text-white hover:bg-red-700"
          >
            Retry
          </button>
          <Link
            to="/"
            className="rounded-md border border-red-300 px-4 py-2 text-sm font-medium text-red-800 hover:bg-red-100"
          >
            Go home
          </Link>
        </div>
      </div>
    )
  }
}

/* -------------------------------------------------------------------------- */
/*                              Suspense fallback                             */
/* -------------------------------------------------------------------------- */

function RouteFallback() {
  return (
    <div className="p-6" aria-busy="true" aria-live="polite">
      <TableSkeleton rows={6} columns={4} />
    </div>
  )
}

/* -------------------------------------------------------------------------- */
/*                                 404 page                                   */
/* -------------------------------------------------------------------------- */

function NotFoundPage() {
  const location = useLocation()
  return (
    <div className="mx-auto my-16 max-w-lg text-center">
      <p className="text-6xl font-bold text-slate-300">404</p>
      <h1 className="mt-4 text-2xl font-semibold text-slate-900">Page not found</h1>
      <p className="mt-2 text-sm text-slate-600">
        No route matches <code className="rounded bg-slate-100 px-1 py-0.5">{location.pathname}</code>.
      </p>
      <Link
        to="/"
        className="mt-6 inline-block rounded-md bg-slate-900 px-4 py-2 text-sm font-medium text-white hover:bg-slate-800"
      >
        Back to dashboard
      </Link>
    </div>
  )
}

/* -------------------------------------------------------------------------- */
/*                          Route-level error wrapper                         */
/* -------------------------------------------------------------------------- */

function RouteBoundary({ children }: { children: ReactNode }) {
  const location = useLocation()
  return (
    <RouteErrorBoundary scope={location.pathname} key={location.pathname}>
      {children}
    </RouteErrorBoundary>
  )
}

function LazyRoute({ children }: { children: ReactNode }) {
  return (
    <RouteBoundary>
      <Suspense fallback={<RouteFallback />}>{children}</Suspense>
    </RouteBoundary>
  )
}

/* -------------------------------------------------------------------------- */
/*                              Checkout wrapper                              */
/* -------------------------------------------------------------------------- */

function CheckoutRoute() {
  const { sessionId } = useParams<{ sessionId: string }>()
  if (!sessionId) return <Navigate to="/" replace />
  return <CheckoutPage sessionId={sessionId} key={sessionId} />
}

/* -------------------------------------------------------------------------- */
/*                        Minimal checkout-only layout                        */
/* -------------------------------------------------------------------------- */

function CheckoutLayout() {
  return (
    <div className="min-h-screen bg-slate-50">
      <main className="mx-auto w-full max-w-3xl px-4 py-8">
        <Suspense fallback={<RouteFallback />}>
          <Outlet />
        </Suspense>
      </main>
    </div>
  )
}

/* -------------------------------------------------------------------------- */
/*                        AppShell layout + global chrome                     */
/* -------------------------------------------------------------------------- */

function AppLayout() {
  const [commandOpen, setCommandOpen] = useState(false)
  const [walletOpen, setWalletOpen] = useState(false)
  const navigate = useNavigate()

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        setCommandOpen((open) => !open)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  const handleNavigate = useCallback(
    (path: string) => {
      setCommandOpen(false)
      navigate(path)
    },
    [navigate],
  )

  const shellProps = useMemo(
    () => ({
      onOpenCommandPalette: () => setCommandOpen(true),
      onOpenWalletSelector: () => setWalletOpen(true),
      headerExtras: (
        <>
          <ProtocolStatusBanner />
          <LedgerStatusIndicator />
          <NotificationCenter />
        </>
      ),
    }),
    [],
  )

  return (
    <>
      <AppShell {...shellProps}>
        <RouteBoundary>
          <Suspense fallback={<RouteFallback />}>
            <Outlet />
          </Suspense>
        </RouteBoundary>
      </AppShell>

      <CommandPalette
        open={commandOpen}
        onClose={() => setCommandOpen(false)}
        onNavigate={handleNavigate}
      />

      <WalletSelectorModal open={walletOpen} onClose={() => setWalletOpen(false)} />
    </>
  )
}

/* -------------------------------------------------------------------------- */
/*                                   Routes                                   */
/* -------------------------------------------------------------------------- */

export function AppRoutes() {
  return (
    <Routes>
      {/* Distraction-free checkout layout (outside merchant dashboard chrome) */}
      <Route element={<CheckoutLayout />}>
        <Route
          path="/checkout/:sessionId"
          element={
            <LazyRoute>
              <CheckoutRoute />
            </LazyRoute>
          }
        />
      </Route>

      {/* Main application shell */}
      <Route element={<AppLayout />}>
        <Route path="/" element={<Navigate to="/merchant/dashboard" replace />} />

        {/* Merchant */}
        <Route
          path="/merchant/dashboard"
          element={
            <LazyRoute>
              <MerchantDashboardPage />
            </LazyRoute>
          }
        />
        <Route
          path="/merchant/settings"
          element={
            <LazyRoute>
              <SettingsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/merchant/analytics"
          element={
            <LazyRoute>
              <AnalyticsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/merchant/refund-policy"
          element={
            <LazyRoute>
              <RefundPolicyStudioPage />
            </LazyRoute>
          }
        />
        <Route
          path="/merchant/splits"
          element={
            <LazyRoute>
              <SplitsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/merchant/subscriptions"
          element={
            <LazyRoute>
              <SubscriptionsPage />
            </LazyRoute>
          }
        />

        {/* Escrow */}
        <Route
          path="/escrow"
          element={
            <LazyRoute>
              <EscrowListPage />
            </LazyRoute>
          }
        />
        <Route
          path="/escrow/:escrowId"
          element={
            <LazyRoute>
              <EscrowDetailPage />
            </LazyRoute>
          }
        />

        {/* Disputes */}
        <Route
          path="/disputes"
          element={
            <LazyRoute>
              <DisputeWorkspacePage />
            </LazyRoute>
          }
        />
        <Route
          path="/disputes/:disputeId"
          element={
            <LazyRoute>
              <DisputeWorkspacePage />
            </LazyRoute>
          }
        />

        {/* Arbitrator */}
        <Route
          path="/arbitrator/workbench"
          element={
            <LazyRoute>
              <ArbitratorWorkbenchPage />
            </LazyRoute>
          }
        />

        {/* Streaming */}
        <Route
          path="/streaming/channels"
          element={
            <LazyRoute>
              <StreamingChannelsPage />
            </LazyRoute>
          }
        />

        {/* Admin */}
        <Route
          path="/admin/orchestrator"
          element={
            <LazyRoute>
              <AdminOrchestratorConsolePage />
            </LazyRoute>
          }
        />

        {/* Sandbox */}
        <Route
          path="/sandbox/contracts"
          element={
            <LazyRoute>
              <ContractSandboxPage />
            </LazyRoute>
          }
        />

        {/* Installments */}
        <Route
          path="/installments"
          element={
            <LazyRoute>
              <InstallmentPlansPage />
            </LazyRoute>
          }
        />

        {/* Customer */}
        <Route
          path="/customer/subscriptions"
          element={
            <LazyRoute>
              <CustomerSubscriptionsPage />
            </LazyRoute>
          }
        />

        {/* Rewards & Vouchers */}
        <Route
          path="/rewards"
          element={
            <LazyRoute>
              <RewardsVouchersPage />
            </LazyRoute>
          }
        />

        {/* 404 */}
        <Route path="*" element={<NotFoundPage />} />
      </Route>
    </Routes>
  )
}

/* -------------------------------------------------------------------------- */
/*                                    App                                     */
/* -------------------------------------------------------------------------- */

export default function App() {
  return (
    <BrowserRouter>
      <AppRoutes />
    </BrowserRouter>
  )
}