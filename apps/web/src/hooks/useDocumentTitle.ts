import { useEffect, useRef } from 'react';

const APP_NAME = 'Cypher GridPay';

/**
 * Formats a page title with the application suffix.
 * Avoids duplicating the suffix when the title already includes it.
 */
export function formatDocumentTitle(title: string): string {
  const trimmed = title.trim();
  if (!trimmed) {
    return APP_NAME;
  }
  if (trimmed === APP_NAME || trimmed.endsWith(` - ${APP_NAME}`) || trimmed.endsWith(` | ${APP_NAME}`)) {
    return trimmed;
  }
  return `${trimmed} - ${APP_NAME}`;
}

/**
 * Sets `document.title` for the lifetime of the calling component and
 * restores the previous title when the component unmounts.
 */
export function useDocumentTitle(title: string): void {
  const previousTitleRef = useRef<string | null>(null);

  useEffect(() => {
    if (previousTitleRef.current === null) {
      previousTitleRef.current = document.title;
    }

    document.title = formatDocumentTitle(title);

    return () => {
      if (previousTitleRef.current !== null) {
        document.title = previousTitleRef.current;
        previousTitleRef.current = null;
      }
    };
  }, [title]);
}

/**
 * Updates an `aria-live="polite"` region with the current route title so
 * screen-reader users are notified of navigation changes.
 *
 * Returns a ref to attach to the live region element.
 */
export function useRouteAnnouncer(title: string): React.RefObject<HTMLDivElement> {
  const announcerRef = useRef<HTMLDivElement>(null);
  const isFirstRenderRef = useRef(true);

  useEffect(() => {
    const node = announcerRef.current;
    if (!node) {
      return;
    }

    // Avoid announcing the initial page load; only announce subsequent changes.
    if (isFirstRenderRef.current) {
      isFirstRenderRef.current = false;
      return;
    }

    const message = formatDocumentTitle(title);
    // Clear then set on the next tick so repeated identical titles still announce.
    node.textContent = '';
    const timeoutId = window.setTimeout(() => {
      node.textContent = message;
    }, 50);

    return () => {
      window.clearTimeout(timeoutId);
    };
  }, [title]);

  return announcerRef;
}

export default useDocumentTitle;