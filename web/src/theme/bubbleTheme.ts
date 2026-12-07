import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import {
  commands, type BubbleConfig_Serialize, type BubbleTextContrast, type BubbleThemePreset,
  type CardBackgroundSlot_Serialize, type ManagedBubbleBackground,
} from "../bindings";

export type BubbleTheme = Pick<BubbleConfig_Serialize,
  "themePreset" | "textContrast" | "customBgColor" | "customJpColor" | "customExampleColor" | "customZhColor">;

type TextColors = { jp: string; example: string; zh: string };
type Palette = { surface: string; border: string; text: Record<BubbleTextContrast, TextColors> };

const palettes = {
  warmPaper: {
    surface: "#fff9ef", border: "#a68079",
    text: {
      soft: { jp: "#57434a", example: "#675555", zh: "#756360" },
      standard: { jp: "#35263a", example: "#35263a", zh: "#65535c" },
      high: { jp: "#211324", example: "#302133", zh: "#42313a" },
    },
  },
  snowWhite: {
    surface: "#ffffff", border: "#a1aab5",
    text: {
      soft: { jp: "#465260", example: "#505e70", zh: "#5f6b78" },
      standard: { jp: "#202b39", example: "#38475a", zh: "#4b5969" },
      high: { jp: "#101720", example: "#1d2837", zh: "#2e3b4b" },
    },
  },
  matchaPaper: {
    surface: "#edf4df", border: "#87976e",
    text: {
      soft: { jp: "#465539", example: "#526240", zh: "#5f6a51" },
      standard: { jp: "#293923", example: "#3a4e32", zh: "#4c5a43" },
      high: { jp: "#192514", example: "#263821", zh: "#35452b" },
    },
  },
  nightInk: {
    surface: "#242531", border: "#74758c",
    text: {
      soft: { jp: "#d2d1e1", example: "#c0bed5", zh: "#aba9c1" },
      standard: { jp: "#edeaf7", example: "#d5d2eb", zh: "#c2bed7" },
      high: { jp: "#ffffff", example: "#eee9ff", zh: "#ded9f2" },
    },
  },
} satisfies Record<Exclude<BubbleThemePreset, "custom">, Palette>;

export function effectiveBubbleTheme(bubble: Partial<BubbleTheme>, darkMode = false): Partial<BubbleTheme> {
  if (!darkMode) return bubble;
  return { ...bubble, themePreset: "nightInk" };
}

export function resolveBubbleThemeVars(bubble: Partial<BubbleTheme>, darkMode = false) {
  const effective = effectiveBubbleTheme(bubble, darkMode);
  const preset = effective.themePreset ?? "warmPaper";
  const custom = preset === "custom" ? effective : undefined;
  const palette = palettes[preset === "custom" ? "warmPaper" : preset];
  const { jp, example, zh } = palette.text[effective.textContrast ?? "standard"];
  return {
    "--bubble-surface": custom?.customBgColor ?? palette.surface,
    "--bubble-ink": custom?.customJpColor ?? jp,
    "--bubble-example": custom?.customExampleColor ?? example,
    "--bubble-muted": custom?.customZhColor ?? zh,
    "--bubble-border": palette.border,
  };
}

type Tone = "light" | "dark";

const toneOf: Record<Exclude<BubbleThemePreset, "custom">, Tone> = {
  warmPaper: "light", snowWhite: "light", matchaPaper: "light", nightInk: "dark",
};

const accentOf: Record<Exclude<BubbleThemePreset, "custom">, string> = {
  warmPaper: "#2f7a72", snowWhite: "#3b74b8", matchaPaper: "#4e7f37", nightInk: "#8fd5cb",
};

const shadowOf: Record<Exclude<BubbleThemePreset, "custom">, string> = {
  warmPaper: "rgba(92, 58, 48, 0.16)", snowWhite: "rgba(32, 43, 57, 0.14)",
  matchaPaper: "rgba(41, 57, 35, 0.16)", nightInk: "rgba(0, 0, 0, 0.45)",
};

const semanticTones: Record<Tone, Record<string, string>> = {
  light: {
    read: "#2b8fa3", "read-ink": "#1d6475",
    write: "#5965cc", "write-ink": "#3b4596",
    listen: "#d9822b", "listen-ink": "#8f4f0f",
    speak: "#e06a5e", "speak-ink": "#a83d34",
    pattern: "#8a63c4", "pattern-ink": "#613f96",
    ok: "#3f9b62", "ok-ink": "#24683f",
    bad: "#d0546a", "bad-ink": "#9b2c41",
    warn: "#c49a22", "warn-ink": "#6f5a0e",
    info: "#4a86c8", "info-ink": "#2b5c94",
  },
  dark: {
    read: "#5cc4d6", "read-ink": "#8fdbe8",
    write: "#8f9cf5", "write-ink": "#b8c0ff",
    listen: "#f0a85a", "listen-ink": "#f7c991",
    speak: "#f28d82", "speak-ink": "#ffb4ab",
    pattern: "#b494f0", "pattern-ink": "#d2bcff",
    ok: "#6cc98c", "ok-ink": "#9fe3b4",
    bad: "#f07f93", "bad-ink": "#ffb4c1",
    warn: "#d9bb5c", "warn-ink": "#eed78f",
    info: "#7fb0eb", "info-ink": "#b0d0f7",
  },
};

const toneMetrics: Record<Tone, { mix: string; edge: string; highlight: string }> = {
  light: { mix: "11%", edge: "40%", highlight: "rgba(255, 255, 255, 0.72)" },
  dark: { mix: "18%", edge: "48%", highlight: "rgba(255, 255, 255, 0.06)" },
};

const inkPull: Record<BubbleTextContrast, string> = { soft: "0%", standard: "0%", high: "35%" };

/** 仅支持 #rgb / #rrggbb；无法解析时按亮色处理 */
function isDarkColor(color?: string | null): boolean {
  const match = color?.trim().match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (!match) return false;
  const hex = match[1].length === 3 ? [...match[1]].map((c) => c + c).join("") : match[1];
  const [r, g, b] = [0, 2, 4].map((i) => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255;
    return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.18;
}

export function resolveBubbleToneVars(bubble: Partial<BubbleTheme>, darkMode = false): Record<string, string> {
  const effective = effectiveBubbleTheme(bubble, darkMode);
  const preset = effective.themePreset ?? "warmPaper";
  const isCustom = preset === "custom";
  const tone: Tone = isCustom ? (isDarkColor(effective.customBgColor) ? "dark" : "light") : toneOf[preset];
  const base = isCustom ? (tone === "dark" ? "nightInk" : "warmPaper") : preset;
  const surface = effective.customBgColor ?? palettes.warmPaper.surface;
  const ink = effective.customJpColor ?? palettes.warmPaper.text[effective.textContrast ?? "standard"].jp;
  const vars: Record<string, string> = {
    "--bubble-edge": isCustom ? `color-mix(in srgb, ${ink} 30%, ${surface})` : palettes[base].border,
    "--bubble-accent": accentOf[base],
    "--bubble-shadow": shadowOf[base],
    "--bubble-highlight": toneMetrics[tone].highlight,
    "--bubble-tone-mix": toneMetrics[tone].mix,
    "--bubble-edge-mix": toneMetrics[tone].edge,
    "--bubble-ink-pull": inkPull[effective.textContrast ?? "standard"],
    "--bubble-scheme": tone,
  };
  for (const [key, value] of Object.entries(semanticTones[tone])) vars[`--tone-${key}`] = value;
  return vars;
}

export type BackgroundMode = "chat" | "vocab" | "pattern";
export const backgroundSlots = { chat: "chatBackground", vocab: "vocabBackground", pattern: "patternBackground" } as const;
export type BackgroundSlotKey = (typeof backgroundSlots)[BackgroundMode] | "sharedBackground";
export type BackgroundSettings = Pick<BubbleConfig_Serialize,
  BackgroundSlotKey | "shareBackgroundImage" | "frostedGlassEnabled" | "frostedGlassBlurPx" | "systemAcrylicEnabled">;
export type CardBackdrop = {
  url: string | null;
  focusX: number;
  focusY: number;
  scrimOpacity: number;
  glassEnabled: boolean;
  blurPx: number;
};
export const emptyBackgroundSlot = {
  imageId: null, focusX: 50, focusY: 50, scrimOpacity: 0.45,
} satisfies CardBackgroundSlot_Serialize;

export function resolveCardBackdrop(
  bubble: Partial<BackgroundSettings>, mode: BackgroundMode, assets: readonly ManagedBubbleBackground[], darkMode = false,
): CardBackdrop {
  const key = (bubble.shareBackgroundImage ?? true) ? "sharedBackground" : backgroundSlots[mode];
  const slot = bubble[key] ?? emptyBackgroundSlot;
  const asset = assets.find(({ id }) => id === slot.imageId);
  const glassEnabled = bubble.frostedGlassEnabled ?? true;
  const baseScrim = slot.scrimOpacity ?? emptyBackgroundSlot.scrimOpacity;
  // Plan A: in dark mode with a custom background image, apply a sleek dark scrim floor for guaranteed readability.
  const scrimOpacity = darkMode && asset ? Math.max(baseScrim, 0.56) : baseScrim;
  return {
    url: asset ? convertFileSrc(asset.path) : null,
    focusX: slot.focusX ?? emptyBackgroundSlot.focusX,
    focusY: slot.focusY ?? emptyBackgroundSlot.focusY,
    scrimOpacity,
    glassEnabled,
    blurPx: glassEnabled ? bubble.frostedGlassBlurPx ?? 8 : 0,
  };
}

export function cardBackdropVars(backdrop: CardBackdrop): CSSProperties {
  return {
    "--bubble-bg-position": `${backdrop.focusX}% ${backdrop.focusY}%`,
    "--bubble-bg-scrim": `${backdrop.scrimOpacity * 100}%`,
    "--bubble-bg-blur": `${backdrop.blurPx}px`,
    "--bubble-bg-scale": backdrop.blurPx > 0 ? 1.06 : 1,
    "--study-glass-blur": `${backdrop.blurPx}px`,
  } as CSSProperties;
}

export function useBubbleBackgroundLibrary() {
  const [assets, setAssets] = useState<ManagedBubbleBackground[]>([]);
  const [failure, setFailure] = useState<unknown>(null);
  const revision = useRef(0);
  const refresh = useCallback(async () => {
    const request = ++revision.current;
    try {
      const items = await commands.listBubbleBackgrounds();
      if (request === revision.current) {
        setAssets(items);
        setFailure(null);
      }
    } catch (error) {
      if (request === revision.current) setFailure(error);
    }
  }, []);
  useEffect(() => {
    let active = true;
    const subscription = listen("bubble-background-library-updated", () => {
      if (active) void refresh();
    });
    void subscription.then(() => { if (active) void refresh(); }, () => { if (active) void refresh(); });
    return () => {
      active = false;
      revision.current++;
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, [refresh]);
  return { assets, failure, refresh };
}
