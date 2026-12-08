import { useId, useRef, type FormEventHandler, type PointerEventHandler, type WheelEventHandler } from "react";

function Microphone({ rainbow = false, muted = false }: { rainbow?: boolean; muted?: boolean }) {
  const gradient = useId();
  const ink = rainbow ? "url(#" + gradient + ")" : "currentColor";
  return (
    <svg viewBox="0 0 24 24" aria-hidden="true" data-rainbow={rainbow || undefined}>
      {rainbow && <defs><linearGradient id={gradient} x1="0" y1="24" x2="24" y2="0" gradientUnits="userSpaceOnUse">
        <stop offset="0.16" stopColor="#bf9cff" />
        <stop offset="0.34" stopColor="#85caff" />
        <stop offset="0.5" stopColor="#88efc0" />
        <stop offset="0.65" stopColor="#ffe682" />
        <stop offset="0.8" stopColor="#ff8eaa" />
      </linearGradient></defs>}
      <g transform="rotate(40 12 12)">
        <path fill={ink} d="M10 10h4l-.75 10a1.25 1.25 0 0 1-2.5 0z" />
        <rect x="8" y="2.5" width="8" height="8.5" rx="4" fill={ink} />
        <path d="M8.2 7h7.6" stroke="#292b34" strokeOpacity=".7" strokeWidth="1.2" />
      </g>
      {muted && <path d="m4 4 16 16" stroke="#ffb9c7" strokeWidth="2.4" strokeLinecap="round" />}
    </svg>
  );
}

type CompactPetBarProps = {
  input: string;
  setInput: (input: string) => void;
  inputDisabled: boolean;
  canSubmit: boolean;
  onSubmit: FormEventHandler<HTMLFormElement>;
  hardMuted: boolean;
  recording: boolean;
  recordDisabled: boolean;
  recordLabel: string;
  onRecordDown: PointerEventHandler<HTMLButtonElement>;
  onRecordEnd: PointerEventHandler<HTMLButtonElement>;
  onRecordKey: () => void;
  onUnmute: () => void;
  continuous: boolean;
  continuousDisabled: boolean;
  continuousLabel: string;
  onToggleContinuous: () => void;
  onSettings: () => void;
  onSettingsWheel: WheelEventHandler<HTMLButtonElement>;
  drag: {
    onPointerDown: PointerEventHandler<HTMLButtonElement>;
    onPointerMove: PointerEventHandler<HTMLButtonElement>;
    onPointerUp: PointerEventHandler<HTMLButtonElement>;
    onPointerCancel: PointerEventHandler<HTMLButtonElement>;
    onLostPointerCapture: PointerEventHandler<HTMLButtonElement>;
  };
};

export function CompactPetBar({
  input, setInput, inputDisabled, canSubmit, onSubmit, hardMuted, recording, recordDisabled, recordLabel,
  onRecordDown, onRecordEnd, onRecordKey, onUnmute, continuous, continuousDisabled, continuousLabel,
  onToggleContinuous, onSettings, onSettingsWheel, drag,
}: CompactPetBarProps) {
  const settingsPointerButton = useRef(0);
  return <>
    <form className="pet-compact-input" data-pet-control onSubmit={(event) => {
      event.preventDefault();
      if (canSubmit) onSubmit(event);
    }}>
      <input type="text" aria-label="对话输入" placeholder={"\u3000此处输入文字，回车发送"} disabled={inputDisabled} value={input}
        onChange={(event) => setInput(event.target.value)} />
    </form>
    <button type="button" className="pet-compact-button" data-pet-control
      data-recording={recording || undefined} data-muted={hardMuted || undefined}
      disabled={!hardMuted && recordDisabled} aria-label={recordLabel} title={recordLabel}
      onPointerDown={hardMuted ? undefined : onRecordDown} onPointerUp={onRecordEnd}
      onPointerCancel={onRecordEnd} onLostPointerCapture={onRecordEnd}
      onClick={(event) => {
        if (hardMuted) onUnmute();
        else if (event.detail === 0) onRecordKey();
      }}>
      <Microphone muted={hardMuted} />
    </button>
    <button type="button" className="pet-compact-button" data-pet-control data-continuous={continuous || undefined}
      aria-pressed={continuous} disabled={!continuous && continuousDisabled} aria-label={continuousLabel}
      title={continuousLabel} onClick={onToggleContinuous}>
      <Microphone rainbow />
    </button>
    <button type="button" className="pet-compact-button pet-compact-settings" data-pet-control aria-label="设置"
      title="左键打开设置，右键拖动简洁栏，滚轮缩放简洁栏" {...drag}
      onWheel={onSettingsWheel}
      onPointerDown={(event) => {
        settingsPointerButton.current = event.button;
        drag.onPointerDown(event);
      }}
      onClick={(event) => {
        if (event.button === 0 && (event.detail === 0 || settingsPointerButton.current === 0)) onSettings();
      }}
      onContextMenu={(event) => { event.preventDefault(); event.stopPropagation(); }}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round" aria-hidden="true">
        <path d="m10 3-.6 2.5-2 .9L5 5.2 3.2 8.4 5 10.1v3.8l-1.8 1.7L5 18.8l2.4-1.2 2 .9.6 2.5h4l.6-2.5 2-.9 2.4 1.2 1.8-3.2-1.8-1.7v-3.8l1.8-1.7L19 5.2l-2.4 1.2-2-.9L14 3z" />
        <circle cx="12" cy="12" r="3" />
      </svg>
    </button>
  </>;
}
