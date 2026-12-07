import type { BubbleFontSizeMode, CorrectionCard, RubySpan, ScreenVocabPick } from "../../bindings";
import type { BackgroundMode, BubbleTheme, CardBackdrop } from "../../theme/bubbleTheme";

export const BUBBLE_CONTENT_EVENT = "bubble-content";
export const BUBBLE_PREVIEW_EVENT = "bubble-preview";
export const BUBBLE_READY_EVENT = "bubble-ready";
export const BUBBLE_CLOSED_EVENT = "bubble-closed";
export const BUBBLE_SPEAK_EVENT = "bubble-speak";
export const BUBBLE_REPLAY_EVENT = "bubble-replay";
export const BUBBLE_INTERACTION_EVENT = "bubble-interaction";
export const BUBBLE_FONT_SIZE_SYNCED_EVENT = "bubble-font-size-synced";
export const BUBBLE_FURIGANA_SYNC_EVENT = "bubble-furigana-changed";

export const BUBBLE_LANG_MODE_STORAGE_KEY = "nihonco.bubble.langMode";
export const BUBBLE_FURIGANA_STORAGE_KEY = "nihonco.bubble.furigana";
export const BUBBLE_CLEAN_MODE_STORAGE_KEY = "nihonco.bubble.cleanMode";
export type BubbleLangMode = "both" | "jp" | "zh";

export function readStoredBubbleLangMode(): BubbleLangMode {
  try {
    const raw = window.localStorage.getItem(BUBBLE_LANG_MODE_STORAGE_KEY);
    if (raw === "jp" || raw === "zh" || raw === "both") return raw;
  } catch { /* ignore storage restrictions */ }
  return "both";
}

export function readStoredBubbleFurigana(): boolean {
  try {
    return window.localStorage.getItem(BUBBLE_FURIGANA_STORAGE_KEY) !== "false";
  } catch {
    return true;
  }
}

export function readStoredBubbleCleanMode(): boolean {
  try {
    return window.localStorage.getItem(BUBBLE_CLEAN_MODE_STORAGE_KEY) === "true";
  } catch {
    return false;
  }
}

export type BubbleInteractionPayload = { active: boolean; generation: string };

export type BubbleContentPayload = {
  generation?: string;
  kind: "empty" | "status" | "chat" | "screenPeek" | "touch";
  isStartupGreeting?: boolean;
  statusText?: string;
  isError?: boolean;
  replyJp?: string;
  replyZh?: string;
  ruby?: RubySpan[];
  echoJp?: string | null;
  echoRuby?: RubySpan[];
  explanationZh?: string | null;
  correction?: CorrectionCard | null;
  showCorrection?: boolean;
  vocabPicks?: ScreenVocabPick[];
  badge?: string;
  canReplay?: boolean;
  replaying?: boolean;
};

export type BubblePreviewPayload = { sentAt: number } & (
  | { active: false }
  | ({
      active: true;
      opacity: number;
      fontSizePx: number;
      fontSizeMode: BubbleFontSizeMode;
      allowTextSelect: boolean;
      backdrops: Record<BackgroundMode, CardBackdrop>;
    } & Partial<BubbleTheme>));
