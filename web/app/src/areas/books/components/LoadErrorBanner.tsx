import { AlertTriangle, RefreshCw } from "lucide-react";
import { formatApiError } from "../../../api/client";
import { useAppState } from "../../../state/AppStateContext";

interface LoadErrorBannerProps {
  /** The records that did not load, in a person's words and lower case: "the trial balance". */
  what: string;
  error: unknown;
  onRetry: () => void;
  testId?: string;
}

/** Says which Books records did not load and why, with a way to try again or sign in. */
export function LoadErrorBanner({ what, error, onRetry, testId }: LoadErrorBannerProps) {
  const { setAuthModalOpen } = useAppState();
  const { status, message } = formatApiError(error);
  return (
    <div className="banner banner-error books-load-error" role="alert" data-testid={testId}>
      <AlertTriangle size={16} className="books-load-error-icon" />
      <div className="books-load-error-text">
        <strong>Couldn&apos;t load {what}</strong>
        <div>{message}</div>
      </div>
      <div className="books-load-error-actions">
        {status === 401 && (
          <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
            Sign in
          </button>
        )}
        <button type="button" className="btn" onClick={onRetry}>
          <RefreshCw size={13} />
          <span>Try again</span>
        </button>
      </div>
    </div>
  );
}
