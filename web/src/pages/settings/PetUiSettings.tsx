import { emitTo, listen, TauriEvent } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type BubbleConfig_Serialize, type CompanionMode, type PetMenuConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";

const menuLabels = {
  showModeToggle: "语法纠错开关",
  showSceneButton: "对话场景",
  showVocabButton: "单词练习",
  showPatternButton: "句型练习",
  showScreenPeekButton: "看屏",
  showTextInputButton: "文字输入",
  showSettingsButton: "设置",
} as const;

type BubbleAppearance = Pick<BubbleConfig_Serialize, "opacity" | "fontSizePx" | "fontSizeMode" | "allowTextSelect">;
type BubblePreview = { active: false } | ({ active: true } & BubbleAppearance);

export function PetUiSettings({ config, busy, hideRevision, save }: {
  config: AppConfig_Serialize;
  busy: boolean;
  hideRevision: number;
  save: (config: AppConfig_Serialize, scope: "petUi" | "companionMode", report: (status: string) => void) => Promise<AppConfig_Serialize | undefined>;
}) {
  const [menuEdits, setMenuEdits] = useState<Partial<PetMenuConfig_Serialize>>({});
  const [bubbleEdits, setBubbleEdits] = useState<Partial<BubbleAppearance>>({});
  const [touchEdit, setTouchEdit] = useState<boolean>();
  const [savingAppearance, setSavingAppearance] = useState(false);
  const [modeStatus, setModeStatus] = useState("");
  const [uiStatus, setUiStatus] = useState("");
  const previewActive = useRef(false);
  const pendingPreview = useRef(Promise.resolve());
  const menu = { ...config.petUi.menu, ...menuEdits };
  const bubble = { ...config.petUi.bubble, ...bubbleEdits };
  const disabled = busy || savingAppearance;

  const sendPreview = useCallback((payload: BubblePreview) => {
    previewActive.current = payload.active;
    pendingPreview.current = pendingPreview.current.then(async () => {
      await Promise.allSettled([
        emitTo("bubble", "bubble-preview", payload),
        emitTo("pet", "bubble-preview", payload),
      ]);
    });
  }, []);

  const endPreview = useCallback(() => {
    if (previewActive.current) sendPreview({ active: false });
  }, [sendPreview]);

  useEffect(() => { endPreview(); }, [endPreview, hideRevision]);

  useEffect(() => {
    const onVisibility = () => { if (document.hidden) endPreview(); };
    const closeListener = listen(TauriEvent.WINDOW_CLOSE_REQUESTED, endPreview, { target: { kind: "Window", label: "settings" } });
    void closeListener.catch(() => undefined);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      void closeListener.then((unlisten) => unlisten(), () => undefined);
      endPreview();
    };
  }, [endPreview]);

  function previewAppearance(patch: Partial<BubbleAppearance>) {
    setBubbleEdits((previous) => ({ ...previous, ...patch }));
    const next = { ...bubble, ...patch };
    sendPreview({
      active: true,
      opacity: next.opacity ?? 1,
      fontSizePx: next.fontSizePx,
      fontSizeMode: next.fontSizeMode,
      allowTextSelect: next.allowTextSelect,
    });
  }

  async function saveAppearance(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (disabled) return;
    setSavingAppearance(true);
    try {
      const latest = await commands.getConfig();
      const saved = await save({
        ...latest,
        petUi: {
          ...latest.petUi,
            touchInteractionEnabled: touchEdit ?? latest.petUi.touchInteractionEnabled,
          menu: { ...latest.petUi.menu, ...menuEdits },
          bubble: { ...latest.petUi.bubble, ...bubbleEdits },
        },
      }, "petUi", setUiStatus);
      if (saved) {
        sendPreview({ active: false });
        setMenuEdits({});
        setBubbleEdits({});
        setTouchEdit(undefined);
      }
    } catch (failure) {
      setUiStatus(errorMessage(failure));
    } finally {
      setSavingAppearance(false);
    }
  }

  return <section className="mb-6 space-y-4 rounded-xl border border-slate-200 bg-white p-4 text-sm">
    <h2 className="text-base font-semibold">桌宠互动</h2>
    <label className="grid max-w-xs gap-1">
      陪伴模式
      <select className={fieldStyle} value={config.companionMode} disabled={disabled}
        onChange={(event) => void save({ ...config, companionMode: event.target.value as CompanionMode }, "companionMode", setModeStatus)}>
        <option value="balanced">默认混合</option>
        <option value="chatOnly">纯聊天</option>
        <option value="studyOnly">纯学习</option>
      </select>
    </label>
    {modeStatus && <p role="status">{modeStatus}</p>}
    <form className="space-y-4" onSubmit={(event) => void saveAppearance(event)}>
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={touchEdit ?? config.petUi.touchInteractionEnabled} disabled={disabled}
          onChange={(event) => setTouchEdit(event.target.checked)} />
        启用桌宠点击与摸头互动
      </label>
      <fieldset disabled={disabled} className="grid gap-2 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
        <legend className="px-1 font-medium">底部菜单</legend>
        <p className="text-slate-600 sm:col-span-2">在桌宠上按鼠标中键可收起或展开。录音按钮会保留。</p>
        {(Object.keys(menuLabels) as (keyof typeof menuLabels)[]).map((key) => (
          <label className="flex items-center gap-2" key={key}>
            <input type="checkbox" checked={menu[key]} onChange={(event) => setMenuEdits({ ...menuEdits, [key]: event.target.checked })} />
            {menuLabels[key]}
          </label>
        ))}
      </fieldset>
      <fieldset disabled={disabled} className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
        <legend className="px-1 font-medium">对话框外观与交互</legend>
        <p className="text-slate-600 sm:col-span-2">在对话框上按住右键可上下移动，滚轮可缩放。</p>
        <label className="grid gap-1">
          气泡不透明度 · {Math.round((bubble.opacity ?? 1) * 100)}%
          <input type="range" min={0.35} max={1} step={0.01} value={bubble.opacity ?? 1}
            onChange={(event) => previewAppearance({ opacity: event.target.valueAsNumber })} />
        </label>
        <label className="grid gap-1">
          字号 · {bubble.fontSizePx} px
          <input type="range" min={11} max={28} value={bubble.fontSizePx}
            onChange={(event) => previewAppearance({ fontSizePx: event.target.valueAsNumber })} />
        </label>
        <div className="grid gap-1 sm:col-span-2">
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={bubble.fontSizeMode === "auto"}
              onChange={(event) => previewAppearance({ fontSizeMode: event.target.checked ? "auto" : "manual" })} />
            随气泡缩放
          </label>
          <p className="text-slate-600">开启后每次缩放气泡会自动同步字号，缩放前仍可在此手动微调。</p>
        </div>
        <label className="flex items-center gap-2 sm:col-span-2">
          <input type="checkbox" checked={bubble.allowTextSelect}
            onChange={(event) => previewAppearance({ allowTextSelect: event.target.checked })} />
          允许左键选中文字，按 Ctrl+C 复制
        </label>
      </fieldset>
      <div className="flex flex-wrap gap-2">
        <button type="submit" className={primaryButton} disabled={disabled}>保存桌宠外观与菜单</button>
        <button type="button" className={`${fieldStyle} disabled:opacity-40`} disabled={disabled || !Object.keys(bubbleEdits).length}
          onClick={() => { sendPreview({ active: false }); setBubbleEdits({}); }}>还原预览</button>
      </div>
      {uiStatus && <p role="status">{uiStatus}</p>}
    </form>
  </section>;
}
