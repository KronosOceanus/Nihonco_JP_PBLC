import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type FormEvent, type PointerEvent } from "react";
import { AvatarAudioPlayer, splitSpeech } from "../../avatar/audio_player";
import type { AvatarController, AvatarFrameRates } from "../../avatar/controller";
import { Live2dAvatar } from "../../avatar/live2d";
import { FallbackSpriteAvatar } from "../../avatar/sprite";
import {
  commands,
  type AppConfig_Serialize,
  type AppMode,
  type ChatTurnResponse_Serialize,
  type LookupResult_Serialize,
  type MicStatusDto,
  type PetUiConfig_Serialize,
  type ScenePresetDto,
  type ScreenPeekResponse,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { clamp, positionPetDialog, positionPetLookup } from "./dialogLayout";
import { JapaneseText } from "./JapaneseText";
import { DailyStudyCard, useDailyStudy } from "./DailyStudy";

type Stage = "idle" | "starting" | "recording" | "processing" | "playing";
type ChatMode = Extract<AppMode, "chat" | "explain">;
type SpeechMode = AppMode | "screenPeek";

interface Turn {
  stage: Exclude<Stage, "idle">;
  mode: SpeechMode;
  requestedEnd: "submit" | "cancel" | null;
  micStart?: Promise<MicStatusDto>;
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
  offsetSaving: boolean;
  bubbleDraft: { offsetY?: number; scale?: number };
  uiWrites: Promise<void>;
  lastActivity: number;
  avatarHit?: AvatarHit;
  clearing: boolean;
  turn: Turn | null;
  greetingWav?: string;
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
const greetings = [
  ["おはようございます！", "おはよう！ 今日もよろしくね。"],
  ["こんにちは〜", "こんにちは！ 今日もよろしくね。"],
  ["こんばんは！今日もお疲れさま〜", "こんばんは〜。お疲れさまです！"],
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

async function synthesizeSpeech(runtime: Session, request: Parameters<typeof commands.synthesizeTts>[0]) {
  const speech = await commands.synthesizeTts(request);
  if (runtime.config?.tts.mode === "voicevoxBuiltin" && speech.engineId === "mock-tts") {
    await reportUnavailableVoice("voicevoxVvm");
  }
  return speech.wavBase64;
}

const stageLabels: Record<Stage, string> = {
  idle: "录音",
  starting: "连接麦克风…",
  recording: "结束录音",
  processing: "思考中…",
  playing: "打断并录音",
};

function writePetUi(runtime: Session, update: (ui: PetUiConfig_Serialize) => PetUiConfig_Serialize) {
  const write = runtime.uiWrites.then(async () => {
    const latest = await commands.getConfig();
    return commands.updateConfig({ ...latest, petUi: update(latest.petUi) }, "petUi");
  });
  runtime.uiWrites = write.then(() => undefined, () => undefined);
  return write;
}

function greetingText(): string {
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

function playGreetingIfReady(runtime: Session) {
  if (!runtime.alive || runtime.turn || runtime.clearing || !runtime.greetingWav ||
      !runtime.config?.tts.startupGreeting || !runtime.player.unlocked) return Promise.resolve();
  const wav = runtime.greetingWav;
  runtime.greetingWav = undefined;
  return runtime.player.playWavBase64(wav);
}

export function PetPage() {
  const host = useRef<HTMLDivElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const lookupPanel = useRef<HTMLElement>(null);
  const bubbleGesture = useRef<{ pointerId: number; x: number; y: number; offset: number; dragged: boolean } | null>(null);
  const selecting = useRef(false);
  const hoverWrites = useRef(Promise.resolve());
  const dialogFrame = useRef(0);
  const session = useRef<Session | null>(null);
  const onPushToTalk = useRef<(pressed: boolean) => void>(() => undefined);
  const autoPeek = useRef<() => void>(() => undefined);
  const shortcutTurn = useRef<Turn | null>(null);
  const recordGesture = useRef<RecordGesture | null>(null);
  const avatarGesture = useRef<AvatarGesture | null>(null);
  const nativeDrag = useRef(false);
  const menuOpen = useRef(false);
  const lookupRevision = useRef(0);
  const modeSelected = useRef(false);
  const [ready, setReady] = useState(false);
  const [stage, setStage] = useState<Stage>("idle");
  const [error, setError] = useState("");
  const [avatarError, setAvatarError] = useState("");
  const [transcript, setTranscript] = useState("");
  const [selectedMode, setMode] = useState<AppMode>("chat");
  const [input, setInput] = useState("");
  const [furigana, setFurigana] = useState(true);
  const [clearing, setClearing] = useState(false);
  const [reply, setReply] = useState<{ mode: ChatMode; response: ChatTurnResponse_Serialize }>();
  const [screenReply, setScreenReply] = useState<ScreenPeekResponse>();
  const [peeking, setPeeking] = useState(false);
  const [autoPeekInterval, setAutoPeekInterval] = useState<number>();
  const [lookup, setLookup] = useState<{
    query: string;
    result?: LookupResult_Serialize;
    error?: string;
    enriching?: boolean;
  }>();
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
      const panel = dialog.current;
      const viewport = host.current?.parentElement;
      if (!panel?.childElementCount || !viewport) return;
      const bounds = viewport.getBoundingClientRect();
      const runtime = session.current;
      const bubble = runtime?.config?.petUi.bubble;
      const head = runtime?.avatar.getHeadBounds() ?? bounds;
      const scale = clamp(runtime?.bubbleDraft.scale ?? bubble?.scale ?? 1, 0.7, 1.8);
      const size = bubble?.fontSizeMode === "manual" ? bubble.fontSizePx : 14 * scale;
      panel.style.fontSize = `${size}px`;
      panel.style.setProperty("--bubble-scale", String(scale));
      positionPetDialog(panel, bounds, head, runtime?.bubbleDraft.offsetY ?? bubble?.offsetY ?? 0, scale);
      if (lookupPanel.current) positionPetLookup(lookupPanel.current, bounds, panel.getBoundingClientRect());
    });
  }, []);

  const setAvatarOffset = useCallback((runtime: Session, offsetY: number) => {
    runtime.offsetY = Math.max(-0.30, Math.min(0.72, offsetY));
    runtime.avatar.setOffsetY(runtime.offsetY);
    scheduleDialog();
  }, [scheduleDialog]);

  const saveBubble = useCallback((runtime: Session, key: "offsetY" | "scale", value: number) => {
    const previous = runtime.config;
    void writePetUi(runtime, (ui) => ({ ...ui, bubble: { ...ui.bubble, [key]: value } })).then((saved) => {
      if (previous && runtime.config === previous) runtime.config = saved;
    }).catch((failure) => {
      if (runtime.alive) setError(errorMessage(failure));
    }).finally(() => {
      if (runtime.bubbleDraft[key] === value) delete runtime.bubbleDraft[key];
      if (runtime.alive) scheduleDialog();
    });
  }, [scheduleDialog]);

  useLayoutEffect(scheduleDialog, [config, screenReply, resourceHint, error, avatarError, transcript, reply, lookup, furigana, showLlmSetup, mode, scheduleDialog]);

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
      config: null,
      offsetY: 0,
      offsetSaving: false,
      bubbleDraft: {},
      uiWrites: Promise.resolve(),
      lastActivity: performance.now(),
      clearing: false,
      turn: null,
    };
    session.current = runtime;
    void fallback.mount(container).then(scheduleDialog).catch(report);
    const dialogObserver = new ResizeObserver(scheduleDialog);
    dialogObserver.observe(container);
    dialogObserver.observe(dialog.current!);
    runtime.player.onMouth((rms) => runtime.avatar.setMouth(rms));
    runtime.player.onPlaying((playing) => {
      if (playing) runtime.avatar.setActive?.(true);
    });
    const listeners: Promise<() => void>[] = [];
    let configRevision = 0;
    let avatarRevision = 0;
    let avatarKey = "";
    let avatarReady = Promise.resolve();
    let startupStarted = false;
    let candidate: Live2dAvatar | undefined;

    let frameRates: AvatarFrameRates = [60, 30];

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

    const prepareStartupVoice = async (tts: AppConfig_Serialize["tts"]) => {
      if (tts.preloadOnStartup) {
        try {
          await commands.preloadTts(tts.speakerId);
        } catch (failure) {
          console.error(failure);
        }
      }
      if (!runtime.alive || !tts.startupGreeting || !runtime.config?.tts.startupGreeting) return;
      const request = await commands.resolveTtsRequest({ text: greetingText(), mode: "chat", sceneId: null, expression: null });
      const wav = await synthesizeSpeech(runtime, request);
      await avatarReady;
      if (!runtime.alive || !runtime.config?.tts.startupGreeting) return;
      runtime.greetingWav = wav;
      if (!runtime.turn && await runtime.player.tryStartupUnlock()) await playGreetingIfReady(runtime);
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
        runtime.config = config;
        setConfig(config);
        setAutoPeekInterval(config.screenPeek.autoEnabled ? config.screenPeek.autoIntervalMins : undefined);
        if (config.llm.apiKey.trim()) setShowLlmSetup(false);
        frameRates = rates;
        runtime.avatar.setFrameRates?.(rates);
        candidate?.setFrameRates(rates);
        if (!modeSelected.current) setMode(config.mode);
        if (avatarGesture.current?.button !== 2 && !runtime.offsetSaving) {
          setAvatarOffset(runtime, config.avatar.offsetY ?? 0);
        }
        if (!config.tts.startupGreeting) runtime.greetingWav = undefined;
        const { mode, cubismCorePath, live2dModelPath, scale } = config.avatar;
        const nextAvatar = JSON.stringify([mode, cubismCorePath, live2dModelPath, scale]);
        if (nextAvatar !== avatarKey) {
          avatarKey = nextAvatar;
          avatarReady = loadAvatar(config.avatar, ++avatarRevision);
        }
        setReady(true);
        if (!startupStarted) {
          startupStarted = true;
          void prepareStartupVoice(config.tts).catch((failure) => {
            if (runtime.alive) reportVoiceFailure(failure);
          });
        }
      } catch (failure) {
        report(failure);
      }
    };
    for (const event of ["pet-config-updated", "pet-ui-config-updated"]) {
      listeners.push(listen(event, () => { if (runtime.alive) void loadConfig(); }));
    }
    void Promise.allSettled(listeners).then((results) => {
      if (!runtime.alive) return;
      for (const result of results) if (result.status === "rejected") report(result.reason);
      void loadConfig();
    });
    window.addEventListener("pointerdown", onInteraction, true);
    window.addEventListener("keydown", onInteraction, true);

    let zoomPending = 0;
    let zoomSending = false;
    let bubbleZoomTimer = 0;
    const onWheel = async (event: WheelEvent) => {
      if (event.deltaY && dialog.current?.contains(event.target as Node)) {
        event.preventDefault();
        event.stopPropagation();
        const bubble = runtime.config?.petUi.bubble;
        if (!bubble) return;
        const current = runtime.bubbleDraft.scale ?? bubble.scale ?? 1;
        const unit = event.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? 0.0015 : 0.08;
        const scale = clamp(current * Math.exp(clamp(-event.deltaY * unit, -0.25, 0.25)), 0.7, 1.8);
        if (scale === current) return;
        runtime.bubbleDraft.scale = scale;
        scheduleDialog();
        clearTimeout(bubbleZoomTimer);
        bubbleZoomTimer = window.setTimeout(() => {
          bubbleZoomTimer = 0;
          saveBubble(runtime, "scale", scale);
        }, 180);
        return;
      }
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
          await commands.zoomPetWindow(Math.exp(amount));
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
    const clearSelectionLock = () => { selecting.current = false; };
    const onVisibility = () => {
      if (document.hidden) {
        clearSelectionLock();
        setHover(false, true);
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("pointerup", clearSelectionLock, true);
    window.addEventListener("pointercancel", clearSelectionLock, true);
    window.addEventListener("blur", clearSelectionLock);
    let pollFailed = false;
    const pickCursorTarget = async () => {
      try {
        if (nativeDrag.current) {
          ignoring = undefined;
          setHover(false);
        } else {
          const [physicalX, physicalY] = await commands.getPetCursorPosition();
          if (!runtime.alive) return;
          const ratio = window.devicePixelRatio;
          const x = (physicalX ?? -ratio) / ratio;
          const y = (physicalY ?? -ratio) / ratio;
          if (!cursor || Math.hypot(x - cursor.x, y - cursor.y) >= 1) {
            cursor = { x, y };
            wakeAvatar(runtime);
          }
          runtime.avatar.setLookTarget(x, y);
          const control = document.elementFromPoint(x, y)?.closest("[data-pet-control]");
          const onAvatar = !control && x >= 0 && y >= 0 && hitAvatar(runtime, container, x, y);
          setHover(!document.hidden && !menuOpen.current && onAvatar);
          const locked = avatarGesture.current || bubbleGesture.current || selecting.current || recordGesture.current || menuOpen.current;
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
      clearTimeout(timer);
      dialogObserver.disconnect();
      cancelAnimationFrame(dialogFrame.current);
      dialogFrame.current = 0;
      for (const listener of listeners) void listener.then((stop) => stop(), () => {});
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("pointerup", clearSelectionLock, true);
      window.removeEventListener("pointercancel", clearSelectionLock, true);
      window.removeEventListener("blur", clearSelectionLock);
      clearSelectionLock();
      bubbleGesture.current = null;
      setHover(false, true);
      if (bubbleZoomTimer && runtime.bubbleDraft.scale !== undefined) {
        clearTimeout(bubbleZoomTimer);
        saveBubble(runtime, "scale", runtime.bubbleDraft.scale);
      }
      window.removeEventListener("pointerdown", onInteraction, true);
      window.removeEventListener("keydown", onInteraction, true);
      container.parentElement?.removeEventListener("wheel", onWheel);
      candidate?.dispose();
      runtime.avatar.dispose();
      const turn = runtime.turn;
      if (turn?.micStart && (turn.stage === "starting" || turn.stage === "recording")) {
        void turn.micStart.then(() => commands.cancelMicRecording()).catch(report);
      }
      void runtime.player.dispose().catch(report);
    };
  }, [scheduleDialog, setAvatarOffset, saveBubble]);

  function setTurnStage(turn: Turn, next: Turn["stage"]) {
    turn.stage = next;
    setStage(next);
  }

  function isCurrent(runtime: Session, turn: Turn): boolean {
    return runtime.alive && runtime.turn === turn;
  }

  function closeLookup() {
    lookupRevision.current++;
    setLookup(undefined);
  }

  async function lookupWord(query: string) {
    if (window.getSelection()?.toString().trim()) return;
    const revision = ++lookupRevision.current;
    setLookup({ query });
    try {
      const result = await commands.lookupWord(query);
      if (lookupRevision.current === revision) setLookup({ query, result });
    } catch (failure) {
      if (lookupRevision.current === revision) setLookup({ query, error: errorMessage(failure) });
    }
  }

  async function enrichLookup() {
    if (!lookup?.result || lookup.enriching) return;
    const revision = ++lookupRevision.current;
    setLookup({ ...lookup, enriching: true, error: undefined });
    try {
      const result = await commands.enrichWord(lookup.query);
      if (lookupRevision.current === revision) setLookup({ query: lookup.query, result });
    } catch (failure) {
      if (lookupRevision.current === revision) setLookup({ ...lookup, error: errorMessage(failure), enriching: false });
    }
  }

  async function changeScene(id: string) {
    setSceneBusy(true);
    setError("");
    try {
      setActiveScene(await commands.setActiveScene(id || null));
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setSceneBusy(false);
    }
  }

  function beginTurn(runtime: Session, turn: Turn, text = "") {
    runtime.turn = turn;
    setAsrElapsedMs(undefined);
    setResourceHint(undefined);
    runtime.player.stop();
    wakeAvatar(runtime);
    setError("");
    if (turn.mode === "chat" || turn.mode === "explain") {
      setTranscript(text);
      setReply(undefined);
      setScreenReply(undefined);
      closeLookup();
    }
    setStage(turn.stage);
  }

  function reportVoiceFailure(failure: unknown) {
    if (failure instanceof MissingVoiceModel) setResourceHint(failure);
    else setError(errorMessage(failure));
  }

  function endTurn(runtime: Session) {
    runtime.turn = null;
    setStage("idle");
    void playGreetingIfReady(runtime).catch((failure) => {
      if (runtime.alive && !runtime.turn) setError(errorMessage(failure));
    });
  }

  async function startRecording(): Promise<void> {
    const runtime = session.current;
    if (!runtime?.config || runtime.clearing || sceneBusy || (runtime.turn && runtime.turn.stage !== "playing")) return;
    if (studyMode && !canRecordStudy) return;
    const voiceReady = commands.getAppHealth().then((health) => {
      if (health.asr.kind === "mock") return reportUnavailableVoice("whisperModel");
    });
    if (!studyMode && !runtime.config.llm.apiKey.trim()) {
      setShowLlmSetup(true);
      void voiceReady.catch((failure) => { if (runtime.alive) reportVoiceFailure(failure); });
      return;
    }
    const unlock = runtime.player.unlock();
    const micStart = voiceReady.then(() => commands.startMicRecording());
    const turn: Turn = { stage: "starting", mode, requestedEnd: null, micStart };
    beginTurn(runtime, turn);
    runtime.avatar.setExpression("listening");
    try {
      await Promise.all([unlock, micStart]);
      if (!isCurrent(runtime, turn)) return;
      setTurnStage(turn, "recording");
      if (turn.requestedEnd) void finishRecording(turn.requestedEnd);
    } catch (failure) {
      await micStart.then(() => {
        if (isCurrent(runtime, turn)) return commands.cancelMicRecording();
      }, () => undefined).catch(console.error);
      if (!isCurrent(runtime, turn)) return;
      reportVoiceFailure(failure);
      runtime.avatar.setExpression("neutral");
      endTurn(runtime);
    }
  }

  async function finishRecording(action: "submit" | "cancel" = "submit"): Promise<void> {
    const runtime = session.current;
    const turn = runtime?.turn;
    const config = runtime?.config;
    if (!runtime || !turn || !config) return;
    if (turn.stage === "starting") {
      turn.requestedEnd = action;
      return;
    }
    if (turn.stage !== "recording") return;
    setTurnStage(turn, "processing");
    await completeTurn(runtime, turn, async () => {
      if (action === "cancel") {
        await commands.cancelMicRecording();
        if (isCurrent(runtime, turn)) runtime.avatar.setExpression("neutral");
        return;
      }
      const recording = await commands.stopMicAndTranscribe({
        language: turn.mode === "vocab" ? "zh" : turn.mode === "pattern" ? "ja" : config.asr.language,
        translate: false,
      });
      if (!isCurrent(runtime, turn)) return;
      const { asr } = recording;
      if (asr.backend.kind === "mock") await reportUnavailableVoice("whisperModel");
      if (!asr.text.trim()) throw new Error("没有识别到内容，请再试一次");
      if (turn.mode === "vocab" || turn.mode === "pattern") {
        study.setAnswer(asr.text.trim());
        runtime.avatar.setExpression("neutral");
      } else {
        setAsrElapsedMs(asr.elapsedMs);
        setTranscript(asr.text);
        await respond(runtime, turn, asr.text, recording.durationMs);
      }
    });
  }

  async function submitText(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (mode === "vocab" || mode === "pattern") {
      if (canStartTurn) await study.submit("answer");
      return;
    }
    const runtime = session.current;
    const text = input.trim();
    if (!text || !runtime?.config || runtime.clearing || sceneBusy ||
        (runtime.turn && runtime.turn.stage !== "playing")) return;
    const unlock = runtime.player.unlock();
    const turn: Turn = { stage: "processing", mode, requestedEnd: null };
    beginTurn(runtime, turn, text);
    runtime.avatar.setExpression("neutral");
    setInput("");
    await completeTurn(runtime, turn, async () => {
      await unlock;
      if (isCurrent(runtime, turn)) await respond(runtime, turn, text);
    });
  }

  async function respond(runtime: Session, turn: Turn, userText: string, audioDurationMs?: number) {
    const chatMode = runtime.config?.companionMode === "chatOnly" ? "chat" : turn.mode;
    if (chatMode !== "chat" && chatMode !== "explain") return;
    const response = await commands.runChatTurn({ mode: chatMode, userText, audioDurationMs });
    if (!isCurrent(runtime, turn)) return;
    setReply({ mode: chatMode, response });
    wakeAvatar(runtime);
    runtime.avatar.setExpression(response.expression ?? "neutral");
    runtime.avatar.playMotion("greet");
    await playSpeech(runtime, turn, response.speechText, response.expression);
  }

  async function peekScreen(auto: boolean) {
    const runtime = session.current;
    if (!runtime?.config || runtime.turn || runtime.clearing || sceneBusy || runtime.player.playing ||
        study.submitting || (auto && studyMode)) return;
    const turn: Turn = { stage: "processing", mode: "screenPeek", requestedEnd: null };
    runtime.turn = turn;
    setStage(turn.stage);
    const audioReady = auto ? undefined : runtime.player.tryStartupUnlock().catch(() => false);
    try {
      if (!auto) {
        setError("");
        setPeeking(true);
      }
      if (!isCurrent(runtime, turn)) return;
      const response = await commands.captureAndPeekScreen(null, auto);
      if (!isCurrent(runtime, turn) || !response) return;
      setPeeking(false);
      setTranscript("");
      setReply(undefined);
      setScreenReply(response);
      closeLookup();
      wakeAvatar(runtime);
      runtime.avatar.setExpression(response.expression ?? "neutral");
      runtime.avatar.playMotion("greet");
      if (runtime.player.unlocked || await (audioReady ?? runtime.player.tryStartupUnlock())) {
        if (isCurrent(runtime, turn)) await playSpeech(runtime, turn, response.speechText, response.expression);
      }
    } catch (failure) {
      if (!auto && isCurrent(runtime, turn)) reportVoiceFailure(failure);
    } finally {
      if (isCurrent(runtime, turn)) {
        setPeeking(false);
        endTurn(runtime);
      }
    }
  }

  useLayoutEffect(() => {
    autoPeek.current = () => void peekScreen(true);
  });

  async function speakWord(text: string, speechMode: SpeechMode) {
    const runtime = session.current;
    if (!runtime?.config || !canStartTurn || (speechMode === "screenPeek" && runtime.turn)) return;
    const unlock = runtime.player.unlock();
    const turn: Turn = { stage: "playing", mode: speechMode, requestedEnd: null };
    beginTurn(runtime, turn);
    runtime.avatar.setExpression("neutral");
    await completeTurn(runtime, turn, async () => {
      await unlock;
      if (isCurrent(runtime, turn)) await playSpeech(runtime, turn, text);
    });
  }

  async function playSpeech(runtime: Session, turn: Turn, text: string, expression: string | null = null) {
    const sentences = splitSpeech(text);
    if (!sentences.length) return;
    const sceneId = activeScene;

    setTurnStage(turn, "playing");
    await runtime.player.playSequence(sentences, async (sentence) => {
      const request = await commands.resolveTtsRequest({ text: sentence, mode: turn.mode, sceneId, expression });
      return synthesizeSpeech(runtime, request);
    });
  }

  async function completeTurn(runtime: Session, turn: Turn, work: () => Promise<void>) {
    try {
      await work();
    } catch (failure) {
      if (!isCurrent(runtime, turn)) return;
      reportVoiceFailure(failure);
      runtime.avatar.setExpression("neutral");
    } finally {
      if (isCurrent(runtime, turn)) endTurn(runtime);
    }
  }

  async function clearHistory() {
    const runtime = session.current;
    if (!runtime || runtime.clearing || (runtime.turn && runtime.turn.stage !== "playing")) return;
    runtime.clearing = true;
    runtime.turn = null;
    runtime.player.stop();
    runtime.avatar.setExpression("neutral");
    setStage("idle");
    setClearing(true);
    setError("");
    try {
      await commands.clearChatHistory();
      if (runtime.alive) {
        setTranscript("");
        setReply(undefined);
        setScreenReply(undefined);
        closeLookup();
      }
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
        .finally(() => { nativeDrag.current = false; });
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
      runtime.avatar.tap();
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

  function onBubbleDown(event: PointerEvent<HTMLDivElement>) {
    if (event.button === 0) {
      selecting.current = !!config?.petUi.bubble.allowTextSelect;
      return;
    }
    const runtime = session.current;
    if (event.button !== 2 || !runtime?.config || bubbleGesture.current) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    bubbleGesture.current = {
      pointerId: event.pointerId, x: event.clientX, y: event.clientY, dragged: false,
      offset: runtime.bubbleDraft.offsetY ?? runtime.config.petUi.bubble.offsetY ?? 0,
    };
  }

  function onBubbleMove(event: PointerEvent<HTMLDivElement>) {
    const gesture = bubbleGesture.current;
    const runtime = session.current;
    if (!runtime || gesture?.pointerId !== event.pointerId) return;
    const dy = event.clientY - gesture.y;
    if (!gesture.dragged && Math.hypot(event.clientX - gesture.x, dy) <= DRAG_DISTANCE) return;
    gesture.dragged = true;
    runtime.bubbleDraft.offsetY = clamp(gesture.offset + dy, -240, 320);
    scheduleDialog();
  }

  function onBubbleEnd(event: PointerEvent<HTMLDivElement>) {
    const gesture = bubbleGesture.current;
    const runtime = session.current;
    if (!runtime || gesture?.pointerId !== event.pointerId) return;
    if (event.type === "pointerup") onBubbleMove(event);
    bubbleGesture.current = null;
    if (event.type !== "pointerup") {
      if (gesture.dragged) delete runtime.bubbleDraft.offsetY;
      scheduleDialog();
    } else if (!gesture.dragged) {
      void showAvatarMenu();
    } else if (runtime.bubbleDraft.offsetY !== undefined) {
      saveBubble(runtime, "offsetY", runtime.bubbleDraft.offsetY);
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
    closeLookup();
    setError("");
    setScreenReply(undefined);
    const runtime = session.current;
    if (runtime?.turn?.stage === "playing") {
      runtime.player.stop();
      runtime.avatar.setExpression("neutral");
      endTurn(runtime);
    }
    setMode(next);
  }

  const transcribing = stage === "processing" && !!session.current?.turn?.micStart;
  const recordLabel = peeking ? "录音" : !transcribing ? stageLabels[stage] :
    asrElapsedMs === undefined ? "转写中…" : `${(asrElapsedMs / 1000).toFixed(2)}s · 思考中…`;
  const response = reply?.response;
  const correction = !chatOnly && (reply?.mode === "explain" || config?.companionMode === "studyOnly")
    ? response?.correction : undefined;
  const modeLocked = clearing || sceneBusy || study.submitting || (stage !== "idle" && stage !== "playing");
  const canStartTurn = ready && !modeLocked;
  const canRecordStudy = !!(study.word || study.pattern) && !study.feedback && !study.submitting;
  const scene = scenes.find(({ id }) => id === activeScene);
  const answer = studyMode ? study.answer : input;
  const canSubmit = canStartTurn && !!answer.trim() && (!studyMode || canRecordStudy);

  useLayoutEffect(() => {
    onPushToTalk.current = (pressed) => {
      const runtime = session.current;
      if (!pressed) {
        if (shortcutTurn.current && runtime?.turn === shortcutTurn.current) void finishRecording();
        shortcutTurn.current = null;
        return;
      }
      if (!ready || !runtime || shortcutTurn.current || recordGesture.current) return;
      const previous = runtime.turn;
      void startRecording();
      if (runtime.turn !== previous && runtime.turn?.micStart) shortcutTurn.current = runtime.turn;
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
        if (lookup) closeLookup();
        else if (stage === "starting" || stage === "recording") void finishRecording("cancel");
      }}
    >
      <div className="pet-portrait">
        <div ref={host} className="pet-avatar" aria-label="桌宠立绘，左键拖窗，右键上下移动立绘，滚轮缩放" />
        <div ref={dialog} className="pet-dialog" data-pet-control
          style={{ userSelect: config?.petUi.bubble.allowTextSelect ? "text" : "none",
            "--bubble-opacity": clamp(config?.petUi.bubble.opacity ?? 0.94, 0.35, 1),
          } as CSSProperties}
          onPointerDown={onBubbleDown} onPointerMove={onBubbleMove} onPointerUp={onBubbleEnd}
          onPointerCancel={onBubbleEnd} onLostPointerCapture={onBubbleEnd}>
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
          {(error || avatarError) && <p className="pet-error" role="alert">{error || avatarError}</p>}
          {peeking && <p className="pet-peeking" role="status">正在看屏幕…</p>}
          {screenReply && (
            <div className="pet-reply" aria-live="polite">
              <p><JapaneseText text={screenReply.replyJp} ruby={screenReply.ruby} showFurigana={furigana} onLookup={lookupWord} /></p>
              <p className="pet-translation">{screenReply.replyZh}</p>
              {screenReply.vocabPicks.length > 0 && (
                <ul className="pet-screen-words" aria-label="画面词卡">
                  {screenReply.vocabPicks.slice(0, 2).map((word, index) => (
                    <li key={`${word.jp}-${index}`}>
                      <button type="button" className="pet-screen-word" onClick={() => void lookupWord(word.jp)} aria-label={`查词 ${word.jp}`}>
                        <span lang="ja"><strong>{word.jp}</strong> {word.reading}</span>
                        <span>{word.zh}</span>
                        {word.noteZh && <small>{word.noteZh}</small>}
                      </button>
                      <button type="button" disabled={stage !== "idle"} aria-label={`朗读 ${word.jp}`}
                        onClick={() => void speakWord(word.jp, "screenPeek")}>朗读</button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
          {studyMode && <DailyStudyCard study={study} blocked={!canStartTurn} speak={(text) => void speakWord(text, studyMode)} />}
          {!studyMode && transcript && <p className="pet-transcript">{transcript}</p>}
          {!studyMode && response?.echoJp && (
            <div className="pet-echo">
              <p className="pet-card-label">更自然的日语说法</p>
              <p lang="ja">{response.echoJp}</p>
            </div>
          )}
          {!studyMode && response && (
            <div className="pet-reply" aria-live="polite">
              <p><JapaneseText text={response.replyJp} ruby={response.ruby} showFurigana={furigana} onLookup={lookupWord} /></p>
              {response.replyZh && <p className="pet-translation">{response.replyZh}</p>}
            </div>
          )}
          {!studyMode && correction && (
            <div className="pet-correction">
              <p className="pet-card-label">纠错</p>
              <p lang="ja" className="pet-original">{correction.original}</p>
              <p>
                <span aria-hidden="true">→ </span>
                <JapaneseText text={correction.corrected} ruby={correction.ruby} showFurigana={furigana} onLookup={lookupWord} />
              </p>
              <p className="pet-translation">{correction.explanationZh}</p>
            </div>
          )}
        </div>
        {lookup && (
          <aside ref={lookupPanel} className="pet-lookup" aria-label="查词结果" data-pet-control>
            <div className="pet-lookup-heading">
              <strong lang="ja">{lookup.result?.baseForm ?? lookup.query}</strong>
              <div className="pet-lookup-actions">
                {lookup.result && (
                  <button type="button" className="pet-enrich" disabled={lookup.enriching || !lookup.result.glossZh.length}
                    onClick={() => void enrichLookup()}>
                    {lookup.enriching ? "生成中…" : lookup.result.examples.length ? "换一句" : "AI 补例句"}
                  </button>
                )}
                <button type="button" className="pet-lookup-close" onClick={closeLookup} aria-label="关闭查词">×</button>
              </div>
            </div>
            <div aria-live="polite">
              {lookup.result ? (
                <>
                  <p className="pet-lookup-meta">
                    <span lang="ja">{lookup.result.readingKana}</span>
                    {lookup.result.jlptLevel && <span>{lookup.result.jlptLevel}</span>}
                    <span>{lookup.result.inWordbook ? "已在词本" : "未收录"}</span>
                  </p>
                  <p>{lookup.result.glossZh.join("；") || "暂无中文释义"}</p>
                  {lookup.error && <p className="pet-study-error" role="alert">{lookup.error}</p>}
                  {lookup.result.examples.map((example, index) => (
                    <div className="pet-example" key={index}>
                      <p><JapaneseText text={example.jp} ruby={example.ruby} showFurigana={furigana} /></p>
                      <p className="pet-translation">{example.zh}</p>
                    </div>
                  ))}
                </>
              ) : <p>{lookup.error ?? "查词中…"}</p>}
            </div>
          </aside>
        )}
      </div>
      {expanded && menu.showTextInputButton && textOpen && (
        <form className="pet-chat-input" data-pet-control onSubmit={(event) => void submitText(event)}>
          <label className="pet-furigana">
            <input type="checkbox" checked={furigana} onChange={(event) => setFurigana(event.target.checked)} /> 振假名
          </label>
          {!studyMode && <button type="button" disabled={!canStartTurn} onClick={() => void clearHistory()}>清空上下文</button>}
          <input autoFocus aria-label={studyMode ? "练习答案" : "对话输入"}
            placeholder={studyMode === "vocab" ? "中文释义" : studyMode === "pattern" ? "用这个句型造句" : "日语或中文"}
            value={answer} disabled={!!studyMode && !canRecordStudy}
            onChange={(event) => studyMode ? study.setAnswer(event.target.value) : setInput(event.target.value)} />
          <button type="submit" disabled={!canSubmit}>{studyMode ? "提交" : "发送"}</button>
          {studyMode === "vocab" && <button type="button" disabled={!canStartTurn || !canRecordStudy}
            onClick={() => void study.submit("skip")}>跳过</button>}
        </form>
      )}
      <div className="pet-toolbar" aria-label="桌宠菜单" data-study={config?.companionMode === "studyOnly"}>
        <button
          type="button"
          className="pet-record"
          data-pet-control
          data-recording={stage === "starting" || stage === "recording"}
          disabled={!ready || clearing || sceneBusy || stage === "processing" || (!!studyMode && !canRecordStudy)}
          aria-label={recordLabel}
          title={studyMode ? "录音转写后填入答案" : "点击开始或结束录音，按住录音时松开即可提交"}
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
          {recordLabel}
        </button>
        {expanded && <>
          {!chatOnly && menu.showModeToggle && <button type="button" data-pet-control
            disabled={modeLocked} aria-label="聊天与讲解切换" aria-pressed={mode === "explain"}
            onClick={() => chooseMode(mode === "chat" ? "explain" : "chat")}>
            {mode === "explain" ? "讲解" : "聊天"}
          </button>}
          {menu.showSceneButton && <select className="pet-scene" data-pet-control aria-label="对话场景"
            title={scene ? `${scene.titleJa} · ${scene.descriptionZh}` : "对话场景"}
            value={activeScene ?? ""} disabled={!canStartTurn || !scenes.length}
            onChange={(event) => void changeScene(event.target.value)}>
            <option value="">自由对话</option>
            {scenes.map((preset) => <option key={preset.id} value={preset.id}>{preset.titleZh}</option>)}
          </select>}
          {!chatOnly && menu.showVocabButton && <button type="button" className="pet-learning" data-pet-control
            disabled={modeLocked} aria-pressed={mode === "vocab"}
            onClick={() => chooseMode(mode === "vocab" ? "chat" : "vocab")}>单词</button>}
          {!chatOnly && menu.showPatternButton && <button type="button" className="pet-learning" data-pet-control
            disabled={modeLocked} aria-pressed={mode === "pattern"}
            onClick={() => chooseMode(mode === "pattern" ? "chat" : "pattern")}>句型</button>}
          {menu.showScreenPeekButton && <button type="button" data-pet-control title="看一眼屏幕"
            disabled={!canStartTurn || stage !== "idle"} onClick={() => void peekScreen(false)}>看屏</button>}
          {menu.showTextInputButton && <button type="button" data-pet-control aria-expanded={textOpen}
            onClick={() => setTextOpen(!textOpen)}>文字输入</button>}
          {menu.showSettingsButton && <button type="button" data-pet-control onClick={() =>
            void commands.openSettingsWindow(null).catch((failure) => setError(errorMessage(failure)))}>设置</button>}
        </>}
      </div>
    </main>
  );
}
