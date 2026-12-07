import type { ReactNode } from "react";
import { fieldStyle, primaryButton } from "./PathPicker";

export function StickySaveBar({
  dirty,
  saving = false,
  disabled = false,
  saveLabel = "保存并应用",
  discardLabel = "放弃修改",
  onDiscard,
  onSave,
  status,
  statusFailed = false,
  extraActions,
  inset = "p4",
}: {
  dirty: boolean;
  saving?: boolean;
  disabled?: boolean;
  saveLabel?: string;
  discardLabel?: string;
  onDiscard?: () => void;
  onSave?: () => void;
  status?: ReactNode;
  statusFailed?: boolean;
  extraActions?: ReactNode;
  inset?: "p4" | "p5" | "none";
}) {
  const insetClass = inset === "p5" ? "-mx-5 -mb-5 rounded-b-xl border-t px-5" : inset === "p4" ? "-mx-4 -mb-4 rounded-b-xl border-t px-4" : "rounded-xl border px-4";
  const stickyClass = dirty
    ? `sticky-save-bar sticky bottom-0 z-20 ${insetClass} mt-2 flex flex-wrap items-center gap-2 border-slate-300 bg-slate-50/95 py-3 backdrop-blur-sm shadow-[0_-4px_12px_#0f172a15]`
    : "flex flex-wrap items-center gap-2 pt-1";

  return (
    <div className={stickyClass}>
      <button
        type={onSave ? "button" : "submit"}
        className={primaryButton}
        disabled={disabled || saving}
        onClick={onSave}
      >
        {saving ? "正在保存…" : saveLabel}
      </button>
      {extraActions}
      {dirty && onDiscard && (
        <button
          type="button"
          className={fieldStyle}
          disabled={saving}
          onClick={onDiscard}
        >
          {discardLabel}
        </button>
      )}
      {dirty && !status && (
        <p role="status" className="text-xs font-medium text-amber-800">有未保存的修改</p>
      )}
      {status && (
        <p role={statusFailed ? "alert" : "status"} className={statusFailed ? "break-words text-red-800" : "text-slate-700"}>
          {status}
        </p>
      )}
    </div>
  );
}
