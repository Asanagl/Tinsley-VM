import React from 'react';
import { useTranslation } from 'react-i18next';
import { AlertCircle, CheckCircle2, Info, Loader2, X } from 'lucide-react';
import { useToast, useToastItems, type ToastTone } from '../hooks/useToast';

function ToastIcon({ tone }: { tone: ToastTone }) {
  switch (tone) {
    case 'pending':
      return <Loader2 size={15} className="toast-icon spin-icon" />;
    case 'success':
      return <CheckCircle2 size={15} className="toast-icon" />;
    case 'error':
      return <AlertCircle size={15} className="toast-icon" />;
    default:
      return <Info size={15} className="toast-icon" />;
  }
}

const TONE_CLASS: Record<ToastTone, string> = {
  pending: 'toast-item toast-pending',
  success: 'toast-item toast-success',
  error: 'toast-item toast-error',
  info: 'toast-item toast-info',
};

export const ToastViewport: React.FC = React.memo(() => {
  const { t } = useTranslation();
  const toasts = useToastItems();
  const { dismiss } = useToast();

  if (toasts.length === 0) return null;

  return (
    <div className="toast-viewport" aria-live="polite" aria-relevant="additions text">
      {toasts.map((item) => (
        <div
          key={item.id}
          className={TONE_CLASS[item.tone]}
          role={item.tone === 'error' ? 'alert' : 'status'}
        >
          <ToastIcon tone={item.tone} />
          <span className="toast-msg">{item.message}</span>
          <button
            type="button"
            className="toast-close"
            onClick={() => dismiss(item.id)}
            aria-label={t('toast.close')}
          >
            <X size={13} />
          </button>
        </div>
      ))}
    </div>
  );
});

ToastViewport.displayName = 'ToastViewport';
