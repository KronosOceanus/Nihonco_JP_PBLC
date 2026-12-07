import { emitTo, listen, TauriEvent } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type BubbleConfig_Serialize, type BubbleTextContrast, type BubbleThemePreset,
  type CardBackgroundSlot_Serialize, type CompanionMode, type JpReadingAssistMode, type PetMenuConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { resolveBubbleThemeVars, resolveCardBackdrop, useBubbleBackgroundLibrary,
  type BackgroundSettings, type BackgroundSlotKey, type BubbleTheme } from "../../theme/bubbleTheme";
import { BUBBLE_FONT_SIZE_SYNCED_EVENT, BUBBLE_PREVIEW_EVENT, type BubblePreviewPayload } from "../bubble/bubbleProtocol";
import { BubbleBackgroundEditor } from "./BubbleBackgroundEditor";
import { fieldStyle } from "./PathPicker";
import { StickySaveBar } from "./StickySaveBar";

const menuLabels = {
  showModeToggle: "语法纠错开关",
  showSceneButton: "对话场景",
  showVocabButton: "单词练习",
  showPatternButton: "句型练习",
  showScreenPeekButton: "看屏",
  showTextInputButton: "文字输入",
  showSettingsButton: "设置",
  showContinuousButton: "连续对话",
  showHardMuteButton: "彻底闭麦（默认隐藏，可用快捷键或托盘切换）",
} as const;

const readingAssistModes = {
  off: { label: "关闭", description: "仅使用本地词典注音，零额外耗时。" },
  light: { label: "轻量纠偏", description: "同轮轻量修正多音字与 TTS 断句停顿，同步改善注音与朗读。" },
  full: { label: "全句校对", description: "同轮逐词校对整句振假名，输出稍慢，若校验有偏差会自动回退本地词典。" },
} satisfies Record<JpReadingAssistMode, { label: string; description: string }>;

const themePresets = {
  warmPaper: "暖纸默认", snowWhite: "素白清晰", matchaPaper: "抹茶护眼", nightInk: "夜墨深色", custom: "自定义",
} satisfies Record<BubbleThemePreset, string>;
const textContrasts = { soft: "柔和", standard: "标准", high: "高对比" } satisfies Record<BubbleTextContrast, string>;
const colorFields = [
  { key: "customBgColor", variable: "--bubble-surface", label: "背景颜色" },
  { key: "customJpColor", variable: "--bubble-ink", label: "日语正文颜色" },
  { key: "customExampleColor", variable: "--bubble-example", label: "例句颜色" },
  { key: "customZhColor", variable: "--bubble-muted", label: "中文翻译颜色" },
] as const;
const defaultColors = { customBgColor: null, customJpColor: null, customExampleColor: null, customZhColor: null };

type BubbleAppearance = BubbleTheme & Pick<BubbleConfig_Serialize, "opacity" | "fontSizePx" | "fontSizeMode" | "allowTextSelect">
  & Omit<BackgroundSettings, BackgroundSlotKey>
  & Record<BackgroundSlotKey, Pick<CardBackgroundSlot_Serialize, "scrimOpacity">>;
type BubblePreview = { active: false } | (Omit<Extract<BubblePreviewPayload, { active: true }>, "sentAt"> & BubbleTheme);
type TimingEdits = Partial<Record<"autoHideSecs" | "touchAutoHideSecs" | "touchCooldownSecs", string>>;

function applyAppearanceEdits(saved: BubbleConfig_Serialize, edits: Partial<BubbleAppearance>): BubbleConfig_Serialize {
  return {
    ...saved, ...edits,
    sharedBackground: { ...saved.sharedBackground, ...edits.sharedBackground },
    chatBackground: { ...saved.chatBackground, ...edits.chatBackground },
    vocabBackground: { ...saved.vocabBackground, ...edits.vocabBackground },
    patternBackground: { ...saved.patternBackground, ...edits.patternBackground },
  };
}

export function PetUiSettings({ config, active, busy, hideRevision, save, onConfig }: {
  config: AppConfig_Serialize;
  active: boolean;
  busy: boolean;
  hideRevision: number;
  onConfig: (config: AppConfig_Serialize) => void;
  save: (config: AppConfig_Serialize, scope: "companionMode", report: (status: string) => void) => Promise<AppConfig_Serialize | undefined>;
}) {
  const [menuEdits, setMenuEdits] = useState<Partial<PetMenuConfig_Serialize>>({});
  const [bubbleEdits, setBubbleEdits] = useState<Partial<BubbleAppearance>>({});
  const bubbleEditsRef = useRef(bubbleEdits);
  const [timingEdits, setTimingEdits] = useState<TimingEdits>({});
  const [touchEdit, setTouchEdit] = useState<boolean>();
  const [noSpeakingEdit, setNoSpeakingEdit] = useState<boolean>();
  const [readingAssistEdit, setReadingAssistEdit] = useState<JpReadingAssistMode>();
  const [savingAppearance, setSavingAppearance] = useState(false);
  const [modeStatus, setModeStatus] = useState("");
  const [uiStatus, setUiStatus] = useState("");
  const previewActive = useRef(false);
  const pendingPreview = useRef(Promise.resolve());
  const menu = { ...config.petUi.menu, ...menuEdits };
  const bubble = applyAppearanceEdits(config.petUi.bubble, bubbleEdits);
  const darkMode = config.petUi.darkMode;
  const backgroundLibrary = useBubbleBackgroundLibrary();
  const themeVars = resolveBubbleThemeVars(bubble, darkMode);
  const disabled = busy || savingAppearance;
  const dirty = Object.keys(menuEdits).length > 0
    || Object.keys(bubbleEdits).length > 0
    || Object.keys(timingEdits).length > 0
    || touchEdit !== undefined
    || noSpeakingEdit !== undefined
    || readingAssistEdit !== undefined;

  const updateBubbleEdits = useCallback((edits: Partial<BubbleAppearance>) => {
    bubbleEditsRef.current = edits;
    setBubbleEdits(edits);
  }, []);

  const sendPreview = useCallback((payload: BubblePreview) => {
    previewActive.current = payload.active;
    const preview = { ...payload, sentAt: performance.timeOrigin + performance.now() };
    pendingPreview.current = pendingPreview.current.then(async () => {
      await Promise.allSettled([
        emitTo("bubble", BUBBLE_PREVIEW_EVENT, preview),
        emitTo("pet", BUBBLE_PREVIEW_EVENT, preview),
      ]);
    });
  }, []);

  const endPreview = useCallback(() => {
    if (previewActive.current) sendPreview({ active: false });
  }, [sendPreview]);

  useEffect(() => { endPreview(); }, [endPreview, hideRevision]);
  useEffect(() => { if (!active) endPreview(); }, [active, endPreview]);

  useEffect(() => {
    let active = true;
    const onVisibility = () => { if (document.hidden) endPreview(); };
    const closeListener = listen(TauriEvent.WINDOW_CLOSE_REQUESTED, endPreview, { target: { kind: "Window", label: "settings" } });
    const fontSyncListener = listen<{ fontSizePx: number }>(BUBBLE_FONT_SIZE_SYNCED_EVENT, ({ payload }) => {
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
    const next = applyAppearanceEdits(config.petUi.bubble, edits);
    sendPreview({
      active: true,
      opacity: next.opacity ?? 1,
      fontSizePx: next.fontSizePx,
      fontSizeMode: next.fontSizeMode,
      allowTextSelect: next.allowTextSelect,
      themePreset: next.themePreset ?? "warmPaper",
      textContrast: next.textContrast ?? "standard",
      customBgColor: next.customBgColor ?? null,
      customJpColor: next.customJpColor ?? null,
      customExampleColor: next.customExampleColor ?? null,
      customZhColor: next.customZhColor ?? null,
      backdrops: {
        chat: resolveCardBackdrop(next, "chat", backgroundLibrary.assets, darkMode),
        vocab: resolveCardBackdrop(next, "vocab", backgroundLibrary.assets, darkMode),
        pattern: resolveCardBackdrop(next, "pattern", backgroundLibrary.assets, darkMode),
      },
    });
  }

  async function bindBackground(key: BackgroundSlotKey, slot: CardBackgroundSlot_Serialize, blurPx?: number) {
    const edits = bubbleEditsRef.current;
    setSavingAppearance(true);
    try {
      const saved = await commands.patchBubbleBackgrounds({
        [key]: slot,
        shareBackgroundImage: edits.shareBackgroundImage,
        frostedGlassBlurPx: blurPx,
        frostedGlassEnabled: blurPx === undefined ? undefined : edits.frostedGlassEnabled,
      });
      void backgroundLibrary.refresh();
      const remaining = { ...bubbleEditsRef.current };
      delete remaining[key];
      delete remaining.shareBackgroundImage;
      if (blurPx !== undefined) {
        delete remaining.frostedGlassBlurPx;
        delete remaining.frostedGlassEnabled;
      }
      onConfig(saved);
      updateBubbleEdits(remaining);
      endPreview();
    } finally {
      setSavingAppearance(false);
    }
  }

  function changeColor(key: (typeof colorFields)[number]["key"], color: string) {
    const current = { ...config.petUi.bubble, ...bubbleEditsRef.current };
    const colors = resolveBubbleThemeVars(current);
    // Carry over the visible palette when a picker first switches a preset to custom.
    const fromAnotherPreset = current.themePreset && current.themePreset !== "warmPaper" && current.themePreset !== "custom";
    const defaults = fromAnotherPreset ? Object.fromEntries(colorFields.map((field) => [field.key, colors[field.variable]]))
      : current.themePreset === "custom" ? {} : defaultColors;
    previewAppearance({ ...defaults, [key]: color, themePreset: "custom" });
  }

  function changeTiming(field: keyof TimingEdits, value: string) {
    setTimingEdits((edits) => ({ ...edits, [field]: value }));
  }

  async function saveAppearance(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (disabled) return;
    setSavingAppearance(true);
    try {
      const saved = await commands.patchPetUi({
        ...(touchEdit === undefined ? {} : { touchInteractionEnabled: touchEdit }),
        ...(noSpeakingEdit === undefined ? {} : { vocabNoSpeakingMode: noSpeakingEdit }),
        ...(readingAssistEdit === undefined ? {} : { jpReadingAssistMode: readingAssistEdit }),
        ...(timingEdits.touchCooldownSecs === undefined ? {} : { touchCooldownSecs: Number(timingEdits.touchCooldownSecs) }),
        menu: menuEdits,
        bubble: {
          ...bubbleEditsRef.current,
          ...(timingEdits.autoHideSecs === undefined ? {} : { autoHideSecs: Number(timingEdits.autoHideSecs) }),
          ...(timingEdits.touchAutoHideSecs === undefined ? {} : { touchAutoHideSecs: Number(timingEdits.touchAutoHideSecs) }),
        },
      }, null);
      onConfig(saved);
      setUiStatus("已保存并应用");
      sendPreview({ active: false });
      setMenuEdits({});
      updateBubbleEdits({});
      setTimingEdits({});
      setTouchEdit(undefined);
      setNoSpeakingEdit(undefined);
      setReadingAssistEdit(undefined);
    } catch (failure) {
      setUiStatus(errorMessage(failure));
    } finally {
      setSavingAppearance(false);
    }
  }

  return <section id="pet-ui" className="scroll-mt-20 space-y-4 rounded-xl border border-slate-200 bg-white p-4 text-sm">
    <div id="pet-ui-companion" className="scroll-mt-20 space-y-4">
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
    </div>
    <form className="grid gap-4" onSubmit={(event) => void saveAppearance(event)}>
      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
        <input type="checkbox" checked={touchEdit ?? config.petUi.touchInteractionEnabled} disabled={disabled}
          onChange={(event) => setTouchEdit(event.target.checked)} />
        启用桌宠点击与摸头互动
      </label>
      <div className="grid gap-1">
        <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
          <input type="checkbox" checked={noSpeakingEdit ?? config.petUi.vocabNoSpeakingMode} disabled={disabled}
            aria-describedby="vocab-no-speaking-description" onChange={(event) => setNoSpeakingEdit(event.target.checked)} />
          单词免开口模式
        </label>
        <p id="vocab-no-speaking-description" className="text-slate-600">开启后，“读”和“说”模式改为手写输入假名完成，适合不方便开口的环境。</p>
      </div>
      <label className="grid gap-1">
        触摸互动播完冷却（秒）
        <input className={`${fieldStyle} w-24`} type="number" min={0} step={1} required disabled={disabled}
          max={timingEdits.touchCooldownSecs === undefined ? Math.max(10, config.petUi.touchCooldownSecs) : 10}
          value={timingEdits.touchCooldownSecs ?? config.petUi.touchCooldownSecs}
          onChange={(event) => changeTiming("touchCooldownSecs", event.target.value)} />
        <span className="text-slate-600">可设为 0–10 秒，默认 2 秒。语音合成与播放期间再点桌宠仅触发动作不打断，播完后再间隔此秒数即可触发下一句。</span>
      </label>
      <fieldset id="pet-ui-menu" disabled={disabled} className="scroll-mt-20 grid gap-2 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
        <legend className="px-1 font-medium">底部菜单</legend>
        <p className="text-slate-600 sm:col-span-2">在桌宠上按鼠标中键可收起或展开。录音按钮会保留。</p>
        {(Object.keys(menuLabels) as (keyof typeof menuLabels)[]).map((key) => (
          <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer" key={key}>
            <input type="checkbox" checked={menu[key]} onChange={(event) => setMenuEdits({ ...menuEdits, [key]: event.target.checked })} />
            {menuLabels[key]}
          </label>
        ))}
      </fieldset>
      <fieldset id="pet-ui-bubble" disabled={disabled} className="scroll-mt-20 grid gap-3 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
        <legend className="px-1 font-medium">对话框外观与交互</legend>
        {darkMode && (
          <p className="rounded-lg border border-teal-200 bg-teal-50 px-3 py-2 text-xs text-teal-950 sm:col-span-2">
            当前已开启全局黑夜模式：气泡与学习卡自动采用夜墨深色（自定义背景图自动叠加暗色毛玻璃遮罩）。此处保存的日间配色将在切回日间时自动恢复。
          </p>
        )}
        <p className="text-xs text-slate-600 sm:col-span-2">
          快捷提示：气泡内点击<strong>鼠标中键</strong>可切换清爽模式（隐藏/显示左上角语言与振假名开关）；完整手势说明可在「对话模型」页展开查看。
        </p>
        <label className="grid gap-1">
          配色预设
          <select className={fieldStyle} value={bubble.themePreset ?? "warmPaper"}
            onChange={(event) => previewAppearance({ themePreset: event.target.value as BubbleThemePreset })}>
            {Object.entries(themePresets).map(([preset, label]) => <option key={preset} value={preset}>{label}</option>)}
          </select>
        </label>
        <label className="grid gap-1">
          文字深度
          <select className={fieldStyle} value={bubble.textContrast ?? "standard"}
            onChange={(event) => previewAppearance({ textContrast: event.target.value as BubbleTextContrast })}>
            {Object.entries(textContrasts).map(([contrast, label]) => <option key={contrast} value={contrast}>{label}</option>)}
          </select>
        </label>
        <div className="grid gap-3 sm:col-span-2">
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            {colorFields.map(({ key, variable, label }) => (
              <label key={key} className="inline-flex items-center gap-2">
                <input className="h-7 w-9 cursor-pointer rounded border border-slate-300 p-0.5" type="color"
                  value={themeVars[variable]} onChange={(event) => changeColor(key, event.target.value)} />
                {label}
              </label>
            ))}
            <button type="button" className={fieldStyle} onClick={() => previewAppearance(defaultColors)}>恢复预设色</button>
          </div>
          <div role="group" aria-label="对话框配色预览" className="rounded-lg border p-3" style={{
            ...themeVars,
            backgroundColor: `color-mix(in srgb, var(--bubble-surface) ${(bubble.opacity ?? 1) * 100}%, transparent)`,
            borderColor: "var(--bubble-border)", color: "var(--bubble-ink)", fontSize: bubble.fontSizePx,
          }}>
            <p className="font-semibold" lang="ja">今日も一緒に日本語を楽しもう。</p>
            <p className="text-[var(--bubble-example)]" lang="ja">例文　毎朝、日本語を練習します。</p>
            <p className="text-[var(--bubble-muted)]">例句翻译 · 我每天早上都练习日语。</p>
          </div>
        </div>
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
          <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
            <input type="checkbox" checked={bubble.fontSizeMode === "auto"}
              onChange={(event) => previewAppearance({ fontSizeMode: event.target.checked ? "auto" : "manual" })} />
            随气泡缩放
          </label>
          <p className="text-slate-600">开启后每次缩放气泡会自动同步字号，缩放前仍可在此手动微调。</p>
        </div>
        <div className="sm:col-span-2">
          <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
            <input type="checkbox" checked={bubble.allowTextSelect}
              onChange={(event) => previewAppearance({ allowTextSelect: event.target.checked })} />
            允许左键选中文字，按 Ctrl+C 复制
          </label>
        </div>
        <div className="grid content-start gap-1">
          <label htmlFor="bubble-auto-hide" className="w-fit justify-self-start">普通对话 / 看屏气泡自动消失时间（秒）</label>
          <input id="bubble-auto-hide" className={`${fieldStyle} w-24`} type="number" min={0} max={600} step={1} required
            value={timingEdits.autoHideSecs ?? bubble.autoHideSecs}
            onChange={(event) => changeTiming("autoHideSecs", event.target.value)} />
          <span className="text-slate-600">默认 30 秒。0 = 永不自动消失；鼠标悬停、选字、查词或朗读时自动暂停，结束后重新倒计时。</span>
        </div>
        <div className="grid content-start gap-1">
          <label htmlFor="bubble-touch-auto-hide" className="w-fit justify-self-start">摸头 / 轻点气泡自动消失时间（秒）</label>
          <input id="bubble-touch-auto-hide" className={`${fieldStyle} w-24`} type="number" min={0} max={600} step={1} required
            value={timingEdits.touchAutoHideSecs ?? bubble.touchAutoHideSecs}
            onChange={(event) => changeTiming("touchAutoHideSecs", event.target.value)} />
          <span className="text-slate-600">默认 2 秒（说完话后开始倒计时）。0 = 永不自动消失。</span>
        </div>
        <BubbleBackgroundEditor
          bubble={bubble}
          active={active}
          hideRevision={hideRevision}
          disabled={disabled}
          assets={backgroundLibrary.assets}
          libraryFailure={backgroundLibrary.failure}
          onPreview={previewAppearance}
          onBind={bindBackground}
        />
      </fieldset>
      <div id="pet-ui-reading-assist" className="scroll-mt-20 space-y-2">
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
      <StickySaveBar
        dirty={dirty}
        saving={savingAppearance}
        disabled={disabled}
        saveLabel="保存桌宠设置"
        onDiscard={() => {
          sendPreview({ active: false });
          setMenuEdits({});
          updateBubbleEdits({});
          setTimingEdits({});
          setTouchEdit(undefined);
          setNoSpeakingEdit(undefined);
          setReadingAssistEdit(undefined);
          setUiStatus("");
        }}
        status={uiStatus}
        extraActions={Object.keys(bubbleEdits).length > 0 ? (
          <button type="button" className={`${fieldStyle} disabled:opacity-40`} disabled={disabled}
            onClick={() => { sendPreview({ active: false }); updateBubbleEdits({}); }}>还原预览</button>
        ) : undefined}
      />
    </form>
  </section>;
}
