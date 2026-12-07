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
