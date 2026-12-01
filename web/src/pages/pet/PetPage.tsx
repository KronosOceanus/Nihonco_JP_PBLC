import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type PointerEvent } from "react";
import { AvatarAudioPlayer } from "../../avatar/audio_player";
import type { AvatarController } from "../../avatar/controller";
import { Live2dAvatar } from "../../avatar/live2d";
import { FallbackSpriteAvatar } from "../../avatar/sprite";
import {
  commands,
  type AppConfig_Serialize,
  type AsrBackendInfo_Serialize,
  type AsrBackendKind,
  type MicStatusDto,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { positionPetDialog } from "./dialogLayout";

type Stage = "idle" | "starting" | "recording" | "processing" | "playing";

interface Turn {
  stage: Exclude<Stage, "idle">;
  requestedEnd: "submit" | "cancel" | null;
  micStart: Promise<MicStatusDto>;
}

interface Session {
  alive: boolean;
  avatar: AvatarController;
  player: AvatarAudioPlayer;
  config: AppConfig_Serialize | null;
  offsetY: number;
  offsetSaving: boolean;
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

function greetingText(): string {
  const hour = new Date().getHours();
  const options = hour >= 5 && hour < 11 ? greetings[0] :
    hour >= 11 && hour < 18 ? greetings[1] : greetings[2];
  return options[Math.floor(Math.random() * options.length)];
}

function ttsRequest(config: AppConfig_Serialize["tts"], text: string) {
  const { speakerId, speedScale, pitchScale, intonationScale, volumeScale } = config;
  return { text, speakerId, speedScale, pitchScale, intonationScale, volumeScale };
}

function playGreetingIfReady(runtime: Session) {
  if (!runtime.alive || runtime.turn || !runtime.greetingWav ||
      !runtime.config?.tts.startupGreeting || !runtime.player.unlocked) return Promise.resolve();
  const wav = runtime.greetingWav;
  runtime.greetingWav = undefined;
  return runtime.player.playWavBase64(wav);
}

export function PetPage() {
  const host = useRef<HTMLDivElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const dialogFrame = useRef(0);
  const session = useRef<Session | null>(null);
  const recordGesture = useRef<RecordGesture | null>(null);
  const avatarGesture = useRef<AvatarGesture | null>(null);
  const nativeDrag = useRef(false);
  const menuOpen = useRef(false);
  const [ready, setReady] = useState(false);
  const [stage, setStage] = useState<Stage>("idle");
  const [error, setError] = useState("");
  const [avatarError, setAvatarError] = useState("");
  const [transcript, setTranscript] = useState("");
  const [reply, setReply] = useState("");
  const [asrStatus, setAsrStatus] = useState<{ backend: AsrBackendInfo_Serialize; elapsedMs?: number }>();
  const [ttsStatus, setTtsStatus] = useState<{ engineId: string; elapsedMs?: number }>();
  const [healthError, setHealthError] = useState("");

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
    });
  }, []);

  const setAvatarOffset = useCallback((runtime: Session, offsetY: number) => {
    runtime.offsetY = Math.max(-0.30, Math.min(0.72, offsetY));
    runtime.avatar.setOffsetY(runtime.offsetY);
    scheduleDialog();
  }, [scheduleDialog]);

  useLayoutEffect(scheduleDialog, [error, avatarError, transcript, reply, scheduleDialog]);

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
      turn: null,
    };
    session.current = runtime;
    void fallback.mount(container).then(scheduleDialog).catch(report);
    const dialogObserver = new ResizeObserver(scheduleDialog);
    dialogObserver.observe(container);
    runtime.player.onMouth((rms) => runtime.avatar.setMouth(rms));
    void commands.getAppHealth().then((health) => {
      if (!runtime.alive) return;
      setAsrStatus((previous) => previous ?? { backend: health.asr });
      setTtsStatus((previous) => previous ?? { engineId: health.ttsEngineId });
    }).catch((failure) => {
      if (runtime.alive) setHealthError(`读取语音引擎状态失败：${errorMessage(failure)}`);
    });

    let stopConfigListener: (() => void) | undefined;
    let configRevision = 0;
    let avatarRevision = 0;
    let avatarKey = "";
    let avatarReady = Promise.resolve();
    let startupStarted = false;
    let candidate: Live2dAvatar | undefined;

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
      const speech = await commands.synthesizeTts(ttsRequest(tts, greetingText()));
      await avatarReady;
      if (!runtime.alive || !runtime.config?.tts.startupGreeting) return;
      runtime.greetingWav = speech.wavBase64;
      if (!runtime.turn && await runtime.player.tryStartupUnlock()) await playGreetingIfReady(runtime);
    };

    const unlockGreeting = (event: Event) => {
      if (!event.isTrusted) return;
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
        const config = await commands.getConfig();
        if (!runtime.alive || revision !== configRevision) return;
        runtime.config = config;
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
    window.addEventListener("pointerdown", unlockGreeting, true);
    window.addEventListener("keydown", unlockGreeting, true);

    let zoomPending = 0;
    let zoomSending = false;
    const onWheel = async (event: WheelEvent) => {
      if (avatarGesture.current || nativeDrag.current || menuOpen.current || !event.deltaY ||
          (event.target as Element).closest("[data-pet-control]") ||
          !runtime.avatar.hitTest(event.clientX, event.clientY)) return;
      event.preventDefault();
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
          runtime.avatar.setLookTarget(x, y);
          const locked = !!avatarGesture.current || !!recordGesture.current || menuOpen.current;
          const interactive = locked || !!document.elementFromPoint(x, y)?.closest("[data-pet-control]") ||
            runtime.avatar.hitTest(x, y);
          const ignore = (runtime.config?.window.clickThrough ?? true) && !interactive;
          if (!nativeDrag.current && ignore !== ignoring) {
            await commands.setPetClickThrough(ignore);
            ignoring = ignore;
          }
        }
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
      window.removeEventListener("pointerdown", unlockGreeting, true);
      window.removeEventListener("keydown", unlockGreeting, true);
      container.parentElement?.removeEventListener("wheel", onWheel);
      candidate?.dispose();
      runtime.avatar.dispose();
      const turn = runtime.turn;
      if (turn?.stage === "starting" || turn?.stage === "recording") {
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

  async function startRecording(): Promise<void> {
    const runtime = session.current;
    if (!runtime?.config || (runtime.turn && runtime.turn.stage !== "playing")) return;
    const unlock = runtime.player.unlock();
    const turn: Turn = { stage: "starting", requestedEnd: null, micStart: commands.startMicRecording() };
    runtime.turn = turn;
    runtime.player.stop();
    runtime.avatar.setExpression("listening");
    setError("");
    setTranscript("");
    setReply("");
    setStage("starting");
    try {
      await Promise.all([unlock, turn.micStart]);
      if (!isCurrent(runtime, turn)) return;
      setTurnStage(turn, "recording");
      if (turn.requestedEnd) void finishRecording(turn.requestedEnd);
    } catch (failure) {
      await turn.micStart.then(() => {
        if (isCurrent(runtime, turn)) return commands.cancelMicRecording();
      }, () => undefined).catch(console.error);
      if (!isCurrent(runtime, turn)) return;
      setError(errorMessage(failure));
      runtime.avatar.setExpression("neutral");
      runtime.turn = null;
      setStage("idle");
      void playGreetingIfReady(runtime).catch((error) => setError(errorMessage(error)));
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
    try {
      if (action === "cancel") {
        await commands.cancelMicRecording();
        if (isCurrent(runtime, turn)) runtime.avatar.setExpression("neutral");
        return;
      }
      const recording = await commands.stopMicAndTranscribe({
        language: config.asr.language,
        translate: false,
      });
      if (!isCurrent(runtime, turn)) return;
      const { asr } = recording;
      setAsrStatus({ backend: asr.backend, elapsedMs: asr.elapsedMs });
      if (!asr.text.trim()) throw new Error("没有识别到内容，请再试一次");
      setTranscript(asr.text);

      const response = await commands.runChatTurn({
        mode: config.mode,
        userText: asr.text,
        audioDurationMs: recording.durationMs,
      });
      if (!isCurrent(runtime, turn)) return;
      setReply(response.replyJp || response.replyZh);
      runtime.avatar.setExpression(response.expression ?? "neutral");
      runtime.avatar.playMotion("greet");
      if (!response.speechText.trim()) return;

      const speech = await commands.synthesizeTts(ttsRequest(config.tts, response.speechText));
      if (!isCurrent(runtime, turn)) return;
      setTtsStatus({ engineId: speech.engineId, elapsedMs: speech.elapsedMs });
      setTurnStage(turn, "playing");
      await runtime.player.playWavBase64(speech.wavBase64);
    } catch (failure) {
      if (!isCurrent(runtime, turn)) return;
      setError(errorMessage(failure));
      runtime.avatar.setExpression("neutral");
    } finally {
      if (isCurrent(runtime, turn)) {
        runtime.turn = null;
        setStage("idle");
        void playGreetingIfReady(runtime).catch((error) => setError(errorMessage(error)));
      }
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
    if (runtime.avatar.hitTest(event.clientX, event.clientY)) {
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

  return (
    <main
      className="pet"
      onPointerDown={onAvatarDown}
      onPointerMove={onAvatarMove}
      onPointerUp={onAvatarEnd}
      onPointerCancel={onAvatarEnd}
      onLostPointerCapture={onAvatarEnd}
      onContextMenu={(event) => event.preventDefault()}
    >
      <div className="pet-portrait">
        <div ref={host} className="pet-avatar" aria-label="桌宠立绘，左键拖窗，右键上下移动立绘，滚轮缩放" />
        <div ref={dialog} className="pet-dialog" role="status" data-pet-control>
          {(error || avatarError) && <p className="pet-error">{error || avatarError}</p>}
          {transcript && <p className="pet-transcript" lang="ja">{transcript}</p>}
          {reply && <p className="pet-reply" lang="ja">{reply}</p>}
        </div>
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
      <div className="pet-toolbar">
        <button
          type="button"
          className="pet-record"
          data-pet-control
          data-recording={stage === "starting" || stage === "recording"}
          disabled={!ready || stage === "processing"}
          aria-label={stageLabels[stage]}
          title="点击开始或结束录音，按住录音时松开即可提交"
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
          {stageLabels[stage]}
        </button>
        <button
          type="button"
          data-pet-control
          onClick={() => void commands.openSettingsWindow().catch((failure) => setError(errorMessage(failure)))}
        >
          设置
        </button>
      </div>
    </main>
  );
}
