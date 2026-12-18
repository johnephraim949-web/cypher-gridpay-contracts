import React, { useCallback, useEffect, useRef, useState } from 'react';
import { FocusTrapDialog } from '../../../../packages/ui/src/primitives/FocusTrapDialog';

export interface ConfirmActionModalProps {
  /** Whether the dialog is currently open. */
  open: boolean;
  /** Dialog heading. */
  title: string;
  /** Optional supporting description / warning body. */
  description?: React.ReactNode;
  /** Label for the confirm button. */
  confirmLabel?: string;
  /** Label for the cancel button. */
  cancelLabel?: string;
  /** When true, applies destructive (warning) styling to the confirm CTA. */
  destructive?: boolean;
  /** Confirm handler. May be async; while pending the CTA is disabled and busy. */
  onConfirm: () => void | Promise<void>;
  /** Called when the dialog is dismissed (cancel button, Escape, backdrop). */
  onCancel: () => void;
  /** Optional element to restore focus to when the dialog closes. */
  returnFocusTo?: HTMLElement | null;
}

const SPINNER_STYLE: React.CSSProperties = {
  display: 'inline-block',
  width: '1em',
  height: '1em',
  marginRight: '0.5em',
  border: '2px solid currentColor',
  borderTopColor: 'transparent',
  borderRadius: '50%',
  verticalAlign: '-0.15em',
  animation: 'confirm-action-modal-spin 0.75s linear infinite',
};

const KEYFRAMES = `@keyframes confirm-action-modal-spin {
  to { transform: rotate(360deg); }
}`;

export function ConfirmActionModal({
  open,
  title,
  description,
  confirmLabel = 'Confirm',
  cancelLabel = 'Cancel',
  destructive = false,
  onConfirm,
  onCancel,
  returnFocusTo,
}: ConfirmActionModalProps): React.ReactElement | null {
  const [busy, setBusy] = useState(false);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Capture the triggering element when the dialog opens so focus can be
  // restored cleanly when it closes.
  useEffect(() => {
    if (open) {
      previouslyFocusedRef.current =
        returnFocusTo ??
        (typeof document !== 'undefined'
          ? (document.activeElement as HTMLElement | null)
          : null);
      setBusy(false);
    }
  }, [open, returnFocusTo]);

  // Restore focus to the triggering element once the dialog closes.
  useEffect(() => {
    if (!open) {
      const target = previouslyFocusedRef.current;
      previouslyFocusedRef.current = null;
      if (target && typeof target.focus === 'function' && target.isConnected) {
        // Defer to the next frame so the dialog has fully unmounted.
        const raf =
          typeof requestAnimationFrame === 'function'
            ? requestAnimationFrame(() => target.focus())
            : (setTimeout(() => target.focus(), 0) as unknown as number);
        return () => {
          if (typeof cancelAnimationFrame === 'function') {
            cancelAnimationFrame(raf);
          } else {
            clearTimeout(raf);
          }
        };
      }
    }
    return undefined;
  }, [open]);

  const handleCancel = useCallback(() => {
    if (busy) return;
    onCancel();
  }, [busy, onCancel]);

  const handleConfirm = useCallback(async () => {
    if (busy) return;
    let result: void | Promise<void>;
    try {
      result = onConfirm();
    } catch (err) {
      // Synchronous throw: surface to caller without leaving busy state stuck.
      setBusy(false);
      throw err;
    }

    if (result && typeof (result as Promise<void>).then === 'function') {
      setBusy(true);
      try {
        await result;
      } finally {
        if (mountedRef.current) {
          setBusy(false);
        }
      }
    }
  }, [busy, onConfirm]);

  if (!open) {
    return null;
  }

  const confirmButtonStyle: React.CSSProperties = destructive
    ? {
        backgroundColor: 'var(--color-danger, #dc2626)',
        color: '#ffffff',
        border: '1px solid var(--color-danger, #dc2626)',
      }
    : {
        backgroundColor: 'var(--color-primary, #2563eb)',
        color: '#ffffff',
        border: '1px solid var(--color-primary, #2563eb)',
      };

  return (
    <>
      <style>{KEYFRAMES}</style>
      <FocusTrapDialog
        open={open}
        onClose={handleCancel}
        dismissible={!busy}
        title={title}
        aria-label={title}
        role="alertdialog"
        aria-modal="true"
      >
        <div
          data-testid="confirm-action-modal"
          data-variant={destructive ? 'destructive' : 'default'}
        >
          {description ? (
            <div
              data-testid="confirm-action-modal-description"
              style={{
                marginBottom: '1rem',
                color: destructive
                  ? 'var(--color-danger-text, #b91c1c)'
                  : 'var(--color-text, inherit)',
              }}
            >
              {description}
            </div>
          ) : null}

          <div
            style={{
              display: 'flex',
              justifyContent: 'flex-end',
              gap: '0.5rem',
              marginTop: '1.25rem',
            }}
          >
            <button
              type="button"
              data-testid="confirm-action-modal-cancel"
              onClick={handleCancel}
              disabled={busy}
              style={{
                padding: '0.5rem 1rem',
                borderRadius: '0.375rem',
                border: '1px solid var(--color-border, #d1d5db)',
                backgroundColor: 'transparent',
                color: 'inherit',
                cursor: busy ? 'not-allowed' : 'pointer',
              }}
            >
              {cancelLabel}
            </button>
            <button
              type="button"
              data-testid="confirm-action-modal-confirm"
              onClick={handleConfirm}
              disabled={busy}
              aria-busy={busy ? 'true' : undefined}
              style={{
                ...confirmButtonStyle,
                padding: '0.5rem 1rem',
                borderRadius: '0.375rem',
                cursor: busy ? 'not-allowed' : 'pointer',
                opacity: busy ? 0.7 : 1,
                display: 'inline-flex',
                alignItems: 'center',
              }}
            >
              {busy ? (
                <span
                  data-testid="confirm-action-modal-spinner"
                  aria-hidden="true"
                  style={SPINNER_STYLE}
                />
              ) : null}
              {confirmLabel}
            </button>
          </div>
        </div>
      </FocusTrapDialog>
    </>
  );
}

export default ConfirmActionModal;