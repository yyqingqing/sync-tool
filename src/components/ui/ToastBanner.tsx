import { AlertCircle, CheckCircle2, X } from "lucide-react";

interface ToastBannerProps {
  kind: "success" | "error";
  message: string;
  onDismiss: () => void;
}

export function ToastBanner({ kind, message, onDismiss }: ToastBannerProps) {
  const isError = kind === "error";
  return (
    <div
      role={isError ? "alert" : "status"}
      aria-live={isError ? "assertive" : "polite"}
      className={`fixed right-5 bottom-5 z-50 flex max-w-md items-start gap-2.5 rounded-lg border px-3.5 py-2.5 shadow-lg ${
        isError
          ? "border-status-danger-border bg-status-danger-bg text-status-danger"
          : "border-status-ok-border bg-status-ok-bg text-status-ok"
      }`}
    >
      {isError ? (
        <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
      ) : (
        <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
      )}
      <span className="flex-1 text-[13px] font-medium leading-snug select-text">{message}</span>
      <button
        type="button"
        onClick={onDismiss}
        aria-label="关闭提示"
        className="rounded p-0.5 opacity-75 hover:opacity-100 cursor-pointer focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent"
      >
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}
