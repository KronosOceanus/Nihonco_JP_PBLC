import { useEffect, useRef, useState, type PointerEvent } from "react";
import { AvatarAudioPlayer } from "../../avatar/audio_player";
import type { AvatarController } from "../../avatar/controller";
import { Live2dAvatar } from "../../avatar/live2d";
import { FallbackSpriteAvatar } from "../../avatar/sprite";
import {
  commands,
  type AppConfig_Serialize,
  type AsrBackendInfo_Serialize,
  type AsrBackendKind,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { MicRecorder } from "../../recorder";

type Stage = "idle" | "starting" | "recording" | "processing" | "playing";

interface Turn {
  stage: Exclude<Stage, "idle">;
  finishRequested: boolean;
}

interface Session {
  alive: boolean;
  avatar: AvatarController;
  player: AvatarAudioPlayer;
  recorder: MicRecorder;
  config: AppConfig_Serialize | null;
  turn: Turn | null;
}

interface RecordGesture {
  pointerId: number;
  startedAt: number;
  startedTurn: boolean;
}

interface ResizeGesture {
  pointerId: number;
  x: number;
  y: number;
  width: number;
  height: number;
  sending: boolean;
  pending?: [number, number];
}

const HOLD_MS = 240;
const CONFIG_CHANNEL = "nihonco-config";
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

export function PetPage() {
  const host = useRef<HTMLDivElement>(null);
  const session = useRef<Session | null>(null);
  const recordGesture = useRef<RecordGesture | null>(null);
  const resizeGesture = useRef<ResizeGesture | null>(null);
  const [ready, setReady] = useState(false);
  const [stage, setStage] = useState<Stage>("idle");
  const [error, setError] = useState("");
  const [avatarError, setAvatarError] = useState("");
  const [transcript, setTranscript] = useState("");
  const [reply, setReply] = useState("");
  const [asrStatus, setAsrStatus] = useState<{ backend: AsrBackendInfo_Serialize; elapsedMs?: number }>();
  const [ttsStatus, setTtsStatus] = useState<{ engineId: string; elapsedMs?: number }>();
  const [healthError, setHealthError] = useState("");

  useEffect(() => {
    const container = host.current!;
    const fallback = new FallbackSpriteAvatar();
    const runtime: Session = {
      alive: true,
      avatar: fallback,
      player: new AvatarAudioPlayer(),
      recorder: new MicRecorder(),
      config: null,
      turn: null,
    };
    session.current = runtime;
    const report = (failure: unknown) => {
      if (runtime.alive) setError(errorMessage(failure));
      else console.error(failure);
    };
    void fallback.mount(container).catch(report);
    runtime.player.onMouth((rms) => runtime.avatar.setMouth(rms));
    void commands.getAppHealth().then((health) => {
      if (!runtime.alive) return;
      setAsrStatus((previous) => previous ?? { backend: health.asr });
      setTtsStatus((previous) => previous ?? { engineId: health.ttsEngineId });
    }).catch((failure) => {
      if (runtime.alive) setHealthError(errorMessage(failure));
    });

    const channel = new BroadcastChannel(CONFIG_CHANNEL);
    let configRevision = 0;
    let candidate: Live2dAvatar | undefined;

    const loadConfig = async () => {
      const revision = ++configRevision;
      candidate?.dispose();
      candidate = undefined;
      try {
        const config = await commands.getConfig();
        if (!runtime.alive || revision !== configRevision) return;
        runtime.config = config;
        setReady(true);
        setAvatarError("");

        const { mode, cubismCorePath, live2dModelPath, scale } = config.avatar;
        if (runtime.avatar !== fallback) {
          runtime.avatar.dispose();
          runtime.avatar = fallback;
          await fallback.mount(container);
        }
        if (!runtime.alive || revision !== configRevision || mode !== "live2d") return;
        if (!cubismCorePath || !live2dModelPath) throw new Error("请在设置里填写 Live2D 本地文件路径");

        const avatar = new Live2dAvatar({
          corePath: cubismCorePath,
          modelPath: live2dModelPath,
          scale: scale ?? undefined,
          onError: (failure) => {
            if (runtime.alive) setAvatarError(errorMessage(failure));
          },
        });
        candidate = avatar;
        await avatar.mount(container);
        if (!runtime.alive || revision !== configRevision) {
          avatar.dispose();
          return;
        }
        if (runtime.turn?.stage === "recording") avatar.setExpression("listening");
        fallback.dispose();
        runtime.avatar = avatar;
        candidate = undefined;
      } catch (failure) {
        if (runtime.alive && revision === configRevision) {
          setAvatarError(errorMessage(failure));
        }
      }
    };
    channel.onmessage = () => void loadConfig();
    void loadConfig();

    let timer = 0;
    let ignoring: boolean | undefined;
    const pickCursorTarget = async () => {
      try {
        const [physicalX, physicalY] = await commands.getPetCursorPosition();
        if (!runtime.alive) return;
        const ratio = window.devicePixelRatio;
        const x = physicalX === null ? -1 : physicalX / ratio;
        const y = physicalY === null ? -1 : physicalY / ratio;
        const element = document.elementFromPoint(x, y);
        const interactive = !!element?.closest("[data-pet-control]") ||
          runtime.avatar.hitTest(x, y) || !!recordGesture.current || !!resizeGesture.current;
        const ignore = (runtime.config?.window.clickThrough ?? true) && !interactive;
        if (ignore !== ignoring) {
          await commands.setPetClickThrough(ignore);
          ignoring = ignore;
        }
        if (runtime.alive) timer = window.setTimeout(pickCursorTarget, 20);
      } catch (failure) {
        if (!runtime.alive) return;
        report(failure);
        // Restore access to controls if polling fails.
        await commands.setPetClickThrough(false).catch(report);
      }
    };
    timer = window.setTimeout(pickCursorTarget, 20);

    return () => {
      runtime.alive = false;
      session.current = null;
      clearTimeout(timer);
      channel.close();
      candidate?.dispose();
      runtime.avatar.dispose();
      void runtime.recorder.cancel().catch(report);
      void runtime.player.dispose().catch(report);
    };
  }, []);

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
    const turn: Turn = { stage: "starting", finishRequested: false };
    runtime.turn = turn;
    runtime.player.stop();
    runtime.avatar.setExpression("listening");
    setError("");
    setTranscript("");
    setReply("");
    setStage("starting");
    try {
      await Promise.all([runtime.player.unlock(), runtime.recorder.start()]);
      if (!isCurrent(runtime, turn)) return;
      setTurnStage(turn, "recording");
      if (turn.finishRequested) void finishRecording();
    } catch (failure) {
      try {
        await runtime.recorder.cancel();
      } catch (cleanupError) {
        console.error(cleanupError);
      }
      if (!isCurrent(runtime, turn)) return;
      setError(errorMessage(failure));
      runtime.avatar.setExpression("neutral");
      runtime.turn = null;
      setStage("idle");
    }
  }

  async function finishRecording(): Promise<void> {
    const runtime = session.current;
    const turn = runtime?.turn;
    const config = runtime?.config;
    if (!runtime || !turn || !config) return;
    if (turn.stage === "starting") {
      turn.finishRequested = true;
      return;
    }
    if (turn.stage !== "recording") return;
    setTurnStage(turn, "processing");
    try {
      const recording = await runtime.recorder.stop();
      if (!isCurrent(runtime, turn)) return;
      const asr = await commands.transcribeAsr({
        wavBase64: recording.wavBase64,
        options: { language: config.asr.language, translate: false },
      });
      if (!isCurrent(runtime, turn)) return;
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

      const speech = await commands.synthesizeTts({
        text: response.speechText,
        speakerId: config.tts.speakerId,
        speedScale: config.tts.speedScale,
        pitchScale: config.tts.pitchScale,
        intonationScale: config.tts.intonationScale,
        volumeScale: config.tts.volumeScale,
      });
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
    if (event.type !== "pointerup" || !gesture.startedTurn || event.timeStamp - gesture.startedAt >= HOLD_MS) {
      void finishRecording();
    }
  }

  function onAvatarDown(event: PointerEvent<HTMLElement>) {
    const element = event.target as Element;
    if (event.button !== 0 || element.closest("[data-pet-control]")) return;
    if (session.current?.avatar.hitTest(event.clientX, event.clientY)) {
      void commands.startPetDrag().catch((failure) => setError(errorMessage(failure)));
    }
  }

  function onResizeDown(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0 || resizeGesture.current) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    resizeGesture.current = {
      pointerId: event.pointerId,
      x: event.screenX,
      y: event.screenY,
      width: window.innerWidth,
      height: window.innerHeight,
      sending: false,
    };
  }

  async function onResizeMove(event: PointerEvent<HTMLButtonElement>) {
    const gesture = resizeGesture.current;
    if (gesture?.pointerId !== event.pointerId) return;
    gesture.pending = [
      Math.max(1, Math.round(gesture.width + event.screenX - gesture.x)),
      Math.max(1, Math.round(gesture.height + event.screenY - gesture.y)),
    ];
    if (gesture.sending) return;
    gesture.sending = true;
    try {
      while (gesture.pending) {
        const [width, height] = gesture.pending;
        gesture.pending = undefined;
        await commands.resizePetWindow(width, height);
      }
    } catch (failure) {
      resizeGesture.current = null;
      setError(errorMessage(failure));
    } finally {
      gesture.sending = false;
    }
  }

  function onResizeEnd(event: PointerEvent<HTMLButtonElement>) {
    if (resizeGesture.current?.pointerId === event.pointerId) resizeGesture.current = null;
  }

  return (
    <main className="pet" onPointerDown={onAvatarDown}>
      <div className="pet-dialog" role="status">
        {(error || avatarError) && <p className="pet-error" data-pet-control>{error || avatarError}</p>}
        {transcript && <p className="pet-transcript" lang="ja" data-pet-control>{transcript}</p>}
        {reply && <p className="pet-reply" lang="ja" data-pet-control>{reply}</p>}
      </div>
      <div ref={host} className="pet-avatar" aria-label="桌宠立绘，拖动可移动窗口" />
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
        {healthError && <p role="status">读取语音引擎状态失败：{healthError}</p>}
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
      <button
        type="button"
        className="pet-resize"
        data-pet-control
        aria-label="拖动调整桌宠窗口大小"
        title="拖动调整窗口大小"
        tabIndex={-1}
        onPointerDown={onResizeDown}
        onPointerMove={onResizeMove}
        onPointerUp={onResizeEnd}
        onPointerCancel={onResizeEnd}
        onLostPointerCapture={onResizeEnd}
      >
        ↘
      </button>
    </main>
  );
}
