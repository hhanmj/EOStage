import React from "react";
import { useI18n } from "@/i18n";

interface LazyChunkErrorFallbackProps {
  onRetry: () => void;
  compact?: boolean;
}

function LazyChunkErrorFallback({ onRetry, compact = false }: LazyChunkErrorFallbackProps) {
  const { t } = useI18n();
  if (compact) {
    return (
      <div
        role="alert"
        data-testid="lazy-chunk-error"
        className="fixed bottom-4 right-4 z-[2000] flex items-center gap-3 rounded-card border border-sp-line bg-sp-surface px-4 py-3 text-xs text-sp-text shadow-modal"
      >
        <span className="max-w-[260px] text-sp-text-secondary">
          {t("shared.statusState.errorDesc")}
        </span>
        <button
          type="button"
          data-testid="lazy-chunk-retry-btn"
          onClick={onRetry}
          className="shrink-0 rounded-sp-sm bg-sp-accent-fill px-2.5 py-1 text-xs font-semibold text-sp-accent-ink hover:opacity-90 cursor-pointer"
        >
          {t("shared.statusState.errorRetryLabel")}
        </button>
      </div>
    );
  }
  return (
    <div
      role="alert"
      data-testid="lazy-chunk-error"
      className="flex flex-1 min-w-0 h-full flex-col items-center justify-center gap-3 bg-sp-canvas px-6 text-center"
    >
      <div className="text-sm font-semibold text-sp-text">
        {t("shared.statusState.errorTitle")}
      </div>
      <div className="max-w-sm text-xs text-sp-text-secondary">
        {t("shared.statusState.errorDesc")}
      </div>
      <button
        type="button"
        data-testid="lazy-chunk-retry-btn"
        onClick={onRetry}
        className="rounded-sp-sm bg-sp-accent-fill px-3 py-1.5 text-xs font-semibold text-sp-accent-ink hover:opacity-90 cursor-pointer"
      >
        {t("shared.statusState.errorRetryLabel")}
      </button>
    </div>
  );
}

export interface LazyChunkErrorBoundaryProps {
  children: React.ReactNode;
  compact?: boolean;
  onReset?: () => void;
}

interface LazyChunkErrorBoundaryState {
  hasError: boolean;
  retryKey: number;
}

const rejectedLazyResetters = new Set<() => void>();

/**
 * Wraps a dynamic import factory so that if `factory()` rejects, the rejected
 * `React.lazy` singleton is kept intact through React 19's error propagation
 * (preventing automatic retry loops) and only discarded when the user clicks
 * Retry on `LazyChunkErrorBoundary`. Without this, React 19 permanently caches
 * `_status = 2` on the module-scoped singleton and Retry synchronously re-throws.
 */
export function lazyWithRetry<T extends React.ComponentType<any>>(
  factory: () => Promise<{ default: T }>,
): React.ComponentType<React.ComponentProps<T>> {
  let currentLazy: React.LazyExoticComponent<T> | null = null;
  let rejected = false;
  const resetIfRejected = () => {
    if (rejected) {
      rejected = false;
      currentLazy = null;
    }
  };
  const ensureLazy = (): React.LazyExoticComponent<T> => {
    if (!currentLazy) {
      currentLazy = React.lazy(() => {
        try {
          return factory().catch((err) => {
            rejected = true;
            rejectedLazyResetters.add(resetIfRejected);
            throw err;
          });
        } catch (err) {
          rejected = true;
          rejectedLazyResetters.add(resetIfRejected);
          return Promise.reject(err);
        }
      });
    }
    return currentLazy;
  };
  return function LazyWithRetry(props: React.ComponentProps<T>) {
    return React.createElement(ensureLazy(), props);
  };
}

/**
 * Lightweight ErrorBoundary for React.lazy / Suspense boundaries so a failed
 * dynamic chunk import never crashes the entire desktop workbench.
 */
export class LazyChunkErrorBoundary extends React.Component<
  LazyChunkErrorBoundaryProps,
  LazyChunkErrorBoundaryState
> {
  state: LazyChunkErrorBoundaryState = { hasError: false, retryKey: 0 };

  static getDerivedStateFromError(): Partial<LazyChunkErrorBoundaryState> {
    return { hasError: true };
  }

  private handleRetry = () => {
    for (const reset of rejectedLazyResetters) {
      reset();
    }
    rejectedLazyResetters.clear();
    this.setState((prev) => ({ hasError: false, retryKey: prev.retryKey + 1 }));
    this.props.onReset?.();
  };

  render() {
    if (this.state.hasError) {
      return (
        <LazyChunkErrorFallback
          compact={this.props.compact}
          onRetry={this.handleRetry}
        />
      );
    }
    return (
      <React.Fragment key={this.state.retryKey}>
        {this.props.children}
      </React.Fragment>
    );
  }
}
