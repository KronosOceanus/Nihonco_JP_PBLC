import { useEffect, useState } from "react";
import type { AppConfig_Serialize } from "../../bindings";
import { fieldStyle } from "./PathPicker";
import { StickySaveBar } from "./StickySaveBar";

type Settings = AppConfig_Serialize["voiceSession"];

export function VoiceSessionSettings({ config, busy, onSave }: {
  config: AppConfig_Serialize;
  busy: boolean;
  onSave: (settings: Settings, report: (text: string) => void) => Promise<void>;
}) {
  const [draft, setDraft] = useState<Settings>(config.voiceSession);
  const [status, setStatus] = useState("");
  const dirty = JSON.stringify(draft) !== JSON.stringify(config.voiceSession);
  useEffect(() => { setDraft(config.voiceSession); }, [config.voiceSession]);
  return <form className="rounded-xl border border-slate-200 bg-white p-4 text-sm" onSubmit={event => {
    event.preventDefault();
    void onSave(draft, setStatus);
  }}>
    <fieldset disabled={busy} className="grid gap-3">
      <label className="grid gap-1">停顿判尾档位
        <select className={fieldStyle} value={draft.endpointProfile} onChange={e => setDraft({ ...draft, endpointProfile: e.target.value === "steady" ? "steady" : "responsive" })}>
          <option value="steady">稳健 1.35 秒（默认）</option><option value="responsive">快速响应 0.85 秒</option>
        </select>
      </label>
      <label className="grid gap-1">闲置自动退出（15–600 秒）
        <input className={fieldStyle} type="number" required min={15} max={600} value={draft.idleExitSecs || ""} onChange={e => setDraft({ ...draft, idleExitSecs: Number(e.target.value) })} />
      </label>
      <label className="grid gap-1">播报回声冷却窗（320–600 毫秒）
        <input className={fieldStyle} type="number" required min={320} max={600} value={draft.echoCooldownMs || ""} onChange={e => setDraft({ ...draft, echoCooldownMs: Number(e.target.value) })} />
      </label>
      <p>播报期间及冷却窗内自动暂停收句。蓝牙耳机也可使用连续对话，结束后按麦克风策略释放设备。</p>
    </fieldset>
    <div className="mt-3">
      <StickySaveBar
        dirty={dirty}
        saving={busy}
        disabled={busy}
        saveLabel="保存连续对话设置"
        onDiscard={() => { setDraft(config.voiceSession); setStatus(""); }}
        status={status}
      />
    </div>
  </form>;
}
