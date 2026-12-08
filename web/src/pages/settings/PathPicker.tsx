import { open, type OpenDialogOptions } from "@tauri-apps/plugin-dialog";
import { useState } from "react";
import { errorMessage } from "../../errors";

export const fieldStyle = "min-w-0 rounded border border-slate-300 px-2 py-1";
export const primaryButton = "rounded-lg bg-teal-800 px-3 py-1.5 text-white disabled:opacity-40 cursor-pointer";
const browseStyle = fieldStyle + " w-fit justify-self-start bg-white cursor-pointer disabled:opacity-40";

export function BrowseButton({ options, disabled, children = "浏览…", onSelect, onError }: {
  options: OpenDialogOptions;
  disabled?: boolean;
  children?: string;
  onSelect: (path: string) => void | Promise<void>;
  onError: (message: string) => void;
}) {
  const [opening, setOpening] = useState(false);
  async function browse() {
    setOpening(true);
    try {
      const path = await open({ ...options, multiple: false });
      if (path !== null) await onSelect(path);
    } catch (failure) {
      onError(errorMessage(failure));
    } finally {
      setOpening(false);
    }
  }

  return (
    <button type="button" className={browseStyle} disabled={disabled || opening} onClick={() => void browse()}>
      {children}
    </button>
  );
}

export function PathField({ label, value, placeholder, options, disabled, onChange, onError }: {
  label: string;
  value: string;
  placeholder?: string;
  options: OpenDialogOptions;
  disabled?: boolean;
  onChange: (value: string) => void;
  onError: (message: string) => void;
}) {
  return (
    <div className="flex flex-wrap items-end gap-2">
      <label className="grid min-w-48 flex-1 gap-1">
        {label}
        <input className={fieldStyle} value={value} placeholder={placeholder} spellCheck={false}
          disabled={disabled} onChange={(event) => onChange(event.target.value)} />
      </label>
      <BrowseButton options={options} disabled={disabled} onSelect={onChange} onError={onError} />
    </div>
  );
}
