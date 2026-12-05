import { emitTo, listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type FormEvent, type PointerEvent, type ReactNode } from "react";
import { AvatarAudioPlayer, speechRuby, splitSpeech } from "../../avatar/audio_player";
import type { AvatarController, AvatarFrameRates, AvatarReactionKind } from "../../avatar/controller";
import { Live2dAvatar } from "../../avatar/live2d";
import { FallbackSpriteAvatar } from "../../avatar/sprite";
import {
  commands,
  type AivisStatus_Serialize,
  type AppConfig_Serialize,
  type AppMode,
  type AsrStudyMode,
  type ChatTurnResponse_Serialize,
  type MicStatusDto,
  type PetUiConfig_Serialize,
  type RubySpan,
  type ScenePresetDto,
  type ScreenPeekResponse,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { resolveBubbleThemeVars } from "../../theme/bubbleTheme";
import {
  BUBBLE_CLOSED_EVENT,
  BUBBLE_CONTENT_EVENT,
  BUBBLE_INTERACTION_EVENT,
  BUBBLE_READY_EVENT,
  BUBBLE_REPLAY_EVENT,
  BUBBLE_SPEAK_EVENT,
  type BubbleContentPayload,
  type BubbleInteractionPayload,
} from "../bubble/bubbleProtocol";
import { CHAT_CLEARED_EVENT, ChatGeneration, MicCommandQueue } from "./chatGeneration";
import { clamp, computeBalancedMenuRows } from "./dialogLayout";
import { DailyStudyCard, useDailyStudy, type StudySpeechOptions, type StudyVoiceMode } from "./DailyStudy";

type Stage = "idle" | "starting" | "recording" | "processing" | "playing";
type ChatMode = Extract<AppMode, "chat" | "explain">;
type SpeechMode = AppMode | "screenPeek";

interface Turn {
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

interface Session {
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
  pendingRecord?: { end: "submit" | "cancel" | null; shortcut: boolean };
  turn: Turn | null;
  startupGreeting?: { wav?: string };
}

interface RecordGesture {
  pointerId: number;
  startedAt: number;
  startedTurn: boolean;
}

interface AvatarGesture {
  pointerId: number;
  button: 0 | 2;
  x: number;
  y: number;
  ratio: number;
  startOffset: number;
  viewportHeight: number;
  dragging: boolean;
}

const HOLD_MS = 240;
const DRAG_DISTANCE = 4;
const HIT_INTERVAL_MS = 40;
const IDLE_AFTER_MS = 1500;
const EXPRESSION_HOLD_MS = 2750;
const MIDDLE_CLICK_COOLDOWN_MS = 350;
const MIC_START_TIMEOUT_MS = 12_000;
const TRANSCRIBE_TIMEOUT_MS = 45_000;
const HEADPAT_GESTURE_COOLDOWN_MS = 1200;
const AUTO_PEEK_QUIET_MS = 15_000;
const POKE_WINDOW_MS = 2500;
const POKE_ANNOYED_COUNT = 4;

interface TouchReaction {
  kind: AvatarReactionKind;
  jp: string;
  zh: string;
  expression: string;
}

const touchReactionPools: Record<AvatarReactionKind, readonly Omit<TouchReaction, "kind">[]> = {
  headpat: [
    { jp: "えへへ、なでなで気持ちいい〜", zh: "嘿嘿，摸头好舒服呀～", expression: "happy" },
    { jp: "むぅ…もうちょっと撫でてくれてもいいよ？", zh: "唔…再多摸一会儿也可以哦？", expression: "shy" },
    { jp: "わっ、頭なでられると落ち着くなぁ…", zh: "哇，被摸头感觉好安心呀…", expression: "happy" },
  ],
  tapHead: [
    { jp: "わっ、びっくりした〜！", zh: "哇，吓我一跳～！", expression: "happy" },
    { jp: "ん？どうしたの？", zh: "嗯？怎么啦？", expression: "happy" },
    { jp: "えへへ、呼んだ？", zh: "嘿嘿，叫我吗？", expression: "happy" },
  ],
  tapFace: [
    { jp: "ほっぺつんつんしないでよ〜", zh: "别老戳人家脸颊啦～", expression: "shy" },
    { jp: "ちょっと、くすぐったいってば！", zh: "喂，很痒的啦！", expression: "shy" },
  ],
  tapBody: [
    { jp: "はーい、何か用？", zh: "在呢，有什么事吗？", expression: "happy" },
    { jp: "なになに、一緒に話そっか！", zh: "怎么啦怎么啦，一起聊聊天吧！", expression: "happy" },
  ],
  pokeAnnoyed: [
    { jp: "もう！そんなにつつかないでよ〜！", zh: "真是的！不要一直戳啦～！", expression: "annoyed" },
    { jp: "こらっ、くすぐったいってば〜！", zh: "喂！说了很痒的啦～！", expression: "annoyed" },
  ],
};

function voiceSignature(config: AppConfig_Serialize | null) {
  if (!config) return "";
  const { tts, llm } = config;
  return JSON.stringify([
    tts.mode,
    tts.speakerId,
    tts.vvmFile,
    tts.externalUrl,
    tts.cloudBaseUrl?.trim() || llm.baseUrl,
    tts.cloudModel,
    tts.cloudVoice,
    tts.speedScale,
    tts.pitchScale,
    tts.cloudPitchScale,
    tts.intonationScale,
    tts.volumeScale,
    tts.autoEmotionStyle,
    tts.voiceRules,
  ]);
}

function sameVoice(previous: AppConfig_Serialize, current: AppConfig_Serialize) {
  return voiceSignature(previous) === voiceSignature(current) &&
    (previous.tts.cloudApiKey?.trim() || previous.llm.apiKey) ===
    (current.tts.cloudApiKey?.trim() || current.llm.apiKey);
}

function effectiveChatMode(mode: ChatMode, companionMode: AppConfig_Serialize["companionMode"] | undefined): ChatMode {
  if (companionMode === "chatOnly") return "chat";
  if (companionMode === "studyOnly") return "explain";
  return mode;
}

function bubbleAudioKey(config: AppConfig_Serialize | null, source: SpeechMode, text: string) {
  return JSON.stringify([voiceSignature(config), source, text]);
}

function pickTouchReaction(kind: AvatarReactionKind): TouchReaction {
  const pool = touchReactionPools[kind];
  const item = pool[Math.floor(Math.random() * pool.length)];
  return { kind, ...item };
}

function withTimeout<T>(promise: Promise<T>, ms: number, message: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const id = window.setTimeout(() => reject(new Error(message)), ms);
    promise.then(
      (value) => { window.clearTimeout(id); resolve(value); },
      (error) => { window.clearTimeout(id); reject(error); },
    );
  });
}
const greetings = [
  [["おはようございます！", "早上好！"], ["おはよう！ 今日もよろしくね。", "早呀！今天也请多关照。"]],
  [["こんにちは〜", "你好呀～"], ["こんにちは！ 今日もよろしくね。", "你好！今天也请多关照。"]],
  [["こんばんは！今日もお疲れさま〜", "晚上好！今天也辛苦啦～"], ["こんばんは〜。お疲れさまです！", "晚上好～辛苦了！"]],
] as const;
type VoiceResource = "whisperModel" | "voicevoxVvm";

class MissingVoiceModel extends Error {
  constructor(readonly kind: VoiceResource) {
    super(kind === "whisperModel" ? "请先安装本地语音识别模型。" : "请先安装本地配音模型。");
  }
}

// A fallback can also indicate a runtime failure. Confirm installation before offering a download.
async function reportUnavailableVoice(kind: VoiceResource): Promise<never> {
  const models = (await commands.listAssetManifest()).filter((item) => item.kind === kind);
  if (models.length && models.every((item) => item.status === "notInstalled")) throw new MissingVoiceModel(kind);
  throw new Error(kind === "whisperModel" ? "语音识别暂时不可用，请检查语音设置。" : "本地配音暂时不可用，请检查语音设置。");
}

function isTtsStarting(error: unknown): boolean {
  return typeof error === "object" && error !== null && "code" in error && error.code === "TTS_STARTING";
}

function isAivisConnectionError(message: string): boolean {
  return message.includes("POST /audio_query failed");
}

function isManagedAivisTts(tts: AppConfig_Serialize["tts"]): boolean {
  if (tts.mode !== "externalHttp") return false;
  const raw = tts.externalUrl?.trim();
  if (!raw) return false;
  try {
    const parsed = new URL(raw);
    const port = parsed.port ? Number(parsed.port) : (parsed.protocol === "https:" ? 443 : 80);
    return parsed.protocol === "http:"
      && (parsed.hostname === "127.0.0.1" || parsed.hostname === "localhost")
      && port === tts.aivis.port;
  } catch {
    return false;
  }
}

async function synthesizeSpeech(runtime: Session, request: Parameters<typeof commands.synthesizeTts>[0]) {
  const speech = await commands.synthesizeTts(request);
  if (runtime.config?.tts.mode === "voicevoxBuiltin" && speech.engineId === "mock-tts") {
    await reportUnavailableVoice("voicevoxVvm");
  }
  return speech.wavBase64;
}

const stageLabels: Record<Stage, string> = {
  idle: "语音输入",
  starting: "准备麦克风…",
  recording: "结束输入",
  processing: "思考中…",
  playing: "打断并输入",
};

function writePetUi(runtime: Session, update: (ui: PetUiConfig_Serialize) => PetUiConfig_Serialize) {
  const write = runtime.uiWrites.then(async () => {
    const latest = await commands.getConfig();
    return commands.updateConfig({ ...latest, petUi: update(latest.petUi) }, "petUi");
  });
  runtime.uiWrites = write.then(() => undefined, () => undefined);
  return write;
}

// Mic IPC has one native recorder. Drain an old cancel/stop before a new start.
const micCommands = new MicCommandQueue();

function pickGreeting() {
  const hour = new Date().getHours();
  const options = hour >= 5 && hour < 11 ? greetings[0] :
    hour >= 11 && hour < 18 ? greetings[1] : greetings[2];
  return options[Math.floor(Math.random() * options.length)];
}

function hitAvatar(runtime: Session, viewport: HTMLElement, x: number, y: number, immediate = false) {
  const previous = runtime.avatarHit;
  const width = viewport.clientWidth;
  const height = viewport.clientHeight;
  const ratio = window.devicePixelRatio;
  const at = performance.now();
  if (previous?.avatar === runtime.avatar && previous.width === width &&
      previous.height === height && previous.ratio === ratio && previous.offsetY === runtime.offsetY) {
    if (Math.hypot(x - previous.x, y - previous.y) < 1) return previous.hit;
    if (!immediate && at - previous.at < HIT_INTERVAL_MS) return previous.hit;
  }
  const hit = runtime.avatar.hitTest(x, y);
  runtime.avatarHit = { avatar: runtime.avatar, x, y, width, height, ratio, offsetY: runtime.offsetY, at, hit };
  return hit;
}

function wakeAvatar(runtime: Session) {
  runtime.lastActivity = performance.now();
  runtime.avatar.setActive?.(true);
}

function cancelExpressionReset(runtime: Session): number {
  clearTimeout(runtime.expressionResetTimer);
  runtime.expressionResetTimer = undefined;
  return ++runtime.expressionRevision;
}

function setPetExpression(runtime: Session, expression: string): number {
  const revision = cancelExpressionReset(runtime);
  runtime.avatar.setExpression(expression);
  return revision;
}

function holdPetExpression(runtime: Session, revision: number | undefined) {
  if (!runtime.alive || revision !== runtime.expressionRevision) return;
  runtime.expressionResetTimer = window.setTimeout(() => {
    wakeAvatar(runtime);
    setPetExpression(runtime, "neutral");
  }, EXPRESSION_HOLD_MS);
}

function playGreetingIfReady(runtime: Session) {
  if (!runtime.alive || runtime.turn || runtime.clearing || !runtime.startupGreeting?.wav ||
      !runtime.config?.tts.startupGreeting || !runtime.player.unlocked) return Promise.resolve();
  const wav = runtime.startupGreeting.wav;
  runtime.startupGreeting = undefined;
  setPetExpression(runtime, "neutral");
  return runtime.player.playWavBase64(wav);
}

export function PetPage() {
  const host = useRef<HTMLDivElement>(null);
  const toolbar = useRef<HTMLDivElement>(null);
  const hoverWrites = useRef(Promise.resolve());
  const dialogFrame = useRef(0);
  const session = useRef<Session | null>(null);
  const onPushToTalk = useRef<(pressed: boolean) => void>(() => undefined);
  const autoPeek = useRef<() => void>(() => undefined);
  const speakFromBubble = useRef<(text: string) => void>(() => undefined);
  const replayFromBubble = useRef<() => void>(() => undefined);
  const triggerTouch = useRef<(kind: AvatarReactionKind) => void>(() => undefined);
  const latestBubblePayload = useRef<BubbleContentPayload>({ kind: "empty" });
  const [generation, setGeneration] = useState("0");
  const bubbleSyncQueue = useRef(Promise.resolve());
  const shortcutTurn = useRef<Turn | null>(null);
  const recordGesture = useRef<RecordGesture | null>(null);
  const avatarGesture = useRef<AvatarGesture | null>(null);
  const nativeDrag = useRef(false);
  const menuOpen = useRef(false);
  const modeSelected = useRef(false);
  const lastMiddleClickAt = useRef(0);
  const whisperWarmed = useRef(false);
  const pokeTimestamps = useRef<number[]>([]);
  const lastHeadpatAt = useRef(0);
  const touchBusyRef = useRef(false);
  const touchVoiceRevision = useRef(0);
  const lastBubbleAudioRef = useRef<{ key: string; wavs: string[] } | undefined>(undefined);
  const touchCooldownUntilRef = useRef(0);
  const speakLockRef = useRef(false);
  const autoPeekInFlightRef = useRef(false);
  const autoPeekGenerationRef = useRef(0);
  const lastInteractionEndedAt = useRef(0);
  const bubbleInteractingRef = useRef(false);
  const auxItemRefs = useRef<Record<string, HTMLElement | null>>({});
  const dialogEl = useRef<HTMLDivElement>(null);
  const dialogDrag = useRef<{ pointerId: number; startY: number; originY: number } | null>(null);
  const dialogResize = useRef<{
    pointerId: number;
    edge: "w" | "e" | "s" | "sw" | "se";
    startX: number;
    startY: number;
    originW: number;
    originH: number;
    explicitHeight: boolean;
  } | null>(null);
  const studyLayoutSaveTimer = useRef<number | undefined>(undefined);
  const patTracker = useRef<{ lastX: number; lastDir: number; reversals: number; travel: number; startedAt: number } | null>(null);
  const [ready, setReady] = useState(false);
  const [micWarmingUp, setMicWarmingUp] = useState(false);
  const [stage, setStage] = useState<Stage>("idle");
  const [audioPlaying, setAudioPlaying] = useState(false);
  const [touchTtsBusy, setTouchTtsBusy] = useState(false);
  const [bubbleInteracting, setBubbleInteracting] = useState(false);
  const [dialogOffsetY, setDialogOffsetY] = useState(0);
  const [studyCardSize, setStudyCardSize] = useState<{ width?: number; height?: number }>({});
  const [menuMaxWidth, setMenuMaxWidth] = useState<number>(360);
  const [chatMaxWidth, setChatMaxWidth] = useState<number>(360);
  const [auxWidths, setAuxWidths] = useState<Record<string, number>>({});
  const [error, setErrorState] = useState("");
  const errorRef = useRef("");
  const setError = useCallback((message: string) => {
    errorRef.current = message;
    setErrorState(message);
  }, []);
  const [voiceNotice, setVoiceNotice] = useState("");
  const [avatarError, setAvatarError] = useState("");
  const [transcript, setTranscript] = useState("");
  const [selectedMode, setMode] = useState<AppMode>("chat");
  const [input, setInput] = useState("");
  const [furigana, setFurigana] = useState(true);
  const [clearing, setClearing] = useState(false);
  const [reply, setReply] = useState<{
    effectiveMode: ChatMode;
    response: ChatTurnResponse_Serialize;
    isStartupGreeting?: boolean;
  }>();
  const [screenReply, setScreenReply] = useState<ScreenPeekResponse>();
  const [touchReaction, setTouchReaction] = useState<TouchReaction>();
  const [peeking, setPeeking] = useState(false);
  const [autoPeekInterval, setAutoPeekInterval] = useState<number>();
  const [config, setConfig] = useState<AppConfig_Serialize>();
  const [asrElapsedMs, setAsrElapsedMs] = useState<number>();
  const [resourceHint, setResourceHint] = useState<MissingVoiceModel>();
  const [textOpen, setTextOpen] = useState(false);
  const menu = config?.petUi.menu;
  const expanded = !!menu && !menu.collapsed;
  const chatOnly = config?.companionMode === "chatOnly";
  const mode = chatOnly ? "chat" : selectedMode;
  const [showLlmSetup, setShowLlmSetup] = useState(false);
  const [scenes, setScenes] = useState<ScenePresetDto[]>([]);
  const [activeScene, setActiveScene] = useState<string | null>(null);
  const [sceneBusy, setSceneBusy] = useState(false);
  const studyMode = mode === "vocab" || mode === "pattern" ? mode : null;
  const study = useDailyStudy(studyMode);

  useEffect(() => {
    if (!resourceHint || !config) return;
    let active = true;
    void commands.getAppHealth().then((health) => {
      const restored = resourceHint.kind === "whisperModel" ? health.asr.kind !== "mock" :
        config.tts.mode !== "voicevoxBuiltin" || health.ttsEngineId !== "mock-tts";
      if (active && restored) setResourceHint(undefined);
    }).catch(console.error);
    return () => { active = false; };
  }, [resourceHint, config]);

  useEffect(() => {
    if (autoPeekInterval === undefined) return;
    const timer = window.setInterval(() => autoPeek.current(), autoPeekInterval * 60_000);
    return () => window.clearInterval(timer);
  }, [autoPeekInterval]);

  useEffect(() => {
    let active = true;
    void Promise.all([commands.listScenes(), commands.getActiveScene()]).then(([presets, selected]) => {
      if (active) {
        setScenes(presets);
        setActiveScene(selected);
      }
    }).catch((failure) => {
      if (active) setError(errorMessage(failure));
    });
    return () => { active = false; };
  }, []);

  const scheduleDialog = useCallback(() => {
    if (dialogFrame.current) return;
    dialogFrame.current = requestAnimationFrame(() => {
      dialogFrame.current = 0;
      const viewport = host.current?.parentElement;
      if (!viewport) return;
      const bounds = viewport.getBoundingClientRect();
      const runtime = session.current;
      const visible = runtime?.avatar.getVisibleBounds?.() ?? runtime?.avatar.getHeadBounds() ?? bounds;
      if (bounds.width > 20) {
        const menuWidth = Math.round(Math.min(bounds.width - 16, Math.max(240, Math.min(visible.width * 1.65, 440))));
        setMenuMaxWidth(menuWidth);
        setChatMaxWidth(Math.round(Math.min(bounds.width - 12, Math.max(menuWidth, 340))));
      }
    });
  }, []);

  useLayoutEffect(() => {
    const menu = toolbar.current;
    if (!menu) return;
    let lastHeight = -1;
    const observer = new ResizeObserver(() => {
      const height = menu.getBoundingClientRect().height;
      if (Math.abs(height - lastHeight) < 1) return;
      lastHeight = height;
      void commands.setPetToolbarHeight(height).catch(console.error);
    });
    observer.observe(menu);
    return () => observer.disconnect();
  }, []);

  const setAvatarOffset = useCallback((runtime: Session, offsetY: number) => {
    runtime.offsetY = Math.max(-0.30, Math.min(0.72, offsetY));
    runtime.avatar.setOffsetY(runtime.offsetY);
    scheduleDialog();
  }, [scheduleDialog]);

  useLayoutEffect(scheduleDialog, [config, resourceHint, showLlmSetup, mode, study.word, study.pattern, study.feedback, scheduleDialog]);

  const bubbleReplaying = stage === "playing" || audioPlaying || touchTtsBusy;

  const bubblePayload = useMemo<BubbleContentPayload>(() => {
    if (studyMode) return { kind: "empty" };
    if (error || avatarError) {
      return { kind: "status", statusText: error || avatarError, isError: true };
    }
    if (peeking) {
      return { kind: "status", statusText: "正在看屏幕…" };
    }
    if (screenReply) {
      return {
        kind: "screenPeek",
        statusText: voiceNotice || undefined,
        replyJp: screenReply.replyJp,
        replyZh: screenReply.replyZh,
        ruby: furigana ? screenReply.ruby : undefined,
        vocabPicks: screenReply.vocabPicks.slice(0, 2),
        badge: "主动看屏",
        canReplay: !!screenReply.speechText.trim(),
        replaying: bubbleReplaying,
      };
    }
    if (reply) {
      const showCorrection = !chatOnly && reply.effectiveMode === "explain";
      return {
        kind: "chat",
        isStartupGreeting: reply.isStartupGreeting,
        statusText: voiceNotice || undefined,
        replyJp: reply.response.replyJp,
        replyZh: reply.response.replyZh,
        ruby: furigana ? reply.response.ruby : undefined,
        echoJp: chatOnly ? null : reply.response.echoJp,
        echoRuby: !chatOnly && furigana && reply.response.echoJp ? reply.response.echoRuby : undefined,
        explanationZh: chatOnly ? null : reply.response.explanationZh,
        correction: chatOnly ? null : reply.response.correction,
        showCorrection,
        badge: transcript ? `「${transcript}」` : undefined,
        canReplay: !!reply.response.speechText.trim(),
        replaying: bubbleReplaying,
      };
    }
    if (transcript) {
      return { kind: "status", statusText: `「${transcript}」 · 思考中…` };
    }
    if (touchReaction) {
      return {
        kind: "touch",
        statusText: voiceNotice || undefined,
        replyJp: touchReaction.jp,
        replyZh: touchReaction.zh,
        canReplay: !!touchReaction.jp.trim(),
        replaying: bubbleReplaying,
      };
    }
    if (voiceNotice) {
      return { kind: "status", statusText: voiceNotice };
    }
    return { kind: "empty" };
  }, [studyMode, error, avatarError, peeking, screenReply, reply, chatOnly, furigana, transcript, touchReaction, bubbleReplaying, voiceNotice]);

  useLayoutEffect(() => {
    const runtime = session.current;
    if (!runtime || !bubblePayload.isStartupGreeting) return;
    return () => { runtime.startupGreeting = undefined; };
  }, [bubblePayload.isStartupGreeting]);

  useLayoutEffect(() => {
    const runtime = session.current;
    if (!runtime || runtime.generation.current !== generation) return;
    const payload = { ...bubblePayload, generation };
    latestBubblePayload.current = payload;
    bubbleSyncQueue.current = bubbleSyncQueue.current.then(async () => {
      if (runtime.alive && latestBubblePayload.current === payload) {
        await emitTo("bubble", BUBBLE_CONTENT_EVENT, payload);
      }
    }).catch(console.error);
  }, [bubblePayload, generation]);

  // Auto-hide normal / touch bubbles after configured duration.
  // Pauses whenever the user hovers, selects text, opens lookup, drags/resizes, or TTS is active,
  // and restarts the full countdown once all interactions end.
  useEffect(() => {
    const kind = bubblePayload.kind;
    if (kind !== "chat" && kind !== "screenPeek" && kind !== "touch") return;
    if (bubbleInteracting || audioPlaying || touchTtsBusy || stage !== "idle" || peeking) return;
    const secs = kind === "touch"
      ? (config?.petUi.bubble.touchAutoHideSecs ?? 10)
      : (config?.petUi.bubble.autoHideSecs ?? 30);
    if (secs <= 0) return;
    const timer = window.setTimeout(() => {
      if (generation !== session.current?.generation.current) return;
      setTouchReaction(undefined);
      setReply(undefined);
      setScreenReply(undefined);
      setTranscript("");
    }, secs * 1000);
    return () => window.clearTimeout(timer);
  }, [
    bubblePayload, generation,
    bubbleInteracting,
    audioPlaying,
    touchTtsBusy,
    stage,
    peeking,
    config?.petUi.bubble.autoHideSecs,
    config?.petUi.bubble.touchAutoHideSecs,
  ]);

  useEffect(() => {
    let active = true;
    const unlisteners = [
      listen(BUBBLE_READY_EVENT, () => {
        if (!active) return;
        const payload = latestBubblePayload.current;
        if (payload.generation === session.current?.generation.current) void emitTo("bubble", BUBBLE_CONTENT_EVENT, payload).catch(console.error);
      }),
      listen<{ generation: string }>(BUBBLE_CLOSED_EVENT, ({ payload }) => {
        if (!active || payload?.generation !== session.current?.generation.current) return;
        bubbleInteractingRef.current = false;
        setBubbleInteracting(false);
        setTouchReaction(undefined);
        setReply(undefined);
        setScreenReply(undefined);
        setTranscript("");
        setError("");
        setVoiceNotice("");
      }),
      listen<BubbleInteractionPayload>(BUBBLE_INTERACTION_EVENT, ({ payload }) => {
        if (!active || payload?.generation !== session.current?.generation.current) return;
        const interacting = !!payload?.active;
        bubbleInteractingRef.current = interacting;
        setBubbleInteracting(interacting);
      }),
      listen<{ text?: string; generation: string }>(BUBBLE_SPEAK_EVENT, ({ payload }) => {
        const text = payload?.text?.trim();
        if (active && text && payload.generation === session.current?.generation.current) speakFromBubble.current(text);
      }),
      listen<{ generation: string }>(BUBBLE_REPLAY_EVENT, ({ payload }) => {
        if (active && payload?.generation === session.current?.generation.current) replayFromBubble.current();
      }),
      listen("mic-warmup-ready", () => {
        if (active) setMicWarmingUp(false);
      }),
      listen("asr-engine-updated", () => {
        if (!active) return;
        whisperWarmed.current = false;
        void commands.getAppHealth().then((health) => {
          if (active && health.asr.kind !== "mock") {
            setResourceHint((prev) => (prev?.kind === "whisperModel" ? undefined : prev));
          }
        }).catch(console.error);
      }),
    ];
    // Query current warmup status so mounting after startup never misses mic-warmup-ready.
    void commands.getMicStatus().then((status) => {
      if (active) setMicWarmingUp(!!status.warmingUp);
    }).catch(() => {
      if (active) setMicWarmingUp(false);
    });
    const fallbackTimer = window.setTimeout(() => {
      if (active) setMicWarmingUp(false);
    }, 8000);
    return () => {
      active = false;
      window.clearTimeout(fallbackTimer);
      for (const listener of unlisteners) void listener.then((stop) => stop(), () => undefined);
    };
  }, []);

  useEffect(() => {
    const container = host.current!;
    const fallback = new FallbackSpriteAvatar();
    const report = (failure: unknown) => {
      if (runtime.alive) setError(errorMessage(failure));
      else console.error(failure);
    };
    const runtime: Session = {
      alive: true,
      avatar: fallback,
      player: new AvatarAudioPlayer(),
      startupGreeting: {},
      config: null,
      offsetY: 0,
      zoomScale: 1,
      offsetSaving: false,
      bubbleDraft: {},
      uiWrites: Promise.resolve(),
      lastActivity: performance.now(),
      expressionRevision: 0,
      clearing: false,
      generation: new ChatGeneration(),
      turn: null,
    };
    session.current = runtime;
    void fallback.mount(container).then(scheduleDialog).catch(report);
    const dialogObserver = new ResizeObserver(scheduleDialog);
    dialogObserver.observe(container);
    runtime.player.onMouth((rms) => runtime.avatar.setMouth(rms));
    runtime.player.onPlaying((playing) => {
      if (runtime.alive) setAudioPlaying(playing);
      if (playing) runtime.avatar.setActive?.(true);
      else lastInteractionEndedAt.current = performance.now();
    });
    const listeners: Promise<() => void>[] = [];
    let configRevision = 0;
    let avatarRevision = 0;
    let avatarKey = "";
    let avatarReady = Promise.resolve();
    let startupStarted = false;
    const [greetingJp, greetingZh] = pickGreeting();
    let deferredStartupGreeting = false;
    let sawAivisStarting = false;
    let aivisStartingNotice = "";
    let aivisStatus: AivisStatus_Serialize | undefined;
    let aivisReadyNoticeTimer: number | undefined;
    let candidate: Live2dAvatar | undefined;

    let frameRates: AvatarFrameRates = [60, 60];

    const loadAvatar = async (config: AppConfig_Serialize["avatar"], revision: number) => {
      candidate?.dispose();
      candidate = undefined;
      setAvatarError("");
      try {
        const { mode, cubismCorePath, live2dModelPath, scale } = config;
        if (runtime.avatar !== fallback) {
          runtime.avatar.dispose();
          runtime.avatar = fallback;
          await fallback.mount(container);
          fallback.setOffsetY(runtime.offsetY);
          fallback.setZoom?.(runtime.zoomScale);
          scheduleDialog();
        }
        if (!runtime.alive || revision !== avatarRevision || mode !== "live2d") return;
        if (!cubismCorePath || !live2dModelPath) throw new Error("请在设置里填写 Live2D 本地文件路径");

        const avatar = new Live2dAvatar({
          corePath: cubismCorePath,
          modelPath: live2dModelPath,
          scale: scale ?? undefined,
          frameRates,
          onError: (failure) => {
            if (runtime.alive) setAvatarError(errorMessage(failure));
          },
        });
        avatar.setOffsetY(runtime.offsetY);
        candidate = avatar;
        await avatar.mount(container);
        if (!runtime.alive || revision !== avatarRevision) {
          avatar.dispose();
          return;
        }
        if (runtime.turn?.stage === "recording") avatar.setExpression("listening");
        avatar.setOffsetY(runtime.offsetY);
        avatar.setZoom(runtime.zoomScale);
        fallback.dispose();
        runtime.avatar = avatar;
        avatar.setActive(runtime.player.playing || nativeDrag.current || !!avatarGesture.current ||
          performance.now() - runtime.lastActivity < IDLE_AFTER_MS);
        candidate = undefined;
        scheduleDialog();
      } catch (failure) {
        if (runtime.alive && revision === avatarRevision) {
          candidate?.dispose();
          candidate = undefined;
          setAvatarError(errorMessage(failure));
        }
      }
    };

    const clearAivisNoticeTimer = () => {
      window.clearTimeout(aivisReadyNoticeTimer);
      aivisReadyNoticeTimer = undefined;
    };

    const prepareStartupVoice = async (tts: AppConfig_Serialize["tts"]) => {
      if (tts.preloadOnStartup) {
        try {
          await commands.preloadTts(tts.speakerId);
        } catch (failure) {
          console.error(failure);
        }
      }
      const greeting = runtime.startupGreeting;
      if (!greeting || !runtime.alive || !tts.startupGreeting || !runtime.config?.tts.startupGreeting) return;
      const statusAtRequest = aivisStatus;
      let wav: string;
      try {
        const request = await commands.resolveTtsRequest({ text: greetingJp, mode: "chat", sceneId: null, expression: null });
        if (!runtime.alive || runtime.startupGreeting !== greeting) return;
        wav = await synthesizeSpeech(runtime, request);
      } catch (failure) {
        const currentTts = runtime.config?.tts;
        if (!runtime.alive || runtime.startupGreeting !== greeting || !currentTts?.startupGreeting) return;
        if (isManagedAivisTts(currentTts) && (isTtsStarting(failure)
          || (currentTts.aivis.autoStart && isAivisConnectionError(errorMessage(failure))))) {
          deferredStartupGreeting = true;
          if (aivisStatus?.phase === "running" && aivisStatus !== statusAtRequest) {
            applyAivisStatus(aivisStatus);
          } else if (isTtsStarting(failure) || aivisStatus?.phase === "starting") {
            sawAivisStarting = true;
            if (aivisStatus?.phase !== "starting") {
              aivisStartingNotice = "配音引擎正在启动中…";
              setVoiceNotice(aivisStartingNotice);
            }
          } else {
            throw failure;
          }
          return;
        }
        throw failure;
      }
      await avatarReady;
      if (!runtime.alive || runtime.startupGreeting !== greeting || !runtime.config?.tts.startupGreeting) return;
      greeting.wav = wav;
      if (!runtime.turn && await runtime.player.tryStartupUnlock()) await playGreetingIfReady(runtime);
    };

    const playStartupVoice = (tts: AppConfig_Serialize["tts"]) => {
      void prepareStartupVoice(tts).catch((failure) => {
        if (runtime.alive) reportVoiceFailure(failure);
      });
    };

    const clearAivisStartingNotice = () => {
      const notice = aivisStartingNotice;
      aivisStartingNotice = "";
      if (notice) setVoiceNotice((current) => current === notice ? "" : current);
    };

    const applyAivisStatus = (status: AivisStatus_Serialize) => {
      const tts = runtime.config?.tts;
      if (!runtime.alive || !tts || !isManagedAivisTts(tts)) return;
      if (status.endpoint && Number(new URL(status.endpoint).port) !== tts.aivis.port) return;
      if (status.phase === "starting") {
        sawAivisStarting = true;
        clearAivisNoticeTimer();
        setError("");
        aivisStartingNotice = status.message || "配音引擎正在启动中…";
        setVoiceNotice(aivisStartingNotice);
        return;
      }
      if (status.phase === "running") {
        const connectionFailed = isAivisConnectionError(errorRef.current);
        if (sawAivisStarting || connectionFailed || deferredStartupGreeting) {
          sawAivisStarting = false;
          aivisStartingNotice = "";
          setError("");
          setVoiceNotice("配音引擎已启动");
          clearAivisNoticeTimer();
          aivisReadyNoticeTimer = window.setTimeout(() => {
            aivisReadyNoticeTimer = undefined;
            if (runtime.alive) setVoiceNotice((current) => current === "配音引擎已启动" ? "" : current);
          }, 4000);
          const replayGreeting = deferredStartupGreeting && tts.startupGreeting && runtime.startupGreeting;
          deferredStartupGreeting = false;
          if (replayGreeting) playStartupVoice(tts);
        }
        return;
      }
      sawAivisStarting = false;
      deferredStartupGreeting = false;
      clearAivisStartingNotice();
    };

    const onInteraction = (event: Event) => {
      if (!event.isTrusted) return;
      wakeAvatar(runtime);
      if (!runtime.config?.tts.startupGreeting || runtime.player.unlocked) {
        void playGreetingIfReady(runtime).catch(report);
        return;
      }
      void runtime.player.tryStartupUnlock().then((unlocked) => {
        if (unlocked) return playGreetingIfReady(runtime);
      }).catch(report);
    };

    const loadConfig = async () => {
      const revision = ++configRevision;
      try {
        const [config, rates] = await Promise.all([commands.getConfig(), commands.getAvatarFrameRates()]);
        if (!runtime.alive || revision !== configRevision) return;
        const previous = runtime.config;
        runtime.config = config;
        if (previous && (previous.companionMode !== config.companionMode ||
            (!modeSelected.current && previous.mode !== config.mode))) {
          const stage = runtime.turn?.stage;
          setPetExpression(runtime, stage === "starting" || stage === "recording" ? "listening" : "neutral");
        }
        if (previous && previous.companionMode !== config.companionMode) {
          setReply((current) => current && {
            ...current,
            response: { ...current.response, echoJp: null, echoRuby: [], explanationZh: null, correction: null },
          });
          if (runtime.turn?.chatPending) {
            setTranscript("");
            endTurn(runtime);
          }
        }
        if (previous && !sameVoice(previous, config)) {
          runtime.startupGreeting = undefined;
          touchVoiceRevision.current++;
          lastBubbleAudioRef.current = undefined;
          if (touchBusyRef.current || runtime.turn?.touchReplay) runtime.player.stop();
        }
        setConfig(config);
        if (!previous || previous.petUi.studyCardOffsetY !== config.petUi.studyCardOffsetY ||
            previous.petUi.studyCardWidth !== config.petUi.studyCardWidth ||
            previous.petUi.studyCardHeight !== config.petUi.studyCardHeight) {
          setDialogOffsetY(clamp(config.petUi.studyCardOffsetY ?? 0, 0, 900));
          setStudyCardSize({
            width: config.petUi.studyCardWidth ?? undefined,
            height: config.petUi.studyCardHeight ?? undefined,
          });
        }
        setAutoPeekInterval(config.screenPeek.autoEnabled ? config.screenPeek.autoIntervalMins : undefined);
        if (config.llm.apiKey.trim()) setShowLlmSetup(false);
        frameRates = rates;
        runtime.avatar.setFrameRates?.(rates);
        candidate?.setFrameRates(rates);
        if (!modeSelected.current) setMode(config.mode);
        if (avatarGesture.current?.button !== 2 && !runtime.offsetSaving) {
          setAvatarOffset(runtime, config.avatar.offsetY ?? 0);
        }
        if (!config.tts.startupGreeting) runtime.startupGreeting = undefined;
        const { mode, cubismCorePath, live2dModelPath, scale } = config.avatar;
        const nextAvatar = JSON.stringify([mode, cubismCorePath, live2dModelPath, scale]);
        if (nextAvatar !== avatarKey) {
          avatarKey = nextAvatar;
          avatarReady = loadAvatar(config.avatar, ++avatarRevision);
        }
        setReady(true);
        const managedTts = isManagedAivisTts(config.tts);
        const managedEndpointChanged = !previous || !isManagedAivisTts(previous.tts)
          || previous.tts.aivis.port !== config.tts.aivis.port;
        if (!managedTts || managedEndpointChanged) {
          sawAivisStarting = false;
          deferredStartupGreeting = false;
          clearAivisStartingNotice();
        }
        if (managedTts && managedEndpointChanged && aivisStatus) applyAivisStatus(aivisStatus);
        if (!startupStarted) {
          startupStarted = true;
          if (runtime.startupGreeting && config.tts.startupGreeting && !runtime.turn &&
              (config.companionMode === "chatOnly" || config.mode === "chat" || config.mode === "explain")) {
            const now = Date.now();
            setReply({
              isStartupGreeting: true,
              effectiveMode: "chat",
              response: {
                turnId: `greeting-${now}`, createdAtMs: now, replyJp: greetingJp, replyZh: greetingZh,
                speechText: greetingJp, ruby: [], correction: null, echoJp: null, echoRuby: [], explanationZh: null, expression: null,
              },
            });
          }
          if (managedTts && sawAivisStarting) {
            deferredStartupGreeting = config.tts.startupGreeting;
          } else {
            playStartupVoice(config.tts);
          }
        }
      } catch (failure) {
        report(failure);
      }
    };
    listeners.push(listen<string>(CHAT_CLEARED_EVENT, ({ payload }) => {
      if (runtime.alive) observeGeneration(runtime, payload);
    }));
    listeners.push(listen<AivisStatus_Serialize>("aivis-status-changed", ({ payload }) => {
      aivisStatus = payload;
      applyAivisStatus(payload);
    }));
    for (const event of ["pet-config-updated", "pet-ui-config-updated"]) {
      listeners.push(listen(event, () => { if (runtime.alive) void loadConfig(); }));
    }
    listeners.push(listen("pet-study-card-reset", () => {
      if (!runtime.alive) return;
      configRevision++;
      window.clearTimeout(studyLayoutSaveTimer.current);
      dialogDrag.current = null;
      dialogResize.current = null;
      setDialogOffsetY(0);
      setStudyCardSize({});
    }));
    void Promise.allSettled(listeners).then(async (results) => {
      if (!runtime.alive) return;
      for (const result of results) if (result.status === "rejected") report(result.reason);
      await admitOperation(runtime);
      if (!runtime.alive) return;
      const snapshot = await commands.getAivisStatus().catch(() => undefined);
      if (!runtime.alive) return;
      aivisStatus ??= snapshot;
      if (aivisStatus) applyAivisStatus(aivisStatus);
      void loadConfig();
    });
    window.addEventListener("pointerdown", onInteraction, true);
    window.addEventListener("keydown", onInteraction, true);

    let zoomPending = 0;
    let zoomSending = false;
    const onWheel = async (event: WheelEvent) => {
      if (avatarGesture.current || nativeDrag.current || menuOpen.current || !event.deltaY ||
          (event.target as Element).closest("[data-pet-control]") ||
          !hitAvatar(runtime, container, event.clientX, event.clientY)) return;
      event.preventDefault();
      wakeAvatar(runtime);
      const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 0.03 :
        event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? 0.12 : 0.00085;
      zoomPending -= Math.max(-0.25, Math.min(0.25, event.deltaY * unit));
      if (zoomSending) return;
      zoomSending = true;
      try {
        while (runtime.alive && zoomPending) {
          const amount = Math.max(-1, Math.min(1, zoomPending));
          zoomPending = 0;
          let factor = Math.exp(amount);
          if (factor < 1 && runtime.zoomScale > 1) {
            const previous = runtime.zoomScale;
            runtime.zoomScale = Math.max(1, previous * factor);
            runtime.avatar.setZoom?.(runtime.zoomScale);
            factor *= previous / runtime.zoomScale;
          }
          if (Math.abs(factor - 1) > 0.001) {
            const applied = await commands.zoomPetWindow(factor);
            if (runtime.alive && factor > 1 && applied !== null && applied > 0 && applied < factor) {
              runtime.zoomScale = Math.min(3, runtime.zoomScale * factor / applied);
              runtime.avatar.setZoom?.(runtime.zoomScale);
            }
          }
          scheduleDialog();
        }
      } catch (failure) {
        report(failure);
      } finally {
        zoomSending = false;
      }
    };
    container.parentElement!.addEventListener("wheel", onWheel, { passive: false });

    let timer = 0;
    let ignoring: boolean | undefined;
    let cursor: { x: number; y: number } | undefined;
    let hovering = false;
    const setHover = (inside: boolean, force = false) => {
      if (hovering === inside && !force) return;
      hovering = inside;
      // Keep a hide/unmount reset behind any registration already in flight.
      hoverWrites.current = hoverWrites.current.then(() => commands.setPetHoverPttActive(inside)).then(() => {}, report);
    };
    const onVisibility = () => {
      if (document.hidden) {
        patTracker.current = null;
        setHover(false, true);
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    let pollFailed = false;
    const pickCursorTarget = async () => {
      try {
        if (nativeDrag.current) {
          ignoring = undefined;
          patTracker.current = null;
          setHover(false);
        } else {
          const [physicalX, physicalY] = await commands.getPetCursorPosition();
          if (!runtime.alive) return;
          const ratio = window.devicePixelRatio;
          const x = (physicalX ?? -ratio) / ratio;
          const y = (physicalY ?? -ratio) / ratio;
          const moved = !cursor || Math.hypot(x - cursor.x, y - cursor.y) >= 1;
          if (moved) {
            cursor = { x, y };
            wakeAvatar(runtime);
          }
          runtime.avatar.setLookTarget(x, y);
          const control = document.elementFromPoint(x, y)?.closest("[data-pet-control]");
          const onAvatar = !control && x >= 0 && y >= 0 && hitAvatar(runtime, container, x, y);
          setHover(!document.hidden && !menuOpen.current && onAvatar);

          // Gentle left-right stroke over the head triggers a headpat reaction ("摸头杀").
          const touchEnabled = runtime.config?.petUi.touchInteractionEnabled ?? true;
          if (touchEnabled && onAvatar && !avatarGesture.current && !menuOpen.current && !document.hidden) {
            const zone = runtime.avatar.hitZone?.(x, y) ?? "unknown";
            const now = performance.now();
            if (zone === "head") {
              const tracker = patTracker.current;
              if (!tracker || now - tracker.startedAt > 1100) {
                patTracker.current = { lastX: x, lastDir: 0, reversals: 0, travel: 0, startedAt: now };
              } else {
                const dx = x - tracker.lastX;
                if (Math.abs(dx) >= 4) {
                  const dir = dx > 0 ? 1 : -1;
                  tracker.travel += Math.abs(dx);
                  if (tracker.lastDir !== 0 && tracker.lastDir !== dir) {
                    tracker.reversals += 1;
                  }
                  tracker.lastDir = dir;
                  tracker.lastX = x;
                  if (tracker.reversals >= 2 && tracker.travel >= 48 && now - lastHeadpatAt.current >= HEADPAT_GESTURE_COOLDOWN_MS) {
                    lastHeadpatAt.current = now;
                    patTracker.current = null;
                    triggerTouch.current("headpat");
                  }
                }
              }
            } else {
              patTracker.current = null;
            }
          } else {
            patTracker.current = null;
          }

          const locked = avatarGesture.current || recordGesture.current || menuOpen.current;
          const interactive = locked || control || onAvatar;
          const ignore = (runtime.config?.window.clickThrough ?? true) && !interactive;
          if (!nativeDrag.current && ignore !== ignoring) {
            await commands.setPetClickThrough(ignore);
            ignoring = ignore;
          }
        }
        runtime.avatar.setActive?.(runtime.player.playing || nativeDrag.current ||
          !!avatarGesture.current || !!recordGesture.current || menuOpen.current ||
          performance.now() - runtime.lastActivity < IDLE_AFTER_MS);
        pollFailed = false;
        if (runtime.alive) timer = window.setTimeout(pickCursorTarget, 16);
      } catch (failure) {
        if (!runtime.alive) return;
        report(failure);
        setHover(false, !pollFailed);
        pollFailed = true;
        // Restore access to controls if polling fails.
        await commands.setPetClickThrough(false).catch(report);
        ignoring = false;
        if (runtime.alive) timer = window.setTimeout(pickCursorTarget, 100);
      }
    };
    timer = window.setTimeout(pickCursorTarget, 20);

    return () => {
      runtime.alive = false;
      session.current = null;
      cancelExpressionReset(runtime);
      clearTimeout(timer);
      clearAivisNoticeTimer();
      dialogObserver.disconnect();
      cancelAnimationFrame(dialogFrame.current);
      dialogFrame.current = 0;
      for (const listener of listeners) void listener.then((stop) => stop(), () => {});
      document.removeEventListener("visibilitychange", onVisibility);
      patTracker.current = null;
      setHover(false, true);
      window.removeEventListener("pointerdown", onInteraction, true);
      window.removeEventListener("keydown", onInteraction, true);
      container.parentElement?.removeEventListener("wheel", onWheel);
      candidate?.dispose();
      runtime.avatar.dispose();
      const turn = runtime.turn;
      if (turn?.micStart && (turn.stage === "starting" || turn.stage === "recording")) {
        void micCommands.run(() => commands.cancelMicRecording()).catch(report);
      }
      void runtime.player.dispose().catch(report);
    };
  }, [scheduleDialog, setAvatarOffset, setError]);

  function setTurnStage(turn: Turn, next: Turn["stage"]) {
    turn.stage = next;
    setStage(next);
  }

  function isCurrent(runtime: Session, turn: Turn): boolean {
    return runtime.alive && runtime.turn === turn;
  }

  function handleTouchReaction(kind: AvatarReactionKind) {
    const runtime = session.current;
    if (!runtime?.config || runtime.clearing || !(runtime.config.petUi.touchInteractionEnabled ?? true)) return;
    wakeAvatar(runtime);
    const expressionRevision = cancelExpressionReset(runtime);
    // Always trigger visual Live2D reaction animation/expression even while locked.
    runtime.avatar.react?.(kind);

    // Do not interrupt an active recording/chat turn or overwrite a study card.
    if (runtime.turn || studyMode) return;
    // Cancel any silent background auto-peek in flight so it cannot overwrite touch interaction.
    autoPeekGenerationRef.current++;

    // State-driven lock: while synthesizing or playing previous touch voice, or within
    // the short post-playback quiet cooldown, keep current bubble & audio intact.
    const now = performance.now();
    if (touchBusyRef.current || runtime.player.playing || now < touchCooldownUntilRef.current) {
      return;
    }

    const reaction = pickTouchReaction(kind);
    setReply(undefined);
    setScreenReply(undefined);
    setTranscript("");
    setError("");
    setVoiceNotice("");
    setTouchReaction(reaction);

    touchBusyRef.current = true;
    setTouchTtsBusy(true);
    const startedIn = runtime.generation.current;
    const voiceRevision = ++touchVoiceRevision.current;
    void (async () => {
      try {
        const unlocked = await runtime.player.tryStartupUnlock();
        if (!unlocked || !runtime.alive || runtime.turn || voiceRevision !== touchVoiceRevision.current) return;
        const voiceConfig = await commands.getConfig();
        const req = await commands.resolveTtsRequest({
          text: reaction.jp,
          mode: "chat",
          sceneId: null,
          expression: reaction.expression,
          useCache: true,
        });
        const speech = await commands.synthesizeTts(req);
        const currentConfig = await commands.getConfig();
        if (
          !runtime.alive ||
          runtime.turn ||
          voiceRevision !== touchVoiceRevision.current ||
          !sameVoice(voiceConfig, currentConfig) ||
          (currentConfig.tts.mode === "voicevoxBuiltin" && speech.engineId === "mock-tts")
        ) {
          return;
        }
        if (expressionRevision === runtime.expressionRevision) {
          runtime.avatar.setExpression(reaction.expression);
        }
        try {
          await runtime.player.playWavBase64(speech.wavBase64);
        } finally {
          holdPetExpression(runtime, expressionRevision);
        }
      } catch (failure) {
        if (runtime.alive && !runtime.turn && voiceRevision === touchVoiceRevision.current && isTtsStarting(failure)) {
          setVoiceNotice("配音引擎正在启动或预热声线中，请稍候~");
        }
      } finally {
        if (!runtime.alive || runtime.generation.current !== startedIn) return;
        touchBusyRef.current = false;
        if (runtime.alive) setTouchTtsBusy(false);
        const endedAt = performance.now();
        lastInteractionEndedAt.current = endedAt;
        const cooldownMs = Math.max(0, (runtime.config?.petUi.touchCooldownSecs ?? 2) * 1000);
        touchCooldownUntilRef.current = endedAt + cooldownMs;
      }
    })();
  }

  async function changeScene(id: string) {
    const startedIn = session.current?.generation.current;
    setSceneBusy(true);
    setError("");
    try {
      const nextId = await commands.setActiveScene(id || null);
      setActiveScene(nextId);
      const preset = scenes.find((item) => item.id === nextId);
      const runtime = session.current;
      if (preset && preset.openingJa && runtime?.alive && startedIn === runtime.generation.current && !studyMode && !runtime.turn) {
        const ruby = await commands.furiganaJp(preset.openingJa).catch(() => []);
        if (!runtime.alive || runtime.turn || startedIn !== runtime.generation.current) return;
        const openingMode = effectiveChatMode(mode === "explain" ? "explain" : "chat", runtime.config?.companionMode);
        setScreenReply(undefined);
        setTouchReaction(undefined);
        setTranscript("");
        setReply({
          effectiveMode: openingMode,
          response: {
            turnId: `scene-${preset.id}-${Date.now()}`,
            replyJp: preset.openingJa,
            replyZh: preset.openingZh,
            speechText: preset.openingJa,
            ruby,
            correction: null,
            explanationZh: null,
            echoJp: null,
            echoRuby: [],
            expression: "happy",
            createdAtMs: Date.now(),
          },
        });
        wakeAvatar(runtime);
        const expressionRevision = setPetExpression(runtime, "happy");
        runtime.avatar.playMotion("greet");
        const turn: Turn = { stage: "playing", mode: openingMode, requestedEnd: null, expressionRevision };
        runtime.turn = turn;
        setStage("playing");
        try {
          if (runtime.player.unlocked || await runtime.player.tryStartupUnlock()) {
            if (isCurrent(runtime, turn)) {
              await playSpeech(runtime, turn, preset.openingJa, "happy", {
                sceneIdOverride: preset.id,
                expectedRuby: ruby,
              });
            }
          }
        } catch (failure) {
          if (isCurrent(runtime, turn)) reportVoiceFailure(failure);
        } finally {
          if (isCurrent(runtime, turn)) endTurn(runtime);
        }
      }
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setSceneBusy(false);
    }
  }

  function beginTurn(runtime: Session, turn: Turn, text = "") {
    runtime.startupGreeting = undefined;
    turn.generation = runtime.generation.current;
    autoPeekGenerationRef.current++;
    runtime.turn = turn;
    setAsrElapsedMs(undefined);
    setResourceHint(undefined);
    setTouchReaction(undefined);
    runtime.player.stop();
    wakeAvatar(runtime);
    setError("");
    setVoiceNotice("");
    if (turn.mode === "chat" || turn.mode === "explain") {
      setTranscript(text);
      setReply(undefined);
      setScreenReply(undefined);
    }
    setStage(turn.stage);
  }

  function reportVoiceFailure(failure: unknown, touch = false) {
    if (isTtsStarting(failure)) {
      setVoiceNotice(touch ? "配音引擎正在启动或预热声线中，请稍候~" : "配音引擎启动中，本次先以文字回复");
    } else if (failure instanceof MissingVoiceModel) {
      setResourceHint(failure);
    } else {
      setError(errorMessage(failure));
    }
  }

  function endTurn(runtime: Session) {
    holdPetExpression(runtime, runtime.turn?.expressionRevision);
    runtime.turn = null;
    lastInteractionEndedAt.current = performance.now();
    setStage("idle");
  }

  async function startRecording(studyCapture?: {
    voiceMode: StudyVoiceMode;
    resolve: (text: string | null) => void;
    reject: (error: unknown) => void;
  }): Promise<void> {
    const runtime = session.current;
    if (!runtime?.config || micWarmingUp || runtime.clearing || runtime.pendingRecord || sceneBusy || (runtime.turn && runtime.turn.stage !== "playing")) {
      studyCapture?.resolve(null);
      return;
    }
    if (studyMode && (!studyCapture || !canRecordStudy)) {
      studyCapture?.resolve(null);
      return;
    }
    const pending: NonNullable<Session["pendingRecord"]> = { end: null, shortcut: false };
    runtime.pendingRecord = pending;
    const admitted = await admitOperation(runtime);
    if (runtime.pendingRecord === pending) runtime.pendingRecord = undefined;
    if (admitted !== runtime.generation.current || !runtime.alive || runtime.clearing || pending.end === "cancel" || (runtime.turn && runtime.turn.stage !== "playing")) {
      studyCapture?.resolve(null);
      return;
    }
    const isCloudAsr = runtime.config.asr.providerMode === "cloudAi";
    const voiceReady = isCloudAsr
      ? Promise.resolve()
      : commands.getAppHealth().then((health) => {
          if (health.asr.kind === "mock") return reportUnavailableVoice("whisperModel");
        });
    if (!studyMode && !runtime.config.llm.apiKey.trim()) {
      setShowLlmSetup(true);
      void voiceReady.catch((failure) => { if (runtime.alive) reportVoiceFailure(failure); });
      studyCapture?.resolve(null);
      return;
    }
    const unlock = runtime.player.unlock();
    const micStart = voiceReady.then(() => {
      if (!isCurrent(runtime, turn) || turn.requestedEnd === "cancel") {
        throw new Error("录音已取消");
      }
      return withTimeout(micCommands.run(() => {
        if (!isCurrent(runtime, turn)) throw new Error("录音已取消");
        return commands.startMicRecording();
      }), MIC_START_TIMEOUT_MS, "连接麦克风超时，请检查录音设备后重试");
    });
    const turn: Turn = {
      stage: "starting",
      mode,
      requestedEnd: pending.end,
      micStart,
      studyVoiceMode: studyCapture?.voiceMode,
      studyResolve: studyCapture?.resolve,
      studyReject: studyCapture?.reject,
    };
    beginTurn(runtime, turn);
    if (pending.shortcut) shortcutTurn.current = turn;
    setPetExpression(runtime, "listening");
    try {
      await Promise.all([unlock, micStart]);
      if (turn.requestedEnd === "cancel") return;
      if (!isCurrent(runtime, turn)) {
        turn.studyResolve?.(null);
        return;
      }
      setTurnStage(turn, "recording");
      if (turn.requestedEnd) void finishRecording(turn.requestedEnd);
    } catch (failure) {
      if (turn.requestedEnd === "cancel") return;
      if (!isCurrent(runtime, turn)) return;
      // A timed-out native start can still succeed later. Queue cleanup before another turn starts.
      void micCommands.run(() => commands.cancelMicRecording()).catch(console.error);
      if (turn.studyReject) {
        turn.studyReject(failure);
      } else {
        reportVoiceFailure(failure);
      }
      setPetExpression(runtime, "neutral");
      endTurn(runtime);
    }
  }

  function captureStudyVoice(voiceMode: StudyVoiceMode): Promise<string | null> {
    return new Promise<string | null>((resolve, reject) => {
      void startRecording({ voiceMode, resolve, reject });
    });
  }

  async function finishRecording(action: "submit" | "cancel" = "submit"): Promise<void> {
    const runtime = session.current;
    const turn = runtime?.turn;
    const config = runtime?.config;
    if (runtime?.pendingRecord) { runtime.pendingRecord.end = action; return; }
    if (!runtime || !turn || !config) return;
    if (turn.stage === "starting") {
      if (action === "cancel") {
        turn.requestedEnd = "cancel";
        setTurnStage(turn, "processing");
        await completeTurn(runtime, turn, async () => {
          await turn.micStart?.catch(() => undefined);
          if (isCurrent(runtime, turn)) await micCommands.run(() => commands.cancelMicRecording()).catch(() => undefined);
          turn.studyResolve?.(null);
          if (isCurrent(runtime, turn)) setPetExpression(runtime, "neutral");
        });
        return;
      }
      turn.requestedEnd = action;
      return;
    }
    if (turn.stage !== "recording") return;
    setTurnStage(turn, "processing");
    await completeTurn(runtime, turn, async () => {
      if (action === "cancel") {
        await micCommands.run(() => commands.cancelMicRecording());
        turn.studyResolve?.(null);
        if (isCurrent(runtime, turn)) setPetExpression(runtime, "neutral");
        return;
      }
      const studyModeOption: AsrStudyMode = turn.studyVoiceMode === "jpKana" ? "jpKana" : "none";
      const language = turn.studyVoiceMode ? "ja" : config.asr.language;
      const recording = await withTimeout(
        micCommands.run(() => commands.stopMicAndTranscribe({
          language,
          translate: false,
          studyMode: studyModeOption,
        })),
        TRANSCRIBE_TIMEOUT_MS,
        "语音转写超时，请稍后重试或检查语音识别设置",
      );
      if (!isCurrent(runtime, turn)) {
        turn.studyResolve?.(null);
        return;
      }
      const { asr } = recording;
      if (asr.backend.kind === "mock") await reportUnavailableVoice("whisperModel");
      whisperWarmed.current = true;
      const trimmed = asr.text.trim();
      if (turn.studyResolve) {
        setPetExpression(runtime, "neutral");
        turn.studyResolve(trimmed || null);
        return;
      }
      if (!trimmed) throw new Error("没有识别到内容，请再试一次");
      setAsrElapsedMs(asr.elapsedMs);
      setTranscript(asr.text);
      await respond(runtime, turn, asr.text, recording.durationMs);
    });
  }

  async function submitText(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (studyMode) return;
    const runtime = session.current;
    const text = input.trim();
    if (!text || !runtime?.config || runtime.clearing || sceneBusy ||
        (runtime.turn && runtime.turn.stage !== "playing")) return;
    const admitted = await admitOperation(runtime);
    if (admitted !== runtime.generation.current || !runtime.alive || runtime.clearing || (runtime.turn && runtime.turn.stage !== "playing")) return;
    const unlock = runtime.player.unlock();
    const turn: Turn = { stage: "processing", mode, requestedEnd: null };
    beginTurn(runtime, turn, text);
    setPetExpression(runtime, "neutral");
    setInput("");
    await completeTurn(runtime, turn, async () => {
      await unlock;
      if (isCurrent(runtime, turn)) await respond(runtime, turn, text);
    });
  }

  async function respond(runtime: Session, turn: Turn, userText: string, audioDurationMs?: number) {
    if (!isCurrent(runtime, turn) || (turn.mode !== "chat" && turn.mode !== "explain")) return;
    const effectiveMode = effectiveChatMode(turn.mode, runtime.config?.companionMode);
    turn.chatPending = true;
    const response = await commands.runChatTurn({ mode: effectiveMode, userText, audioDurationMs }, turn.generation ?? runtime.generation.current);
    if (!isCurrent(runtime, turn)) return;
    turn.chatPending = false;
    turn.mode = effectiveMode;
    setReply({ effectiveMode, response });
    wakeAvatar(runtime);
    turn.expressionRevision = setPetExpression(runtime, response.expression ?? "neutral");
    runtime.avatar.playMotion("greet");
    await playSpeech(runtime, turn, response.speechText, response.expression, {
      expectedRuby: response.ruby,
      bubbleKey: bubbleAudioKey(runtime.config, effectiveMode, response.speechText),
    });
  }

  async function peekScreen(auto: boolean) {
    const runtime = session.current;
    if (
      !runtime?.config ||
      runtime.turn ||
      runtime.clearing ||
      sceneBusy ||
      runtime.player.playing ||
      touchBusyRef.current ||
      study.submitting ||
      (auto && (
        autoPeekInFlightRef.current ||
        studyMode ||
        bubbleInteractingRef.current ||
        performance.now() - lastInteractionEndedAt.current < AUTO_PEEK_QUIET_MS
      ))
    ) {
      return;
    }

    const startedIn = await admitOperation(runtime);
    if (startedIn !== runtime.generation.current || !runtime.alive || runtime.turn || runtime.clearing ||
        (auto && autoPeekInFlightRef.current)) return;
    // Automatic screen peek runs silently in the background without locking controls,
    // without showing a "正在看屏幕…" bubble, and without turning the voice button into "思考中…".
    if (auto) {
      const gen = ++autoPeekGenerationRef.current;
      autoPeekInFlightRef.current = true;
      try {
        const response = await commands.captureAndPeekScreen(null, true, startedIn);
        if (
          !runtime.alive ||
          !response ||
          autoPeekGenerationRef.current !== gen ||
          runtime.turn ||
          runtime.clearing ||
          touchBusyRef.current ||
          runtime.player.playing ||
          studyMode ||
          bubbleInteractingRef.current
        ) {
          return;
        }
        setTranscript("");
        setReply(undefined);
        setTouchReaction(undefined);
        setScreenReply(response);
        wakeAvatar(runtime);
        const expressionRevision = setPetExpression(runtime, response.expression ?? "neutral");
        runtime.avatar.playMotion("greet");
        if (runtime.player.unlocked || await runtime.player.tryStartupUnlock().catch(() => false)) {
          if (!runtime.alive || runtime.turn || autoPeekGenerationRef.current !== gen) return;
          const playTurn: Turn = { stage: "playing", mode: "screenPeek", requestedEnd: null, expressionRevision };
          runtime.turn = playTurn;
          setStage("playing");
          try {
            await playSpeech(runtime, playTurn, response.speechText, response.expression, {
              expectedRuby: response.ruby,
              bubbleKey: bubbleAudioKey(runtime.config, "screenPeek", response.speechText),
            });
          } catch {
            // Silent auto-peek speech failure leaves bubble visible without intrusive errors.
          } finally {
            if (isCurrent(runtime, playTurn)) endTurn(runtime);
          }
        } else {
          holdPetExpression(runtime, expressionRevision);
        }
      } catch {
        // Silent auto-peek discards background errors.
      } finally {
        if (runtime.generation.current === startedIn) autoPeekInFlightRef.current = false;
      }
      return;
    }

    // Manual screen peek shows the "正在看屏幕…" feedback bubble and occupies the active turn.
    autoPeekGenerationRef.current++;
    const turn: Turn = { stage: "processing", mode: "screenPeek", requestedEnd: null };
    runtime.turn = turn;
    setPetExpression(runtime, "neutral");
    setStage(turn.stage);
    const audioReady = runtime.player.tryStartupUnlock().catch(() => false);
    try {
      setError("");
      setPeeking(true);
      if (!isCurrent(runtime, turn)) return;
      const response = await commands.captureAndPeekScreen(null, false, startedIn);
      if (!isCurrent(runtime, turn) || !response) return;
      setPeeking(false);
      setTranscript("");
      setReply(undefined);
      setTouchReaction(undefined);
      setScreenReply(response);
      wakeAvatar(runtime);
      turn.expressionRevision = setPetExpression(runtime, response.expression ?? "neutral");
      runtime.avatar.playMotion("greet");
      if (runtime.player.unlocked || await audioReady) {
        if (isCurrent(runtime, turn)) {
          await playSpeech(runtime, turn, response.speechText, response.expression, {
            expectedRuby: response.ruby,
            bubbleKey: bubbleAudioKey(runtime.config, "screenPeek", response.speechText),
          });
        }
      }
    } catch (failure) {
      if (isCurrent(runtime, turn)) reportVoiceFailure(failure);
    } finally {
      if (isCurrent(runtime, turn)) {
        setPeeking(false);
        endTurn(runtime);
      }
    }
  }

  async function replayCurrentBubble() {
    const runtime = session.current;
    if (!runtime?.config || !ready || studyMode) return;
    if (runtime.turn?.stage === "playing" || runtime.player.playing || touchBusyRef.current) {
      touchVoiceRevision.current++;
      runtime.player.stop();
      setPetExpression(runtime, "neutral");
      if (runtime.turn?.stage === "playing") {
        endTurn(runtime);
      }
      setTouchTtsBusy(false);
      return;
    }
    if (runtime.turn || speakLockRef.current) return;
    if (screenReply?.speechText.trim()) {
      await speakWord(screenReply.speechText, "screenPeek", {
        expression: screenReply.expression,
        expectedRuby: screenReply.ruby,
        bubbleKey: bubbleAudioKey(runtime.config, "screenPeek", screenReply.speechText),
      });
    } else if (reply?.response.speechText.trim()) {
      await speakWord(reply.response.speechText, reply.effectiveMode, {
        expression: reply.response.expression,
        expectedRuby: reply.response.ruby,
        bubbleKey: bubbleAudioKey(runtime.config, reply.effectiveMode, reply.response.speechText),
      });
    } else if (touchReaction?.jp.trim()) {
      await speakWord(touchReaction.jp, "chat", {
        expression: touchReaction.expression,
        useCache: true,
        preserveTouchBubble: true,
      });
    }
  }

  useLayoutEffect(() => {
    autoPeek.current = () => void peekScreen(true);
    speakFromBubble.current = (text) => void speakWord(text, "screenPeek");
    replayFromBubble.current = () => void replayCurrentBubble();
    triggerTouch.current = (kind) => handleTouchReaction(kind);
  });

  async function speakWord(
    text: string,
    speechMode: SpeechMode,
    options?: StudySpeechOptions & {
      expression?: string | null;
      useCache?: boolean;
      preserveTouchBubble?: boolean;
      bubbleKey?: string;
    },
  ) {
    const runtime = session.current;
    if (
      !runtime?.config ||
      !canStartTurn ||
      speakLockRef.current ||
      touchBusyRef.current ||
      runtime.turn
    ) {
      return;
    }
    const startedIn = runtime.generation.current;
    speakLockRef.current = true;
    runtime.startupGreeting = undefined;
    const unlock = runtime.player.unlock();
    const turn: Turn = { stage: "playing", mode: speechMode, requestedEnd: null, touchReplay: options?.preserveTouchBubble };
    if (options?.preserveTouchBubble || options?.bubbleKey) {
      autoPeekGenerationRef.current++;
      runtime.turn = turn;
      runtime.player.stop();
      wakeAvatar(runtime);
      setStage("playing");
    } else {
      beginTurn(runtime, turn);
    }
    turn.expressionRevision = setPetExpression(runtime, options?.expression ?? "neutral");
    try {
      await completeTurn(runtime, turn, async () => {
        await unlock;
        if (isCurrent(runtime, turn)) {
          const cached = lastBubbleAudioRef.current;
          if (cached && options?.bubbleKey === cached.key) {
            await runtime.player.playSequence(cached.wavs, async (wav) => wav);
            return;
          }
          await playSpeech(runtime, turn, text, options?.expression ?? null, {
            instructionOverride: options?.instructionOverride,
            expectedRuby: options?.expectedRuby,
            speedScale: options?.speedScale,
            useCache: options?.useCache,
            bubbleKey: options?.bubbleKey,
          });
        }
      });
    } finally {
      if (runtime.generation.current === startedIn) speakLockRef.current = false;
    }
  }

  async function playSpeech(
    runtime: Session,
    turn: Turn,
    text: string,
    expression: string | null = null,
    options?: {
      sceneIdOverride?: string | null;
      instructionOverride?: string;
      expectedRuby?: RubySpan[];
      speedScale?: number;
      useCache?: boolean;
      bubbleKey?: string;
    },
  ) {
    const sentences = splitSpeech(text);
    if (!sentences.length) return;
    const sceneId = options?.sceneIdOverride !== undefined ? options.sceneIdOverride : activeScene;

    setTurnStage(turn, "playing");
    setVoiceNotice("");
    const ruby = speechRuby(text, sentences, options?.expectedRuby);
    const wavs: string[] = [];
    const voiceRevision = touchVoiceRevision.current;
    const completed = await runtime.player.playSequence(sentences, async (sentence, index) => {
      const voiceConfig = turn.touchReplay ? await commands.getConfig() : null;
      const request = await commands.resolveTtsRequest({
        text: sentence,
        mode: turn.mode,
        sceneId,
        expression,
        instructionOverride: options?.instructionOverride ?? null,
        expectedRuby: ruby[index] ?? null,
        useCache: options?.useCache ?? false,
      });
      if (options?.speedScale !== undefined && Number.isFinite(options.speedScale)) {
        const baseSpeed = request.speedScale ?? runtime.config?.tts.speedScale ?? 1.0;
        request.speedScale = clamp(baseSpeed * options.speedScale, 0.5, 2.0);
      }
      const wav = await synthesizeSpeech(runtime, request);
      if (voiceConfig && (!sameVoice(voiceConfig, await commands.getConfig()) ||
          voiceRevision !== touchVoiceRevision.current) && isCurrent(runtime, turn)) {
        runtime.player.stop();
      }
      if (options?.bubbleKey) wavs.push(wav);
      return wav;
    });
    if (completed && options?.bubbleKey && voiceRevision === touchVoiceRevision.current) {
      lastBubbleAudioRef.current = { key: options.bubbleKey, wavs };
    }
  }

  async function completeTurn(runtime: Session, turn: Turn, work: () => Promise<void>) {
    try {
      await work();
    } catch (failure) {
      if (!isCurrent(runtime, turn)) return;
      if (turn.studyReject) {
        turn.studyReject(failure);
      } else {
        reportVoiceFailure(failure, turn.touchReplay);
      }
      if (turn.expressionRevision === undefined || turn.expressionRevision === runtime.expressionRevision) {
        setPetExpression(runtime, "neutral");
      }
    } finally {
      if (isCurrent(runtime, turn)) endTurn(runtime);
    }
  }

  function observeGeneration(runtime: Session, next: string) {
    return runtime.generation.observe(next, () => {
      const old = runtime.turn;
      runtime.turn = null;
      runtime.startupGreeting = undefined;
      runtime.player.stop();
      if (old?.micStart && (old.stage === "starting" || old.stage === "recording" || old.requestedEnd === "cancel")) {
        old.requestedEnd = "cancel";
        void micCommands.run(() => commands.cancelMicRecording()).catch(console.error);
      }
      old?.studyResolve?.(null);
      shortcutTurn.current = null;
      if (!runtime.pendingRecord) recordGesture.current = null;
      autoPeekGenerationRef.current++;
      autoPeekInFlightRef.current = false;
      touchVoiceRevision.current++;
      touchBusyRef.current = speakLockRef.current = bubbleInteractingRef.current = false;
      lastBubbleAudioRef.current = undefined;
      lastInteractionEndedAt.current = performance.now();
      latestBubblePayload.current = { kind: "empty", generation: next };
      setGeneration(next);
      setPetExpression(runtime, "neutral");
      setStage("idle");
      setTouchTtsBusy(false);
      setBubbleInteracting(false);
      setPeeking(false);
      setTranscript("");
      setReply(undefined);
      setScreenReply(undefined);
      setTouchReaction(undefined);
      setAsrElapsedMs(undefined);
      setVoiceNotice("");
      setError("");
    });
  }

  // Read the backend generation at the start of text, recording and capture. This
  // also admits new work correctly when the clear notification is still in transit.
  async function admitOperation(runtime: Session) {
    try {
      const admitted = await commands.getChatGeneration();
      if (runtime.alive && observeGeneration(runtime, admitted)) return admitted;
    } catch (error) {
      if (runtime.alive) setError(errorMessage(error));
    }
  }

  async function clearHistory() {
    const runtime = session.current;
    if (!runtime || runtime.clearing) return;
    runtime.clearing = true;
    setClearing(true);
    try {
      const next = await commands.clearChatHistory();
      if (runtime.alive) observeGeneration(runtime, next);
    } catch (failure) {
      if (runtime.alive) setError(errorMessage(failure));
    } finally {
      runtime.clearing = false;
      if (runtime.alive) setClearing(false);
    }
  }

  function onRecordDown(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0 || recordGesture.current) return;
    const currentStage = session.current?.turn?.stage;
    const startedTurn = !currentStage || currentStage === "playing";
    event.currentTarget.setPointerCapture(event.pointerId);
    recordGesture.current = { pointerId: event.pointerId, startedAt: event.timeStamp, startedTurn };
    if (startedTurn) void startRecording();
  }

  function onRecordEnd(event: PointerEvent<HTMLButtonElement>) {
    const gesture = recordGesture.current;
    if (gesture?.pointerId !== event.pointerId) return;
    recordGesture.current = null;
    if (event.type !== "pointerup") {
      void finishRecording("cancel");
    } else if (!gesture.startedTurn || event.timeStamp - gesture.startedAt >= HOLD_MS) {
      void finishRecording();
    }
  }

  function onAvatarDown(event: PointerEvent<HTMLElement>) {
    const element = event.target as Element;
    const runtime = session.current;
    if (!runtime || (event.button !== 0 && event.button !== 2) || avatarGesture.current ||
        nativeDrag.current || menuOpen.current || (event.button === 2 && runtime.offsetSaving) ||
        element.closest("[data-pet-control]")) return;
    if (host.current && hitAvatar(runtime, host.current, event.clientX, event.clientY, true)) {
      wakeAvatar(runtime);
      event.preventDefault();
      event.currentTarget.setPointerCapture(event.pointerId);
      avatarGesture.current = {
        pointerId: event.pointerId,
        button: event.button,
        x: event.clientX,
        y: event.clientY,
        ratio: window.devicePixelRatio,
        startOffset: runtime.offsetY,
        viewportHeight: Math.max(1, host.current?.clientHeight ?? 1),
        dragging: false,
      };
    }
  }

  const persistStudyCardLayout = useCallback((next: { offsetY?: number; width?: number | null; height?: number | null }) => {
    window.clearTimeout(studyLayoutSaveTimer.current);
    studyLayoutSaveTimer.current = window.setTimeout(() => {
      const runtime = session.current;
      if (!runtime?.alive) return;
      void writePetUi(runtime, (ui) => ({
        ...ui,
        ...(next.offsetY !== undefined ? { studyCardOffsetY: clamp(Math.round(next.offsetY), 0, 900) } : {}),
        ...(next.width !== undefined ? { studyCardWidth: next.width === null ? null : clamp(Math.round(next.width), 220, 640) } : {}),
        ...(next.height !== undefined ? { studyCardHeight: next.height === null ? null : clamp(Math.round(next.height), 160, 720) } : {}),
      })).catch(() => undefined);
    }, 240);
  }, []);

  const clampStudyWidth = useCallback((nextW: number) => {
    const viewport = host.current?.parentElement;
    const maxW = Math.min(640, Math.max(220, (viewport?.clientWidth ?? 420) - 8));
    return clamp(Math.round(nextW), 220, maxW);
  }, []);

  const clampStudyHeight = useCallback((nextH: number) => {
    const viewport = host.current?.parentElement;
    const maxH = Math.min(720, Math.max(160, (viewport?.clientHeight ?? 520) - 8));
    return clamp(Math.round(nextH), 160, maxH);
  }, []);

  function clampDialogOffsetY(nextY: number) {
    const viewport = host.current?.parentElement;
    const panel = dialogEl.current;
    if (!viewport || !panel) return clamp(nextY, 0, 900);
    const maxY = Math.max(0, viewport.clientHeight - panel.offsetHeight - 8);
    return clamp(nextY, 0, maxY);
  }

  function onDialogPointerDown(event: PointerEvent<HTMLDivElement>) {
    if (event.button !== 2) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    dialogDrag.current = {
      pointerId: event.pointerId,
      startY: event.clientY,
      originY: dialogOffsetY,
    };
  }

  function onDialogPointerMove(event: PointerEvent<HTMLDivElement>) {
    const drag = dialogDrag.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    event.stopPropagation();
    setDialogOffsetY(clampDialogOffsetY(drag.originY + (event.clientY - drag.startY)));
  }

  function onDialogPointerEnd(event: PointerEvent<HTMLDivElement>) {
    const drag = dialogDrag.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    event.stopPropagation();
    const finalY = clampDialogOffsetY(drag.originY + (event.clientY - drag.startY));
    dialogDrag.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    setDialogOffsetY(finalY);
    if (studyMode) persistStudyCardLayout({ offsetY: finalY });
  }

  function onStudyResizeDown(edge: "w" | "e" | "s" | "sw" | "se") {
    return (event: PointerEvent<HTMLDivElement>) => {
      if (event.button !== 0 || !studyMode) return;
      const panel = dialogEl.current;
      if (!panel) return;
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget.setPointerCapture(event.pointerId);
      dialogResize.current = {
        pointerId: event.pointerId,
        edge,
        startX: event.clientX,
        startY: event.clientY,
        originW: studyCardSize.width ?? Math.round(panel.offsetWidth),
        originH: studyCardSize.height ?? Math.round(panel.offsetHeight),
        explicitHeight: edge.includes("s") || studyCardSize.height !== undefined,
      };
    };
  }

  function onStudyResizeMove(event: PointerEvent<HTMLDivElement>) {
    const resize = dialogResize.current;
    if (!resize || resize.pointerId !== event.pointerId) return;
    event.preventDefault();
    event.stopPropagation();
    const dx = event.clientX - resize.startX;
    const dy = event.clientY - resize.startY;
    let nextW = resize.originW;
    if (resize.edge.includes("e")) nextW = clampStudyWidth(resize.originW + dx * 2);
    else if (resize.edge.includes("w")) nextW = clampStudyWidth(resize.originW - dx * 2);
    const nextH = resize.explicitHeight
      ? clampStudyHeight(resize.originH + (resize.edge.includes("s") ? dy : 0))
      : undefined;
    setStudyCardSize({ width: nextW, height: nextH });
  }

  function onStudyResizeEnd(event: PointerEvent<HTMLDivElement>) {
    const resize = dialogResize.current;
    if (!resize || resize.pointerId !== event.pointerId) return;
    event.stopPropagation();
    const dx = event.clientX - resize.startX;
    const dy = event.clientY - resize.startY;
    let nextW = resize.originW;
    if (resize.edge.includes("e")) nextW = clampStudyWidth(resize.originW + dx * 2);
    else if (resize.edge.includes("w")) nextW = clampStudyWidth(resize.originW - dx * 2);
    const nextH = resize.explicitHeight
      ? clampStudyHeight(resize.originH + (resize.edge.includes("s") ? dy : 0))
      : undefined;
    dialogResize.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    setStudyCardSize({ width: nextW, height: nextH });
    persistStudyCardLayout({ width: nextW, height: nextH ?? null });
  }

  useEffect(() => {
    const panel = dialogEl.current;
    if (!panel || !studyMode) return;
    const onStudyWheel = (event: WheelEvent) => {
      if (!event.ctrlKey || !event.deltaY) return;
      event.preventDefault();
      event.stopPropagation();
      const factor = event.deltaY < 0 ? 1.07 : 1 / 1.07;
      setStudyCardSize((current) => {
        const baseW = current.width ?? Math.round(panel.offsetWidth || 320);
        const nextW = clampStudyWidth(baseW * factor);
        const nextH = current.height !== undefined
          ? clampStudyHeight(current.height * factor)
          : undefined;
        persistStudyCardLayout({ width: nextW, height: nextH ?? null });
        return { width: nextW, height: nextH };
      });
    };
    panel.addEventListener("wheel", onStudyWheel, { passive: false });
    return () => {
      panel.removeEventListener("wheel", onStudyWheel);
    };
  }, [studyMode, clampStudyWidth, clampStudyHeight, persistStudyCardLayout]);

  useEffect(() => () => window.clearTimeout(studyLayoutSaveTimer.current), []);

  function onAvatarMove(event: PointerEvent<HTMLElement>) {
    const gesture = avatarGesture.current;
    if (gesture?.pointerId !== event.pointerId) return;
    const dy = event.clientY - gesture.y;
    if (!gesture.dragging && Math.hypot(event.clientX - gesture.x, dy) < DRAG_DISTANCE) return;
    gesture.dragging = true;
    if (gesture.button === 0) {
      avatarGesture.current = null;
      nativeDrag.current = true;
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      void commands.beginPetDrag(gesture.x * gesture.ratio, gesture.y * gesture.ratio)
        .catch((failure) => setError(errorMessage(failure)))
        .finally(() => {
          nativeDrag.current = false;
        });
    } else if (session.current) {
      setAvatarOffset(session.current, gesture.startOffset + dy / gesture.viewportHeight);
    }
  }

  function onAvatarEnd(event: PointerEvent<HTMLElement>) {
    const gesture = avatarGesture.current;
    if (gesture?.pointerId !== event.pointerId) return;
    if (event.type === "pointerup") onAvatarMove(event);
    avatarGesture.current = null;
    const runtime = session.current;
    if (!runtime) return;
    if (event.type !== "pointerup") {
      if (gesture.button === 2 && gesture.dragging) {
        setAvatarOffset(runtime, runtime.config?.avatar.offsetY ?? gesture.startOffset);
      }
      return;
    }
    if (gesture.button === 2) {
      if (gesture.dragging) void saveAvatarOffset(runtime);
      else void showAvatarMenu();
    } else if (!gesture.dragging) {
      if (runtime.config?.petUi.touchInteractionEnabled ?? true) {
        const now = performance.now();
        pokeTimestamps.current = pokeTimestamps.current.filter((at) => now - at < POKE_WINDOW_MS);
        pokeTimestamps.current.push(now);
        if (pokeTimestamps.current.length >= POKE_ANNOYED_COUNT) {
          pokeTimestamps.current = [];
          handleTouchReaction("pokeAnnoyed");
        } else {
          const zone = runtime.avatar.hitZone?.(event.clientX, event.clientY) ?? "body";
          handleTouchReaction(zone === "head" ? "tapHead" : zone === "face" ? "tapFace" : "tapBody");
        }
      }
    }
  }

  async function saveAvatarOffset(runtime: Session) {
    const config = runtime.config;
    if (!config || runtime.offsetY === config.avatar.offsetY) return;
    runtime.offsetSaving = true;
    try {
      const saved = await commands.updateConfig({
        ...config,
        avatar: { ...config.avatar, offsetY: runtime.offsetY },
      }, "avatarOffset");
      if (!runtime.alive) return;
      const offsetY = saved.avatar.offsetY ?? 0;
      if (runtime.config) runtime.config.avatar.offsetY = offsetY;
      setAvatarOffset(runtime, offsetY);
    } catch (failure) {
      if (runtime.alive) {
        setAvatarOffset(runtime, runtime.config?.avatar.offsetY ?? 0);
        setError(errorMessage(failure));
      }
    } finally {
      runtime.offsetSaving = false;
    }
  }

  async function showAvatarMenu() {
    if (menuOpen.current) return;
    menuOpen.current = true;
    try {
      await commands.showPetContextMenu();
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      menuOpen.current = false;
    }
  }

  function chooseMode(next: AppMode) {
    modeSelected.current = true;
    setError("");
    setScreenReply(undefined);
    setTouchReaction(undefined);
    const runtime = session.current;
    if (runtime) setPetExpression(runtime, "neutral");
    if (runtime?.turn?.stage === "playing") {
      runtime.player.stop();
      endTurn(runtime);
    }
    setMode(next);
  }

  const transcribing = stage === "processing" && !!session.current?.turn?.micStart;
  const isLocalWhisper = (config?.asr.providerMode ?? "localWhisper") === "localWhisper";
  const recordLabel = micWarmingUp
    ? "预热中…"
    : peeking
      ? "语音输入"
      : !transcribing
        ? stageLabels[stage]
        : asrElapsedMs === undefined
          ? (isLocalWhisper && !whisperWarmed.current ? "加载识别模型…" : "转写中…")
          : `${(asrElapsedMs / 1000).toFixed(2)}s · 思考中…`;
  const modeLocked = clearing || sceneBusy || study.submitting || (stage !== "idle" && stage !== "playing");
  const canStartTurn = ready && !modeLocked;
  const canRecordStudy = !!(study.word || study.pattern) && !study.feedback && !study.submitting;
  const scene = scenes.find(({ id }) => id === activeScene);
  const canSubmit = canStartTurn && !!input.trim();
  const grammarActive = mode === "explain" || config?.companionMode === "studyOnly";
  const studyThemeStyle = useMemo(
    () => resolveBubbleThemeVars(config?.petUi.bubble ?? {}) as CSSProperties,
    [config?.petUi.bubble],
  );

  // Build visible auxiliary menu items in visual order so balanced multi-row partitioning matches
  // the actual rendered order (including studyOnly priority) with fresh click handlers every render.
  const auxItems: Array<{ id: string; fallbackWidth: number; learning?: boolean; node: ReactNode }> = [];
  if (expanded && menu) {
    const bindRef = (id: string) => (el: HTMLElement | null) => {
      auxItemRefs.current[id] = el;
    };
    if (!chatOnly && menu.showModeToggle) {
      auxItems.push({
        id: "modeToggle",
        fallbackWidth: 74,
        node: <button key="modeToggle" ref={bindRef("modeToggle")} type="button" data-pet-control
          disabled={modeLocked || config?.companionMode === "studyOnly"}
          aria-label="语法纠错开关" aria-pressed={grammarActive}
          title="开启后会自动指出日语语法/助词问题并弹出纠错卡片"
          onClick={() => chooseMode(mode === "explain" ? "chat" : "explain")}>
          语法纠错
        </button>,
      });
    }
    if (menu.showSceneButton) {
      auxItems.push({
        id: "scene",
        fallbackWidth: 92,
        node: <select key="scene" ref={bindRef("scene")} className="pet-scene" data-pet-control aria-label="对话场景"
          title={scene ? `${scene.titleJa} · ${scene.descriptionZh}` : "对话场景"}
          value={activeScene ?? ""} disabled={!canStartTurn || !scenes.length}
          onChange={(event) => void changeScene(event.target.value)}>
          <option value="">自由对话</option>
          {scenes.map((preset) => <option key={preset.id} value={preset.id}>{preset.titleZh}</option>)}
        </select>,
      });
    }
    if (!chatOnly && menu.showVocabButton) {
      auxItems.push({
        id: "vocab",
        fallbackWidth: 50,
        learning: true,
        node: <button key="vocab" ref={bindRef("vocab")} type="button" className="pet-learning" data-pet-control
          disabled={modeLocked} aria-pressed={mode === "vocab"}
          onClick={() => chooseMode(mode === "vocab" ? "chat" : "vocab")}>单词</button>,
      });
    }
    if (!chatOnly && menu.showPatternButton) {
      auxItems.push({
        id: "pattern",
        fallbackWidth: 50,
        learning: true,
        node: <button key="pattern" ref={bindRef("pattern")} type="button" className="pet-learning" data-pet-control
          disabled={modeLocked} aria-pressed={mode === "pattern"}
          onClick={() => chooseMode(mode === "pattern" ? "chat" : "pattern")}>句型</button>,
      });
    }
    if (menu.showScreenPeekButton) {
      auxItems.push({
        id: "screenPeek",
        fallbackWidth: 50,
        node: <button key="screenPeek" ref={bindRef("screenPeek")} type="button" data-pet-control title="看一眼屏幕"
          disabled={!canStartTurn || stage !== "idle"} onClick={() => void peekScreen(false)}>看屏</button>,
      });
    }
    if (menu.showTextInputButton) {
      auxItems.push({
        id: "textInput",
        fallbackWidth: 74,
        node: <button key="textInput" ref={bindRef("textInput")} type="button" data-pet-control
          disabled={!!studyMode} aria-expanded={!studyMode && textOpen}
          title={studyMode ? "练习模式下请直接使用上方卡片内输入框" : "展开或收起文字对话框"}
          onClick={() => setTextOpen(!textOpen)}>文字输入</button>,
      });
    }
    if (menu.showSettingsButton) {
      auxItems.push({
        id: "settings",
        fallbackWidth: 50,
        node: <button key="settings" ref={bindRef("settings")} type="button" data-pet-control onClick={() =>
          void commands.openSettingsWindow(null).catch((failure) => setError(errorMessage(failure)))}>设置</button>,
      });
    }
    if (config?.companionMode === "studyOnly") {
      auxItems.sort((a, b) => Number(!!b.learning) - Number(!!a.learning));
    }
  }

  const recordControls = (
    <div key="record" className="pet-toolbar-main">
          <button
            type="button"
            className="pet-record"
            data-pet-control
            data-recording={!studyMode && (stage === "starting" || stage === "recording")}
            disabled={!!studyMode || !ready || micWarmingUp || clearing || sceneBusy || stage === "processing"}
            aria-label={studyMode ? "语音输入" : recordLabel}
            title={studyMode
              ? "练习模式下请使用上方卡片内的语音按钮"
              : micWarmingUp
                ? "常开麦冷启动预热中，请稍候…"
                : "点击开始/结束语音输入，按住松开即可发送"}
            onPointerDown={onRecordDown}
            onPointerUp={onRecordEnd}
            onPointerCancel={onRecordEnd}
            onLostPointerCapture={onRecordEnd}
            onClick={(event) => {
              if (event.detail !== 0) return;
              if (stage === "recording" || stage === "starting") void finishRecording();
              else void startRecording();
            }}
          >
            {studyMode ? "语音输入" : recordLabel}
          </button>
          {!studyMode && (stage === "starting" || stage === "recording") && (
            <button type="button" data-pet-control aria-label="取消语音输入"
              onClick={() => void finishRecording("cancel")}>取消</button>
          )}
        </div>
  );

  const auxIdsKey = auxItems.map((item) => item.id).join(",");
  useLayoutEffect(() => {
    if (!auxItems.length) return;
    const measured: Record<string, number> = {};
    let changed = false;
    for (const item of auxItems) {
      const el = auxItemRefs.current[item.id];
      const w = el ? Math.ceil(el.scrollWidth) : item.fallbackWidth;
      measured[item.id] = Math.max(36, w);
      if (Math.abs((auxWidths[item.id] ?? 0) - measured[item.id]) >= 2) changed = true;
    }
    if (changed) setAuxWidths(measured);
  }, [auxIdsKey, activeScene, menuMaxWidth]);

  const balancedRowIndices = useMemo(() => {
    if (!auxItems.length) return [] as number[][];
    const widths = auxItems.map((item) => auxWidths[item.id] ?? item.fallbackWidth);
    return computeBalancedMenuRows(widths, menuMaxWidth, 4);
  }, [auxIdsKey, auxWidths, menuMaxWidth]);
  const balancedAuxRows = balancedRowIndices.map((indices) => indices.map((idx) => auxItems[idx]).filter(Boolean));

  useLayoutEffect(() => {
    onPushToTalk.current = (pressed) => {
      const runtime = session.current;
      if (!pressed) {
        if (runtime?.pendingRecord?.shortcut || (shortcutTurn.current && runtime?.turn === shortcutTurn.current)) void finishRecording();
        shortcutTurn.current = null;
        return;
      }
      if (!ready || studyMode || micWarmingUp || !runtime || shortcutTurn.current || recordGesture.current) return;
      const previous = runtime.turn;
      void startRecording();
      if (runtime.pendingRecord) runtime.pendingRecord.shortcut = true;
      else if (runtime.turn !== previous && runtime.turn?.micStart) shortcutTurn.current = runtime.turn;
    };
  });

  useEffect(() => {
    let active = true;
    const listener = listen<boolean>("pet-push-to-talk", ({ payload }) => {
      if (active) onPushToTalk.current(payload);
    });
    void listener.catch((failure) => {
      if (active) setError(errorMessage(failure));
    });
    return () => {
      active = false;
      shortcutTurn.current = null;
      void listener.then((unlisten) => unlisten(), () => undefined);
    };
  }, []);

  return (
    <main
      className="pet"
      onMouseDownCapture={(event) => {
        if (event.button !== 1) return;
        event.preventDefault();
        const now = performance.now();
        if (now - lastMiddleClickAt.current < MIDDLE_CLICK_COOLDOWN_MS) return;
        lastMiddleClickAt.current = now;
        const runtime = session.current;
        if (runtime?.config) void writePetUi(runtime, (ui) => ({
          ...ui, menu: { ...ui.menu, collapsed: !ui.menu.collapsed },
        })).catch((failure) => setError(errorMessage(failure)));
      }}
      onAuxClickCapture={(event) => { if (event.button === 1) event.preventDefault(); }}
      onPointerDown={onAvatarDown}
      onPointerMove={onAvatarMove}
      onPointerUp={onAvatarEnd}
      onPointerCancel={onAvatarEnd}
      onLostPointerCapture={onAvatarEnd}
      onContextMenu={(event) => event.preventDefault()}
      onKeyDown={(event) => {
        if (event.key !== "Escape") return;
        if (stage === "starting" || stage === "recording") void finishRecording("cancel");
      }}
    >
      <div className="pet-portrait">
        <div ref={host} className="pet-avatar" aria-label="桌宠立绘，左键轻点互动或拖窗，轻抚头部摸头，右键上下移动立绘，滚轮缩放" />
        <div
          ref={dialogEl}
          className="pet-dialog"
          data-pet-control
          data-study={studyMode ? "true" : undefined}
          title={studyMode ? "右键上下拖动位置，Ctrl+滚轮或拖拽边框调整大小" : undefined}
          onPointerDown={onDialogPointerDown}
          onPointerMove={onDialogPointerMove}
          onPointerUp={onDialogPointerEnd}
          onPointerCancel={onDialogPointerEnd}
          onLostPointerCapture={onDialogPointerEnd}
          style={{
            ...studyThemeStyle,
            "--bubble-opacity": clamp(config?.petUi.bubble.opacity ?? 0.94, 0.35, 1),
            ...(studyMode ? {
              width: studyCardSize.width ? `${studyCardSize.width}px` : undefined,
              height: studyCardSize.height ? `${studyCardSize.height}px` : undefined,
              "--study-font-size": `${clamp(Math.round(((studyCardSize.width ?? Math.min(340, Math.max(240, menuMaxWidth))) / 320) * 13.5 * 10) / 10, 11, 22)}px`,
            } : {}),
            transform: `translate(-50%, ${dialogOffsetY}px)`,
          } as CSSProperties}>
          {resourceHint && <div role="status">
            <p>{resourceHint.message}</p>
            <button type="button" onClick={() => void commands.openSettingsWindow("resources")
              .catch((failure) => setError(errorMessage(failure)))}>打开资源中心</button>
          </div>}
          {!studyMode && showLlmSetup && (
            <div className="grid justify-items-center gap-2">
              <p role="status">请先在设置中填写大模型服务密钥，即可开始对话。</p>
              <button type="button" onClick={() =>
                void commands.openSettingsWindow("llm").catch((failure) => setError(errorMessage(failure)))}>
                前往大模型设置
              </button>
            </div>
          )}
          {studyMode && (
            <>
              <DailyStudyCard
                study={study}
                blocked={!canStartTurn}
                speaking={stage === "playing" || audioPlaying || touchTtsBusy}
                furigana={furigana}
                themeStyle={studyThemeStyle}
                studyVoiceState={session.current?.turn?.studyResolve && stage !== "playing" ? stage : "idle"}
                onStartStudyVoice={captureStudyVoice}
                onStopStudyVoice={() => void finishRecording()}
                onCancelStudyVoice={() => void finishRecording("cancel")}
                onClose={() => chooseMode("chat")}
                speak={(text, options) => void speakWord(text, options?.mode ?? studyMode, options)}
              />
              {(["w", "e", "s", "sw", "se"] as const).map((edge) => (
                <div
                  key={edge}
                  className={`pet-dialog-resize-handle pet-dialog-resize-${edge}`}
                  aria-hidden="true"
                  onPointerDown={onStudyResizeDown(edge)}
                  onPointerMove={onStudyResizeMove}
                  onPointerUp={onStudyResizeEnd}
                  onPointerCancel={onStudyResizeEnd}
                  onLostPointerCapture={onStudyResizeEnd}
                />
              ))}
            </>
          )}
        </div>
      </div>
      {!studyMode && expanded && menu.showTextInputButton && textOpen && (
        <form className="pet-chat-input" data-pet-control style={{ maxWidth: `${chatMaxWidth}px` }} onSubmit={(event) => void submitText(event)}>
          <label className="pet-furigana">
            <input type="checkbox" checked={furigana} onChange={(event) => setFurigana(event.target.checked)} /> 振假名
          </label>
          <button type="button" disabled={!ready || clearing} onClick={() => void clearHistory()}>清空上下文</button>
          <input autoFocus aria-label="对话输入" placeholder="日语或中文"
            value={input} onChange={(event) => setInput(event.target.value)} />
          <button type="submit" disabled={!canSubmit}>发送</button>
        </form>
      )}
      <div
        ref={toolbar}
        className="pet-toolbar"
        aria-label="桌宠菜单"
        data-study={config?.companionMode === "studyOnly"}
        style={{ maxWidth: `${menuMaxWidth}px` }}
      >
        {expanded && balancedAuxRows.length > 0 && (
          <div className="pet-toolbar-aux">
            {balancedAuxRows.map((row, rowIndex) => (
              <div key={rowIndex} className="pet-toolbar-aux-row">
                {row.map((item) => item.node)}
              </div>
            ))}
          </div>
        )}
        {recordControls}
      </div>
    </main>
  );
}
