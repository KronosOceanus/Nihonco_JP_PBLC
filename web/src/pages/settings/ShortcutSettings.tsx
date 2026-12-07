import { useEffect, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type ShortcutConfig } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle } from "./PathPicker";
import { StickySaveBar } from "./StickySaveBar";

const fields = {
  pushToTalk: "按住说话",
  togglePet: "显示／隐藏桌宠",
  openSettings: "打开设置",
  toggleContinuousChat: "切换连续对话",
  toggleHardMute: "彻底闭麦／解除闭麦",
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

  const dirty = Boolean(config && draft && JSON.stringify(draft) !== JSON.stringify(config.shortcuts));

  return (
    <section id="shortcuts" className="scroll-mt-20 rounded-xl border border-slate-200 bg-white p-4">
      <h2 className="mb-3 font-semibold">全局快捷键</h2>
      <form className="space-y-3 text-sm" onSubmit={(event) => void save(event)}>
        <fieldset className="grid gap-3 sm:grid-cols-3" disabled={!draft || busy}>
          {(Object.keys(fields) as (keyof typeof fields)[]).map((key) => (
            <label key={key} className="grid gap-1">
              {fields[key]}
              <input className={fieldStyle} value={draft?.[key] ?? ""} spellCheck={false}
                onChange={(event) => draft && setDraft({ ...draft, [key]: event.target.value })} />
            </label>
          ))}
        </fieldset>
        <p className="text-slate-600">用 + 连接按键，例如 Alt+Shift+P。留空可停用。按住说话，松开后转写。</p>
        <fieldset className="grid gap-2 rounded-lg border border-slate-200 p-3 sm:grid-cols-2" disabled={!draft || busy}>
          <legend className="px-1 font-medium">悬停桌宠按住说话</legend>
          <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
            <input type="checkbox" checked={draft?.hoverPushToTalkEnabled ?? false}
              onChange={(event) => draft && setDraft({ ...draft, hoverPushToTalkEnabled: event.target.checked })} />
            启用悬停录音快捷键
          </label>
          <label className="grid gap-1">
            悬停录音按键
            <input className={fieldStyle} value={draft?.hoverPushToTalkKey ?? ""} placeholder="F2" spellCheck={false}
              disabled={!draft?.hoverPushToTalkEnabled}
              onChange={(event) => draft && setDraft({ ...draft, hoverPushToTalkKey: event.target.value })} />
          </label>
          <p className="text-slate-600 sm:col-span-2">鼠标停在桌宠身上时按住即可说话。移开后自动停用快捷键，已开始的录音在松键时提交。支持 F2、反引号或 V 等单键。</p>
        </fieldset>
        {inactive.length > 0 && <p role="alert" className="text-red-800">启动时未能注册：{inactive.join("、")}。请更换组合后保存。</p>}
        <StickySaveBar
          dirty={dirty}
          saving={busy}
          disabled={!draft || busy}
          saveLabel="保存快捷键"
          onDiscard={() => { if (config) setDraft(config.shortcuts); setStatus({ text: "" }); }}
          status={status.text}
          statusFailed={status.failed}
          extraActions={
            <button type="button" className={fieldStyle} disabled={!draft || busy} onClick={() => void restore()}>恢复默认</button>
          }
        />
      </form>
    </section>
  );
}
