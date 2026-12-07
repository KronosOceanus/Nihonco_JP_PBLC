import type { ReactNode } from "react";
import { navItemFocus, settingsPageGroups, type SettingsPageId } from "./settingsNav";

const hideButton = `rounded-lg border border-slate-300 bg-white px-3 py-1.5 text-sm text-slate-800 hover:border-slate-400 cursor-pointer ${navItemFocus}`;

export function SettingsSidebar({ page, onSelect, onHide, darkMode, onToggleDarkMode, badges, summary }: {
  page: SettingsPageId;
  onSelect: (page: SettingsPageId) => void;
  onHide: () => void;
  darkMode: boolean;
  onToggleDarkMode: () => void;
  badges: Partial<Record<SettingsPageId, ReactNode>>;
  summary?: ReactNode;
}) {
  return <aside className="flex shrink-0 flex-col border-b border-slate-200 bg-[#efece6] md:w-[212px] md:border-b-0 md:border-r">
    <div className="flex items-center justify-between gap-2 px-4 pt-3 pb-2 md:block md:px-5 md:pt-6 md:pb-4">
      <h1 className="text-lg font-bold text-slate-900">Nihonco 设置</h1>
      <div className="flex items-center gap-1.5 md:hidden">
        <button type="button" className={hideButton} aria-pressed={darkMode} onClick={onToggleDarkMode}>
          {darkMode ? "☀ 日间" : "🌙 黑夜"}
        </button>
        <button type="button" className={hideButton} onClick={onHide}>隐藏设置</button>
      </div>
    </div>
    <nav aria-label="设置分类" className="px-3 pb-3 md:min-h-0 md:flex-1 md:overflow-y-auto">
      <div className="flex flex-wrap gap-1 md:block md:space-y-5">
        {settingsPageGroups.map((group) => (
          <div key={group.id} role="group" aria-labelledby={`settings-nav-${group.id}`} className="contents md:block">
            <p id={`settings-nav-${group.id}`} className="sr-only md:not-sr-only md:mb-1.5 md:block md:px-2 md:text-xs md:font-medium md:tracking-wide md:text-slate-500">
              {group.label}
            </p>
            <ul className="contents md:block md:space-y-0.5">
              {group.items.map((item) => (
                <li key={item.id} className="contents md:block">
                  <button type="button" aria-current={page === item.id ? "page" : undefined} onClick={() => onSelect(item.id)}
                    className={`flex items-center justify-between gap-2 whitespace-nowrap rounded-lg px-3 py-1.5 text-left text-sm text-slate-700 hover:bg-white/80 aria-[current=page]:bg-teal-800 aria-[current=page]:font-medium aria-[current=page]:text-white md:w-full ${navItemFocus}`}>
                    <span>{item.label}</span>
                    {badges[item.id]}
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ))}
      </div>
    </nav>
    <div className="hidden space-y-2.5 border-t border-slate-300/70 px-4 py-4 md:block">
      {summary}
      <button type="button" className={`${hideButton} flex w-full items-center justify-center gap-1.5`}
        aria-pressed={darkMode} onClick={onToggleDarkMode}
        title="一键切换设置窗口、对话气泡、学习卡与桌宠底部菜单的黑夜模式">
        <span>{darkMode ? "☀ 切换日间模式" : "🌙 切换黑夜模式"}</span>
      </button>
      <button type="button" className={`${hideButton} w-full`} onClick={onHide}>隐藏设置</button>
    </div>
  </aside>;
}
