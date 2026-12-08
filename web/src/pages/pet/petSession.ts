import { AvatarAudioPlayer } from "../../avatar/audio_player";
import type { AvatarController, AvatarReactionKind } from "../../avatar/controller";
import {
  commands, type AppConfig_Serialize, type AppMode, type MicStatusDto, type PetUiConfig_Serialize, type PetMenuConfig_Serialize,
} from "../../bindings";
import { ChatGeneration, MicCommandQueue } from "./chatGeneration";
import type { StudyVoiceMode } from "./DailyStudy";

export type Stage = "idle" | "starting" | "recording" | "processing" | "playing";
export type ContinuousPhase = "preparing" | "listening" | "speaking" | "recognizing" | "thinking" | "playing" | "cooldown" | "idle";
export type ChatMode = Extract<AppMode, "chat" | "explain">;
export type SpeechMode = AppMode | "screenPeek";

export interface Turn {
  stage: Exclude<Stage, "idle">;
  mode: SpeechMode;
  requestedEnd: "submit" | "cancel" | null;
  generation?: string;
  micStart?: Promise<MicStatusDto>;
  studyVoiceMode?: StudyVoiceMode;
  studyResolve?: (text: string | null) => void;
  studyReject?: (error: unknown) => void;
  touchReplay?: boolean;
  chatPending?: boolean;
  continuous?: boolean;
  continuousTurn?: { sessionGen: number; utteranceId: number; release: () => void };
  expressionRevision?: number;
}

interface AvatarHit {
  avatar: AvatarController;
  x: number;
  y: number;
  width: number;
  height: number;
  ratio: number;
  offsetY: number;
  at: number;
  hit: boolean;
}

export interface Session {
  alive: boolean;
  avatar: AvatarController;
  player: AvatarAudioPlayer;
  config: AppConfig_Serialize | null;
  offsetY: number;
  zoomScale: number;
  offsetSaving: boolean;
  bubbleDraft: { offsetY?: number; scale?: number };
  uiWrites: Promise<void>;
  lastActivity: number;
  expressionRevision: number;
  expressionResetTimer?: number;
  avatarHit?: AvatarHit;
  clearing: boolean;
  generation: ChatGeneration;
  pendingRecord?: { end: "submit" | "cancel" | null; shortcut: boolean; studyResolve?: (text: string | null) => void };
  turn: Turn | null;
  startupGreeting?: { wav?: string };
}

export interface RecordGesture {
  pointerId: number;
  startedAt: number;
  startedTurn: boolean;
}

export interface AvatarGesture {
  pointerId: number;
  button: 0 | 2;
  x: number;
  y: number;
  ratio: number;
  startOffset: number;
  viewportHeight: number;
  dragging: boolean;
}

export interface TouchReaction {
  kind: AvatarReactionKind;
  jp: string;
  zh: string;
  expression: string;
}

export type VoiceResource = "whisperModel" | "voicevoxVvm";

export class MissingVoiceModel extends Error {
  constructor(readonly kind: VoiceResource) {
    super(kind === "whisperModel" ? "请先安装本地语音识别模型。" : "请先安装本地配音模型。");
  }
}

type PetLayoutPatch = Partial<Pick<PetUiConfig_Serialize, "studyCardOffsetY" | "studyCardWidth" | "studyCardHeight">> & {
  menu?: Partial<PetMenuConfig_Serialize>;
};

export function writePetUi(runtime: Session, patch: PetLayoutPatch | ((ui: PetUiConfig_Serialize) => PetLayoutPatch)) {
  const write = runtime.uiWrites.then(async () => {
    const edits = typeof patch === "function" ? patch((await commands.getConfig()).petUi) : patch;
    return commands.patchPetUi(edits, null);
  });
  runtime.uiWrites = write.then(() => undefined, () => undefined);
  return write;
}

// Mic IPC has one native recorder. Drain an old cancel/stop before a new start.
export const micCommands = new MicCommandQueue();
export function wakeAvatar(runtime: Session) {
  runtime.lastActivity = performance.now();
  runtime.avatar.setActive?.(true);
}

export function cancelExpressionReset(runtime: Session): number {
  clearTimeout(runtime.expressionResetTimer);
  runtime.expressionResetTimer = undefined;
  return ++runtime.expressionRevision;
}

export function setPetExpression(runtime: Session, expression: string): number {
  const revision = cancelExpressionReset(runtime);
  runtime.avatar.setExpression(expression);
  return revision;
}

const EXPRESSION_HOLD_MS = 2750;

export function holdPetExpression(runtime: Session, revision: number | undefined) {
  if (!runtime.alive || revision !== runtime.expressionRevision) return;
  runtime.expressionResetTimer = window.setTimeout(() => {
    wakeAvatar(runtime);
    setPetExpression(runtime, "neutral");
  }, EXPRESSION_HOLD_MS);
}


export function isCurrent(runtime: Session, turn: Turn) {
  return runtime.alive && runtime.turn === turn;
}
