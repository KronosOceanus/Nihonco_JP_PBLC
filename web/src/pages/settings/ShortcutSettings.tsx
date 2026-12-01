import { useEffect, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type ShortcutConfig } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";

const fields = {
  pushToTalk: "按住说话",
  togglePet: "显示／隐藏桌宠",
  openSettings: "打开设置",
} as const;

export function ShortcutSettings({ config, busy, onBusy, onConfig }: {
  config: AppConfig_Serialize | null;
  busy: boolean;
  onBusy: (busy: boolean) => void;
  onConfig: (config: AppConfig_Serialize) => void;
}) {
  const [draft, setDraft] = useState<ShortcutConfig>();
  const [inactive, setInactive] = useState<string[]>([]);
  const [status, setStatus] = useState<{ text: string; failed?: boolean }>({ text: "" });

  useEffect(() => {
    if (config && !draft) setDraft(config.shortcuts);
  }, [config, draft]);

  useEffect(() => {
    let active = true;
    void commands.getInactiveShortcuts().then((labels) => {
      if (active) setInactive(labels);
    }).catch((failure) => {
      if (active) setStatus({ text: errorMessage(failure), failed: true });
    });
    return () => { active = false; };
  }, []);

  async function restore() {
    onBusy(true);
    try {
      setDraft(await commands.getShortcutDefaults());
      setStatus({ text: "已填入默认组合，保存后生效。" });
    } catch (failure) {
      setStatus({ text: errorMessage(failure), failed: true });
    } finally {
      onBusy(false);
    }
  }

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || !draft || busy) return;
    onBusy(true);
    setStatus({ text: "" });
    try {
      const saved = await commands.updateConfig({ ...config, shortcuts: draft }, "shortcuts");
      onConfig(saved);
      setDraft(saved.shortcuts);
      setInactive([]);
      setStatus({ text: "已保存，快捷键立即生效。" });
    } catch (failure) {
      setStatus({ text: errorMessage(failure), failed: true });
    } finally {
      onBusy(false);
    }
  }

  return (
    <section className="mb-6 rounded-xl border border-slate-200 bg-white p-4">
      <h2 className="mb-3 font-semibold">全局快捷键</h2>
      <form className="space-y-3 text-sm" onSubmit={(event) => void save(event)}>
        <fieldset className="grid gap-3 sm:grid-cols-3" disabled={!draft || busy}>
          {(Object.keys(fields) as (keyof ShortcutConfig)[]).map((key) => (
            <label key={key} className="grid gap-1">
              {fields[key]}
              <input className={fieldStyle} value={draft?.[key] ?? ""} spellCheck={false}
                onChange={(event) => draft && setDraft({ ...draft, [key]: event.target.value })} />
            </label>
          ))}
        </fieldset>
        <p className="text-slate-600">用 + 连接按键，例如 Alt+Shift+P。留空可停用。按住说话，松开后转写。</p>
        {inactive.length > 0 && <p role="alert" className="text-red-800">启动时未能注册：{inactive.join("、")}。请更换组合后保存。</p>}
        <div className="flex flex-wrap gap-2">
          <button type="submit" className={primaryButton} disabled={!draft || busy}>保存快捷键</button>
          <button type="button" className={fieldStyle} disabled={!draft || busy} onClick={() => void restore()}>恢复默认</button>
        </div>
        <p role={status.failed ? "alert" : "status"} className={status.failed ? "text-red-800" : "text-slate-700"}>{status.text}</p>
      </form>
    </section>
  );
}
