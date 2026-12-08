import { emitTo } from "@tauri-apps/api/event";
import { useEffect } from "react";

declare global {
  interface Window {
    __nihoncoSettingsTheme?: { dark: boolean; revision: number };
    __nihoncoApplySettingsTheme?: () => void;
  }
}

export function initSettingsWindowTheme() {
  const theme = window.__nihoncoSettingsTheme;
  if (!theme) return;
  document.title = "Nihonco Settings";
  document.documentElement.dataset.settingsTheme = theme.dark ? "dark" : "light";
}

export function SettingsWindowReady() {
  useEffect(() => {
    let active = true;
    const applyTheme = () => {
      const theme = window.__nihoncoSettingsTheme;
      if (!theme) return;
      initSettingsWindowTheme();
      // Acknowledge after the settings effects attach their section listener. A
      // microtask also lets StrictMode finish remounting without waiting for a
      // paint that a hidden WebView might throttle.
      queueMicrotask(() => {
        if (!active || window.__nihoncoSettingsTheme !== theme) return;
        void emitTo("settings", "settings-window-ready", theme.revision).catch(console.error);
      });
    };
    window.__nihoncoApplySettingsTheme = applyTheme;
    applyTheme();
    return () => {
      active = false;
      delete window.__nihoncoApplySettingsTheme;
    };
  }, []);
  return null;
}
