import SettingsPage from './pages/merchant/SettingsPage'

import CheckoutPage from './pages/checkout/[sessionId]'
import { ContractProvider } from './providers/ContractProvider'
import { useDocumentTitle } from './hooks/useDocumentTitle'

function getRouteInfo(pathname: string): { title: string; announcement: string } {
  const checkout = /^\/checkout\/([^/]+)\/?$/.exec(pathname)
  if (checkout) {
    return {
      title: 'Checkout',
      announcement: 'Navigated to Checkout page',
    }
  }
  return {
    title: 'Merchant Settings',
    announcement: 'Navigated to Merchant Settings page',
  }
}

export default function App() {
  const pathname = window.location.pathname
  const checkout = /^\/checkout\/([^/]+)\/?$/.exec(pathname)
  const { title, announcement } = getRouteInfo(pathname)

  useDocumentTitle(title)

  return (
    <ContractProvider>
      <div className="app">
        <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
          {announcement}
        </div>
        {checkout ? (
          <CheckoutPage sessionId={checkout[1]} key={checkout[1]} />
        ) : (
          <SettingsPage />
        )}
      </div>
    </ContractProvider>
  )
}