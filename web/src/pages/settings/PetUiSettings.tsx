import { emitTo, listen, TauriEvent } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type BubbleConfig_Serialize, type CompanionMode, type JpReadingAssistMode, type PetMenuConfig_Serialize } from "../../bindings";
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

const readingAssistModes = {
  off: { label: "关闭", description: "仅使用本地词典注音，零额外耗时。" },
  light: { label: "轻量纠偏（推荐）", description: "同轮轻量修正多音字与 TTS 断句停顿，同步改善注音与朗读。" },
  full: { label: "全句校对（不推荐）", description: "同轮逐词校对整句振假名，输出稍慢，若校验有偏差会自动回退本地词典。" },
} satisfies Record<JpReadingAssistMode, { label: string; description: string }>;

type BubbleAppearance = Pick<BubbleConfig_Serialize, "opacity" | "fontSizePx" | "fontSizeMode" | "allowTextSelect">;
type BubblePreview = { active: false } | ({ active: true } & BubbleAppearance);
type TimingEdits = Partial<Record<"autoHideSecs" | "touchAutoHideSecs" | "touchCooldownSecs", string>>;

export function PetUiSettings({ config, busy, hideRevision, save }: {
  config: AppConfig_Serialize;
  busy: boolean;
  hideRevision: number;
  save: (config: AppConfig_Serialize, scope: "petUi" | "companionMode", report: (status: string) => void) => Promise<AppConfig_Serialize | undefined>;
}) {
  const [menuEdits, setMenuEdits] = useState<Partial<PetMenuConfig_Serialize>>({});
  const [bubbleEdits, setBubbleEdits] = useState<Partial<BubbleAppearance>>({});
  const bubbleEditsRef = useRef(bubbleEdits);
  const [timingEdits, setTimingEdits] = useState<TimingEdits>({});
  const [touchEdit, setTouchEdit] = useState<boolean>();
  const [readingAssistEdit, setReadingAssistEdit] = useState<JpReadingAssistMode>();
  const [savingAppearance, setSavingAppearance] = useState(false);
  const [modeStatus, setModeStatus] = useState("");
  const [uiStatus, setUiStatus] = useState("");
  const previewActive = useRef(false);
  const pendingPreview = useRef(Promise.resolve());
  const menu = { ...config.petUi.menu, ...menuEdits };
  const bubble = { ...config.petUi.bubble, ...bubbleEdits };
  const disabled = busy || savingAppearance;

  const updateBubbleEdits = useCallback((edits: Partial<BubbleAppearance>) => {
    bubbleEditsRef.current = edits;
    setBubbleEdits(edits);
  }, []);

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
    let active = true;
    const onVisibility = () => { if (document.hidden) endPreview(); };
    const closeListener = listen(TauriEvent.WINDOW_CLOSE_REQUESTED, endPreview, { target: { kind: "Window", label: "settings" } });
    const fontSyncListener = listen<{ fontSizePx: number }>("bubble-font-size-synced", ({ payload }) => {
      const edits = bubbleEditsRef.current;
      if (active && (edits.fontSizePx !== undefined || previewActive.current) && edits.fontSizePx !== payload.fontSizePx) {
        updateBubbleEdits({ ...edits, fontSizePx: payload.fontSizePx });
      }
    });
    const listeners = [closeListener, fontSyncListener];
    for (const listener of listeners) void listener.catch(() => undefined);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      active = false;
      document.removeEventListener("visibilitychange", onVisibility);
      for (const listener of listeners) void listener.then((unlisten) => unlisten(), () => undefined);
      endPreview();
    };
  }, [endPreview, updateBubbleEdits]);

  useEffect(() => {
    const edits = bubbleEditsRef.current;
    if (previewActive.current || edits.fontSizePx === undefined) return;
    const otherEdits = { ...edits };
    delete otherEdits.fontSizePx;
    updateBubbleEdits(otherEdits);
  }, [config.petUi.bubble.fontSizePx, updateBubbleEdits]);

  function previewAppearance(patch: Partial<BubbleAppearance>) {
    const edits = { ...bubbleEditsRef.current, ...patch };
    updateBubbleEdits(edits);
    const next = { ...config.petUi.bubble, ...edits };
    sendPreview({
      active: true,
      opacity: next.opacity ?? 1,
      fontSizePx: next.fontSizePx,
      fontSizeMode: next.fontSizeMode,
      allowTextSelect: next.allowTextSelect,
    });
  }

  function changeTiming(field: keyof TimingEdits, value: string) {
    setTimingEdits((edits) => ({ ...edits, [field]: value }));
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
          touchCooldownSecs: Number(timingEdits.touchCooldownSecs ?? latest.petUi.touchCooldownSecs),
          jpReadingAssistMode: readingAssistEdit ?? latest.petUi.jpReadingAssistMode,
          menu: { ...latest.petUi.menu, ...menuEdits },
          bubble: {
            ...latest.petUi.bubble,
            ...bubbleEditsRef.current,
            autoHideSecs: Number(timingEdits.autoHideSecs ?? latest.petUi.bubble.autoHideSecs),
            touchAutoHideSecs: Number(timingEdits.touchAutoHideSecs ?? latest.petUi.bubble.touchAutoHideSecs),
          },
        },
      }, "petUi", setUiStatus);
      if (saved) {
        sendPreview({ active: false });
        setMenuEdits({});
        updateBubbleEdits({});
        setTimingEdits({});
        setTouchEdit(undefined);
        setReadingAssistEdit(undefined);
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
      <label className="grid gap-1">
        触摸互动播完冷却（秒）
        <input className={`${fieldStyle} w-24`} type="number" min={0} step={1} required disabled={disabled}
          max={timingEdits.touchCooldownSecs === undefined ? Math.max(10, config.petUi.touchCooldownSecs) : 10}
          value={timingEdits.touchCooldownSecs ?? config.petUi.touchCooldownSecs}
          onChange={(event) => changeTiming("touchCooldownSecs", event.target.value)} />
        <span className="text-slate-600">可设为 0–10 秒，默认 2 秒。语音合成与播放期间再点桌宠仅触发动作不打断，播完后再间隔此秒数即可触发下一句。</span>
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
        <label className="grid content-start gap-1">
          普通对话 / 看屏气泡自动消失时间（秒）
          <input className={`${fieldStyle} w-24`} type="number" min={0} max={600} step={1} required
            value={timingEdits.autoHideSecs ?? bubble.autoHideSecs}
            onChange={(event) => changeTiming("autoHideSecs", event.target.value)} />
          <span className="text-slate-600">默认 30 秒。0 = 永不自动消失；鼠标悬停、选字、查词或朗读时自动暂停，结束后重新倒计时。</span>
        </label>
        <label className="grid content-start gap-1">
          摸头 / 轻点气泡自动消失时间（秒）
          <input className={`${fieldStyle} w-24`} type="number" min={0} max={600} step={1} required
            value={timingEdits.touchAutoHideSecs ?? bubble.touchAutoHideSecs}
            onChange={(event) => changeTiming("touchAutoHideSecs", event.target.value)} />
          <span className="text-slate-600">默认 10 秒。0 = 永不自动消失。</span>
        </label>
      </fieldset>
      <div className="space-y-2">
        <label className="grid max-w-xs gap-1">
          AI 振假名与读音辅助
          <select className={fieldStyle} value={readingAssistEdit ?? config.petUi.jpReadingAssistMode} disabled={disabled}
            onChange={(event) => setReadingAssistEdit(event.target.value as JpReadingAssistMode)}>
            {Object.entries(readingAssistModes).map(([mode, { label }]) => <option key={mode} value={mode}>{label}</option>)}
          </select>
        </label>
        <dl className="grid gap-x-2 gap-y-1 text-slate-600 sm:grid-cols-[auto_1fr]">
          {Object.values(readingAssistModes).map(({ label, description }) => (
            <div key={label} className="sm:contents">
              <dt className="font-medium">{label}</dt>
              <dd>{description}</dd>
            </div>
          ))}
        </dl>
      </div>
      <div className="flex flex-wrap gap-2">
        <button type="submit" className={primaryButton} disabled={disabled}>保存桌宠设置</button>
        <button type="button" className={`${fieldStyle} disabled:opacity-40`} disabled={disabled || !Object.keys(bubbleEdits).length}
          onClick={() => { sendPreview({ active: false }); updateBubbleEdits({}); }}>还原预览</button>
      </div>
      {uiStatus && <p role="status">{uiStatus}</p>}
    </form>
  </section>;
}
