import { useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type BubbleConfig_Serialize, type CompanionMode, type PetMenuConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";

const menuLabels = {
  showModeToggle: "聊天／解说切换",
  showSceneButton: "对话场景",
  showVocabButton: "单词练习",
  showPatternButton: "句型练习",
  showScreenPeekButton: "看屏",
  showTextInputButton: "文字输入",
  showSettingsButton: "设置",
} as const;

export function PetUiSettings({ config, busy, save }: {
  config: AppConfig_Serialize;
  busy: boolean;
  save: (config: AppConfig_Serialize, scope: "petUi" | "companionMode", report: (status: string) => void) => Promise<AppConfig_Serialize | undefined>;
}) {
  const [menuEdits, setMenuEdits] = useState<Partial<PetMenuConfig_Serialize>>({});
  const [bubbleEdits, setBubbleEdits] = useState<Partial<BubbleConfig_Serialize>>({});
  const [modeStatus, setModeStatus] = useState("");
  const [uiStatus, setUiStatus] = useState("");
  const menu = { ...config.petUi.menu, ...menuEdits };
  const bubble = { ...config.petUi.bubble, ...bubbleEdits };

  async function saveAppearance(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    try {
      const latest = await commands.getConfig();
      const saved = await save({
        ...latest,
        petUi: {
          ...latest.petUi,
          menu: { ...latest.petUi.menu, ...menuEdits },
          bubble: { ...latest.petUi.bubble, ...bubbleEdits },
        },
      }, "petUi", setUiStatus);
      if (saved) { setMenuEdits({}); setBubbleEdits({}); }
    } catch (failure) {
      setUiStatus(errorMessage(failure));
    }
  }

  return <section className="mb-6 space-y-4 rounded-xl border border-slate-200 bg-white p-4 text-sm">
    <h2 className="text-base font-semibold">桌宠互动</h2>
    <label className="grid max-w-xs gap-1">
      陪伴模式
      <select className={fieldStyle} value={config.companionMode} disabled={busy}
        onChange={(event) => void save({ ...config, companionMode: event.target.value as CompanionMode }, "companionMode", setModeStatus)}>
        <option value="balanced">默认混合</option>
        <option value="chatOnly">纯聊天</option>
        <option value="studyOnly">纯学习</option>
      </select>
    </label>
    {modeStatus && <p role="status">{modeStatus}</p>}
    <form className="space-y-4" onSubmit={(event) => void saveAppearance(event)}>
      <fieldset disabled={busy} className="grid gap-2 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
        <legend className="px-1 font-medium">底部菜单</legend>
        <p className="text-slate-600 sm:col-span-2">在桌宠上按鼠标中键可收起或展开。录音按钮会保留。</p>
        {(Object.keys(menuLabels) as (keyof typeof menuLabels)[]).map((key) => (
          <label className="flex items-center gap-2" key={key}>
            <input type="checkbox" checked={menu[key]} onChange={(event) => setMenuEdits({ ...menuEdits, [key]: event.target.checked })} />
            {menuLabels[key]}
          </label>
        ))}
      </fieldset>
      <fieldset disabled={busy} className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
        <legend className="px-1 font-medium">对话框外观与交互</legend>
        <p className="text-slate-600 sm:col-span-2">在对话框上按住右键可上下移动，滚轮可缩放。</p>
        <label className="grid gap-1">
          气泡不透明度 · {Math.round((bubble.opacity ?? 1) * 100)}%
          <input type="range" min={0.35} max={1} step={0.01} value={bubble.opacity ?? 1}
            onChange={(event) => setBubbleEdits({ ...bubbleEdits, opacity: event.target.valueAsNumber })} />
        </label>
        <label className="grid gap-1">
          字号方式
          <select className={fieldStyle} value={bubble.fontSizeMode} onChange={(event) =>
            setBubbleEdits({ ...bubbleEdits, fontSizeMode: event.target.value as BubbleConfig_Serialize["fontSizeMode"] })}>
            <option value="auto">随气泡缩放</option>
            <option value="manual">手动字号</option>
          </select>
        </label>
        {bubble.fontSizeMode === "manual" && <label className="grid gap-1">
          手动字号 · {bubble.fontSizePx} px
          <input type="range" min={11} max={28} value={bubble.fontSizePx}
            onChange={(event) => setBubbleEdits({ ...bubbleEdits, fontSizePx: event.target.valueAsNumber })} />
        </label>}
        <label className="flex items-center gap-2 sm:col-span-2">
          <input type="checkbox" checked={bubble.allowTextSelect}
            onChange={(event) => setBubbleEdits({ ...bubbleEdits, allowTextSelect: event.target.checked })} />
          允许左键选中文字，按 Ctrl+C 复制
        </label>
      </fieldset>
      <button type="submit" className={primaryButton} disabled={busy}>保存桌宠外观与菜单</button>
      {uiStatus && <p role="status">{uiStatus}</p>}
    </form>
  </section>;
}
