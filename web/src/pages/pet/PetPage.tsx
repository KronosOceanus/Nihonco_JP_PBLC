import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent, type PointerEvent } from "react";
import { AvatarAudioPlayer, splitSpeech } from "../../avatar/audio_player";
import type { AvatarController, AvatarFrameRates } from "../../avatar/controller";
import { Live2dAvatar } from "../../avatar/live2d";
import { FallbackSpriteAvatar } from "../../avatar/sprite";
import {
  commands,
  type AppConfig_Serialize,
  type AppMode,
  type AsrBackendInfo_Serialize,
  type AsrBackendKind,
  type ChatTurnResponse_Serialize,
  type LookupResult_Serialize,
  type MicStatusDto,
  type ScenePresetDto,
  type ScreenPeekResponse,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { positionPetDialog, positionPetLookup } from "./dialogLayout";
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
const backendLabels: Record<AsrBackendKind, string> = {
  vulkan: "Vulkan",
  cuda: "CUDA",
  cpu: "CPU",
  mock: "Mock",
};
const stageLabels: Record<Stage, string> = {
  idle: "录音",
  starting: "连接麦克风…",
  recording: "结束录音",
  processing: "生成回复…",
  playing: "打断并录音",
};
const modeLabels = { chat: "会話", explain: "解説", vocab: "単語", pattern: "例文" } satisfies Record<AppMode, string>;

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
  const [mode, setMode] = useState<AppMode>("chat");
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
  const [asrStatus, setAsrStatus] = useState<{ backend: AsrBackendInfo_Serialize; elapsedMs?: number }>();
  const [ttsStatus, setTtsStatus] = useState<{ engineId: string; elapsedMs?: number }>();
  const [healthError, setHealthError] = useState("");
  const [showLlmSetup, setShowLlmSetup] = useState(false);
  const [scenes, setScenes] = useState<ScenePresetDto[]>([]);
  const [activeScene, setActiveScene] = useState<string | null>(null);
  const [sceneBusy, setSceneBusy] = useState(false);
  const studyMode = mode === "vocab" || mode === "pattern" ? mode : null;
  const study = useDailyStudy(studyMode);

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
      const viewport = host.current;
      if (!panel?.childElementCount || !viewport) return;
      const bounds = viewport.getBoundingClientRect();
      const head = session.current?.avatar.getHeadBounds() ?? bounds;
      positionPetDialog(panel, bounds, head);
      if (lookupPanel.current) positionPetLookup(lookupPanel.current, bounds, panel.getBoundingClientRect());
    });
  }, []);

  const setAvatarOffset = useCallback((runtime: Session, offsetY: number) => {
    runtime.offsetY = Math.max(-0.30, Math.min(0.72, offsetY));
    runtime.avatar.setOffsetY(runtime.offsetY);
    scheduleDialog();
  }, [scheduleDialog]);

  useLayoutEffect(scheduleDialog, [error, avatarError, transcript, reply, lookup, furigana, showLlmSetup, mode, scheduleDialog]);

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
    let stopConfigListener: (() => void) | undefined;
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
          if (runtime.alive) setHealthError(`预加载语音模型失败：${errorMessage(failure)}`);
          else console.error(failure);
        }
      }
      if (!runtime.alive || !tts.startupGreeting || !runtime.config?.tts.startupGreeting) return;
      const request = await commands.resolveTtsRequest({ text: greetingText(), mode: "chat", sceneId: null, expression: null });
      const speech = await commands.synthesizeTts(request);
      await avatarReady;
      if (!runtime.alive || !runtime.config?.tts.startupGreeting) return;
      runtime.greetingWav = speech.wavBase64;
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
      void commands.getAppHealth().then((health) => {
        if (!runtime.alive || revision !== configRevision) return;
        setAsrStatus((previous) => previous &&
          previous.backend.kind === health.asr.kind &&
          previous.backend.deviceName === health.asr.deviceName &&
          previous.backend.fallbackReason === health.asr.fallbackReason ? previous : { backend: health.asr });
        setTtsStatus((previous) => previous?.engineId === health.ttsEngineId ? previous : { engineId: health.ttsEngineId });
        setHealthError("");
      }).catch((failure) => {
        if (runtime.alive && revision === configRevision) setHealthError(`读取语音引擎状态失败：${errorMessage(failure)}`);
      });
      try {
        const [config, rates] = await Promise.all([commands.getConfig(), commands.getAvatarFrameRates()]);
        if (!runtime.alive || revision !== configRevision) return;
        runtime.config = config;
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
          void prepareStartupVoice(config.tts).catch(report);
        }
      } catch (failure) {
        report(failure);
      }
    };
    void listen("pet-config-updated", () => void loadConfig()).then((unlisten) => {
      if (!runtime.alive) {
        unlisten();
        return;
      }
      stopConfigListener = unlisten;
      void loadConfig();
    }).catch((failure) => {
      report(failure);
      if (runtime.alive) void loadConfig();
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
    const pickCursorTarget = async () => {
      try {
        if (nativeDrag.current) {
          ignoring = undefined;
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
          const locked = !!avatarGesture.current || !!recordGesture.current || menuOpen.current;
          const interactive = locked || !!document.elementFromPoint(x, y)?.closest("[data-pet-control]") ||
            hitAvatar(runtime, container, x, y);
          const ignore = (runtime.config?.window.clickThrough ?? true) && !interactive;
          if (!nativeDrag.current && ignore !== ignoring) {
            await commands.setPetClickThrough(ignore);
            ignoring = ignore;
          }
        }
        runtime.avatar.setActive?.(runtime.player.playing || nativeDrag.current ||
          !!avatarGesture.current || !!recordGesture.current || menuOpen.current ||
          performance.now() - runtime.lastActivity < IDLE_AFTER_MS);
        if (runtime.alive) timer = window.setTimeout(pickCursorTarget, 16);
      } catch (failure) {
        if (!runtime.alive) return;
        report(failure);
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
      stopConfigListener?.();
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
  }, [scheduleDialog, setAvatarOffset]);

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
    if (!studyMode && !runtime.config.llm.apiKey.trim()) {
      setShowLlmSetup(true);
      return;
    }
    const unlock = runtime.player.unlock();
    const micStart = commands.startMicRecording();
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
      setError(errorMessage(failure));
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
      setAsrStatus({ backend: asr.backend, elapsedMs: asr.elapsedMs });
      if (!asr.text.trim()) throw new Error("没有识别到内容，请再试一次");
      if (turn.mode === "vocab" || turn.mode === "pattern") {
        study.setAnswer(asr.text.trim());
        runtime.avatar.setExpression("neutral");
      } else {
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
    const { mode: chatMode } = turn;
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
      if (!auto && isCurrent(runtime, turn)) setError(errorMessage(failure));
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
    await runtime.player.playSequence(sentences, async (sentence, index) => {
      const request = await commands.resolveTtsRequest({ text: sentence, mode: turn.mode, sceneId, expression });
      const speech = await commands.synthesizeTts(request);
      if (index === 0 && isCurrent(runtime, turn)) {
        setTtsStatus({ engineId: speech.engineId, elapsedMs: speech.elapsedMs });
      }
      return speech.wavBase64;
    });
  }

  async function completeTurn(runtime: Session, turn: Turn, work: () => Promise<void>) {
    try {
      await work();
    } catch (failure) {
      if (!isCurrent(runtime, turn)) return;
      setError(errorMessage(failure));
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

  const response = reply?.response;
  const correction = reply?.mode === "explain" ? response?.correction : undefined;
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
        <div ref={dialog} className="pet-dialog" data-pet-control>
          {!studyMode && showLlmSetup && (
            <div className="grid justify-items-center gap-2 bg-[#fff9ef]">
              <p role="status">填写 LLM API Key 后即可开始语音对话。</p>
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
      <div className="pet-engine-status" aria-label="语音引擎状态">
        {asrStatus && (
          <p title={asrStatus.backend.fallbackReason ?? undefined}>
            ASR · {backendLabels[asrStatus.backend.kind]} / {asrStatus.backend.deviceName}
            {asrStatus.elapsedMs !== undefined && ` · ${asrStatus.elapsedMs} ms`}
          </p>
        )}
        {ttsStatus && (
          <p>
            TTS · {ttsStatus.engineId}
            {ttsStatus.elapsedMs !== undefined && ` · ${ttsStatus.elapsedMs} ms`}
          </p>
        )}
        {healthError && <p role="status">{healthError}</p>}
      </div>
      <div className="pet-chat-options" data-pet-control>
        <div className="pet-chat-modes" role="group" aria-label="学习与对话模式">
          {(Object.keys(modeLabels) as AppMode[]).map((option) => (
            <button key={option} type="button" lang="ja" aria-pressed={mode === option} disabled={modeLocked} onClick={() => {
              if (option === mode) return;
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
              setMode(option);
            }}>
              {modeLabels[option]}
            </button>
          ))}
        </div>
        <label className="pet-furigana">
          <input type="checkbox" checked={furigana} onChange={(event) => setFurigana(event.target.checked)} /> 振假名
        </label>
        {!studyMode && (
          <div className="pet-conversation-actions">
            {mode === "chat" && (
              <select className="pet-scene" aria-label="对话场景"
                title={scene ? `${scene.titleJa} · ${scene.descriptionZh}` : "对话场景"}
                value={activeScene ?? ""} disabled={!canStartTurn || !scenes.length}
                onChange={(event) => void changeScene(event.target.value)}>
                <option value="">自由对话</option>
                {scenes.map((preset) => <option key={preset.id} value={preset.id}>{preset.titleZh}</option>)}
              </select>
            )}
            <button type="button" disabled={!canStartTurn} aria-label="清空上下文" title="清空上下文"
              onClick={() => void clearHistory()}>清空</button>
          </div>
        )}
      </div>
      <div className="pet-toolbar" data-pet-control>
        <form className="pet-chat-input" onSubmit={(event) => void submitText(event)}>
          <input aria-label={studyMode ? "练习答案" : "对话输入"}
            placeholder={studyMode === "vocab" ? "中文释义" : studyMode === "pattern" ? "用这个句型造句" : "日语或中文"}
            value={answer} disabled={!!studyMode && !canRecordStudy}
            onChange={(event) => studyMode ? study.setAnswer(event.target.value) : setInput(event.target.value)} />
          <button type="submit" disabled={!canSubmit}>{studyMode ? "提交" : "发送"}</button>
          {studyMode === "vocab" && <button type="button" disabled={!canStartTurn || !canRecordStudy}
            onClick={() => void study.submit("skip")}>跳过</button>}
        </form>
        <button
          type="button"
          className="pet-record"
          data-pet-control
          data-recording={stage === "starting" || stage === "recording"}
          disabled={!ready || clearing || sceneBusy || stage === "processing" || (!!studyMode && !canRecordStudy)}
          aria-label={stageLabels[stage]}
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
          {peeking ? "录音" : studyMode && stage === "processing" ? "转写中…" : stageLabels[stage]}
        </button>
        <button type="button" aria-label="看一眼" title="看一眼屏幕" disabled={!canStartTurn || stage !== "idle"}
          onClick={() => void peekScreen(false)}><span aria-hidden="true">👁</span> 看屏</button>
        <button
          type="button"
          data-pet-control
          onClick={() => void commands.openSettingsWindow(null).catch((failure) => setError(errorMessage(failure)))}
        >
          设置
        </button>
      </div>
    </main>
  );
}
