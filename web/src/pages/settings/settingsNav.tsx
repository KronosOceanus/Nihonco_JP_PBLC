import { createContext, useContext, type ReactNode } from "react";

export type SettingsPageId = "llm" | "voice" | "persona" | "avatar" | "pet-ui" | "screen-peek" | "resources" | "learning" | "data";

export const settingsPageGroups: {
  id: string;
  label: string;
  items: { id: SettingsPageId; label: string; title: string; description: string }[];
}[] = [
  {
    id: "core", label: "核心配置", items: [
      { id: "llm", label: "对话模型", title: "对话模型（LLM）", description: "负责理解你说的话，并生成桌宠的回复。" },
      { id: "voice", label: "语音与配音", title: "语音与配音", description: "语音合成把桌宠的回复读出来，语音识别把录音变成文字。" },
    ],
  },
  {
    id: "pet", label: "桌宠与交互", items: [
      { id: "persona", label: "角色设定", title: "角色设定", description: "自定义桌宠的名字、日语假名读音、自称与说话性格。" },
      { id: "avatar", label: "桌宠形象", title: "桌宠形象", description: "切换立绘或 Live2D 动态形象，并调整动画帧率。" },
      { id: "pet-ui", label: "外观与交互", title: "外观与交互", description: "陪伴模式、对话气泡外观、桌宠菜单与全局快捷键。" },
      { id: "screen-peek", label: "看一眼屏幕", title: "看一眼屏幕", description: "让桌宠定时看看你的屏幕，陪你一起吐槽或学习。" },
    ],
  },
  {
    id: "data", label: "资源与数据", items: [
      { id: "resources", label: "资源与网络", title: "资源与网络", description: "下载与管理语音模型、配音引擎、词典等本地资源。" },
      { id: "learning", label: "学习与记忆", title: "学习与记忆", description: "查看词本与句型进度，管理长期记忆与人格画像。" },
      { id: "data", label: "数据与日志", title: "数据与日志", description: "旧版数据导入、备份与维护，以及最近运行日志。" },
    ],
  },
];

export const settingsPages = settingsPageGroups.flatMap(({ items }) => items);

export type NavigateOptions = {
  /** Element to focus after the target is revealed; defaults to the target itself when focusable. */
  focus?: HTMLElement | null;
};
export type SettingsNavigate = (targetId: string, options?: NavigateOptions) => void;

const SettingsNavContext = createContext<SettingsNavigate>((targetId) => {
  document.getElementById(targetId)?.scrollIntoView({ behavior: "smooth", block: "start" });
});

export const SettingsNavProvider = SettingsNavContext.Provider;

/** Switches to the page/sub-tab that owns `targetId`, then scrolls to, focuses and briefly highlights it. */
export function useSettingsNav() {
  return useContext(SettingsNavContext);
}

/** Maps a missing-resource error/notice to the most specific Resource Center anchor ID. */
export function resourceTargetForMessage(message: string, fallback = "resources"): string {
  const lower = message.toLowerCase();
  if (lower.includes("open jtalk") || lower.includes("openjtalk")) return "open-jtalk-dict";
  if (lower.includes("sherpa")) return "sherpa-onnx-win-x64";
  if (lower.includes("silero")) return "silero-vad";
  if (lower.includes("aivis")) return "aivis-resources";
  if (lower.includes("whisper") || lower.includes("reazon") || lower.includes("唤醒")) return "resources-asr";
  if (lower.includes("voicevox") || lower.includes("语音包") || lower.includes("vvm")) return "resources-tts";
  if (lower.includes("lindera") || lower.includes("词典")) return "resources-dictionary";
  return fallback;
}

const focusableSelector = "[tabindex], a[href], button, input, select, textarea, summary";

export function revealTarget(element: HTMLElement, focus?: HTMLElement | null) {
  for (let details = element.closest("details"); details; details = details.parentElement?.closest("details") ?? null) {
    details.open = true;
  }
  element.scrollIntoView({ behavior: "smooth", block: "start" });
  const focusTarget = focus ?? (element.matches(focusableSelector) ? element : null);
  focusTarget?.focus({ preventScroll: true });
  element.animate([
    { boxShadow: "0 0 0 2px #0f766e", backgroundColor: "#f0fdfa", offset: 0 },
    { boxShadow: "0 0 0 2px #0f766e", backgroundColor: "#f0fdfa", offset: 0.7 },
    { boxShadow: "0 0 0 0 transparent", offset: 1 },
  ], { duration: 2000 });
}

export const navItemFocus = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-700";

export function SubTabs<T extends string>({ label, tabs, value, onChange }: {
  label: string;
  tabs: readonly { id: T; label: string; badge?: ReactNode }[];
  value: T;
  onChange: (tab: T) => void;
}) {
  return <div role="group" aria-label={label}
    className="flex w-fit max-w-full flex-wrap gap-1 rounded-lg border border-slate-200 bg-white p-1 text-sm">
    {tabs.map(({ id, label: tabLabel, badge }) => (
      <button key={id} type="button" aria-pressed={value === id} onClick={() => onChange(id)}
        className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-slate-700 hover:bg-slate-100 aria-pressed:bg-teal-800 aria-pressed:text-white aria-pressed:hover:bg-teal-800 ${navItemFocus}`}>
        {tabLabel}{badge}
      </button>
    ))}
  </div>;
}

export function PageHeader({ title, description }: { title: string; description: string }) {
  return <header className="mb-5">
    <h2 className="text-lg font-semibold text-slate-900">{title}</h2>
    <p className="mt-0.5 text-sm text-slate-600">{description}</p>
  </header>;
}
