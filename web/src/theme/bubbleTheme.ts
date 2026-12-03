import type { BubbleConfig_Serialize, BubbleTextContrast, BubbleThemePreset } from "../bindings";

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

export function resolveBubbleThemeVars(bubble: Partial<BubbleTheme>) {
  const preset = bubble.themePreset ?? "warmPaper";
  const custom = preset === "custom" ? bubble : undefined;
  const palette = palettes[preset === "custom" ? "warmPaper" : preset];
  const { jp, example, zh } = palette.text[bubble.textContrast ?? "standard"];
  return {
    "--bubble-surface": custom?.customBgColor ?? palette.surface,
    "--bubble-ink": custom?.customJpColor ?? jp,
    "--bubble-example": custom?.customExampleColor ?? example,
    "--bubble-muted": custom?.customZhColor ?? zh,
    "--bubble-border": palette.border,
  };
}
