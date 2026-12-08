import { listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent } from "react";
import { commands, type AsrStudyMode } from "../../bindings";
import { errorMessage } from "../../errors";
import type { StudyVoiceMode } from "./DailyStudy";
import { isCurrent, micCommands, setPetExpression, type ContinuousPhase, type Session, type Turn } from "./petSession";
import { usePetCommands, type Binding, type CommandControls } from "./usePetCommands";
import type { PetState } from "./usePetState";
import type { PetTurns } from "./usePetTurns";
import { reportUnavailableVoice, type PetVoice } from "./usePetVoice";

import { wakeStatusText, type WakeHit, type WakeStatus } from "../wakeStatus";

export function wakeHold(holder: string, active: boolean) {
  void commands.setWakeExclusiveHold(holder, active).catch(console.error);
  return () => { if (active) void commands.setWakeExclusiveHold(holder, false).catch(console.error); };
}

const wakeReplies = ["どうしたの？", "いるよ", "なになに"] as const;
const HOLD_MS = 240;
const MIC_START_TIMEOUT_MS = 12_000;
type ContinuousEvent = { sessionGen: number; seq: number };
type ContinuousState = ContinuousEvent & { active: boolean; phase: ContinuousPhase; reason: string };
type Recognized = ContinuousEvent & { text: string; durationMs: number; asrElapsedMs: number };
type Utterance = Recognized & { utteranceId: number };
type CommandMatch = Recognized & { binding: Binding; fastPath: boolean };
type Barge = ContinuousEvent & { playbackId: number };

function newerEvent(event: ContinuousEvent, previous?: ContinuousEvent) {
  return !previous || event.sessionGen > previous.sessionGen ||
    (event.sessionGen === previous.sessionGen && event.seq > previous.seq);
}

export const transcribeTimeout = (provider: string, warmed: boolean) =>
  provider === "localWhisper" && !warmed ? 90_000 : 45_000;
function withTimeout<T>(promise: Promise<T>, ms: number, message: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const id = window.setTimeout(() => reject(new Error(message)), ms);
    promise.then(
      (value) => { window.clearTimeout(id); resolve(value); },
      (error) => { window.clearTimeout(id); reject(error); },
    );
  });
}

export function usePetRecording(state: PetState, turns: PetTurns, respond: (runtime: Session, turn: Turn, userText: string, audioDurationMs?: number) => Promise<void>, controls: CommandControls, playWakeReply: PetVoice["playWakeReply"]) {
  const onPushToTalk = useRef<(pressed: boolean) => void>(() => undefined);
  const {
    setResourceHint, setMicWarmingUp, session, shortcutTurn, recordGesture, whisperWarmed, ready, micWarmingUp,
    setError, setTranscript, setAsrElapsedMs, mode, setShowLlmSetup, sceneBusy, studyMode,
    canRecordStudy,
  } = state;

  const { capture, setHardMuted, setContinuous, setPhase } = state;
  const [wakeStatus, setWakeStatus] = useState<WakeStatus>();
  const lastWake = useRef(-1);
  const lastMuteSeq = useRef(-1);
  useEffect(() => wakeHold("study", !!studyMode), [studyMode]);
  useEffect(() => wakeHold("screenPeek", state.peeking), [state.peeking]);
  const transitions = useRef(false);
  const minimumGeneration = useRef(0);
  // State and dispatch can arrive out of order relative to each other. A newer
  // status must not silently swallow an utterance that still needs its ACK.
  const lastState = useRef<ContinuousState | undefined>(undefined);
  const lastUtterance = useRef<ContinuousEvent | undefined>(undefined);
  const lastCommand = useRef<ContinuousEvent | undefined>(undefined);
  const lastBarge = useRef<ContinuousEvent | undefined>(undefined);
  const executeVoiceCommand = usePetCommands(state, controls, () => stopContinuous(true), requestMute);
  const handlers = useRef({ toggleContinuous, acceptUtterance, acceptCommand, acceptWake, acceptBarge, acceptState, applyMute, stopContinuous });
  useLayoutEffect(() => { handlers.current = { toggleContinuous, acceptUtterance, acceptCommand, acceptWake, acceptBarge, acceptState, applyMute, stopContinuous }; });
  useEffect(() => {
    if (studyMode) void handlers.current.stopContinuous(true).catch(console.error);
  }, [studyMode]);

  function advanceGeneration(generation: number) {
    if (generation <= capture.current.generation) return;
    const runtime = session.current;
    if (runtime?.turn?.continuous) {
      runtime.player.stop();
      setTranscript("");
      turns.endTurn(runtime);
    }
    capture.current.generation = generation;
  }

  function acceptState(event: ContinuousState) {
    if (event.sessionGen < minimumGeneration.current || event.sessionGen < capture.current.generation ||
        !newerEvent(event, lastState.current)) return;
    lastState.current = event;
    advanceGeneration(event.sessionGen);
    if (!event.active) {
      endContinuous(event.reason === "hardMute");
      if (event.reason === "idleTimeout") state.setVoiceNotice("已因闲置结束连续对话");
      else if (event.reason && !["hardMute", "stopped"].includes(event.reason)) setError(event.reason);
    } else if (capture.current.continuous) {
      setPhase(event.phase);
    }
  }

  function acceptWake(hit: WakeHit) {
    const runtime = session.current;
    if (!runtime?.alive || capture.current.muted || hit.sessionGen <= lastWake.current ||
        hit.sessionGen < minimumGeneration.current || hit.sessionGen < capture.current.generation) return;
    lastWake.current = hit.sessionGen;
    if ((runtime.turn && !runtime.turn.continuous) || runtime.pendingRecord || runtime.clearing ||
        studyMode || state.touchBusyRef.current || sceneBusy) {
      void commands.stopContinuousConversation(hit.sessionGen).catch(console.error);
      return;
    }
    advanceGeneration(hit.sessionGen);
    runtime.startupGreeting = undefined;
    capture.current.continuous = true;
    setContinuous(true);
    const shown = lastState.current;
    setPhase(shown?.sessionGen === hit.sessionGen ? shown.phase : "preparing");
    if (!hit.hasContinuation) {
      const customReplies = runtime.config?.characters?.find((character) =>
        character.id === runtime.config?.activeCharacterId)?.wake.wakeReplies.map((reply) => reply.trim()).filter(Boolean);
      const replies = customReplies?.length ? customReplies : wakeReplies;
      const reply = replies[Math.floor(Math.random() * replies.length)];
      void (async () => {
        try {
          if (await commands.acceptWakeReply(hit.sessionGen)) {
            state.setVoiceNotice(reply);
            try { await playWakeReply(runtime, reply, hit.sessionGen, hit.chimeEnabled); }
            finally { await commands.finishWakeReply(hit.sessionGen); }
          }
        } catch (failure) { failContinuousSync(hit.sessionGen, failure); }
      })();
    }
  }
  function acceptBarge(event: Barge) {
    const player = session.current?.player;
    if (capture.current.continuous && !capture.current.muted && event.sessionGen === capture.current.generation &&
        player?.playbackId === event.playbackId && newerEvent(event, lastBarge.current)) {
      lastBarge.current = event;
      player.stop();
    }
  }

  function endContinuous(abortPending = false, onRelease?: (release: () => void) => void) {
    const wasContinuous = capture.current.continuous;
    minimumGeneration.current = Math.max(minimumGeneration.current, capture.current.generation + 1);
    capture.current.continuous = false;
    setContinuous(false);
    setPhase("idle");
    const runtime = session.current;
    if (!runtime) return;
    const turn = runtime.turn;
    if (turn?.continuous && turn.chatPending && !abortPending) {
      turn.continuous = false;
      return;
    }
    const cancel = turn?.continuous || (abortPending && turn?.continuousTurn);
    if (cancel || (wasContinuous && !turn)) runtime.player.stop();
    if (cancel) {
      if (abortPending || turn?.stage === "processing") setTranscript("");
      turns.endTurn(runtime, onRelease);
    }
  }

  async function stopContinuous(abortPending = false) {
    if (!capture.current.continuous) return;
    const generation = capture.current.generation;
    const knownGeneration = generation >= minimumGeneration.current ? generation : null;
    let release: (() => void) | undefined;
    // Voice commands must lock cancellation semantics before native `stopped`
    // can detach a pending reply. Retire the generation before yielding to IPC.
    endContinuous(abortPending, (owned) => { release = owned; });
    try { await commands.stopContinuousConversation(knownGeneration); }
    finally { release?.(); }
  }

  function failContinuousSync(generation: number, failure: unknown) {
    if (!capture.current.continuous || generation !== capture.current.generation) return;
    setError(errorMessage(failure));
    void stopContinuous(true).catch(console.error);
  }

  function applyMute(muted: boolean, seq: number | null = lastMuteSeq.current, onRelease?: (release: () => void) => void) {
    const nextSeq = seq ?? lastMuteSeq.current;
    if (nextSeq < lastMuteSeq.current) return;
    lastMuteSeq.current = nextSeq;
    capture.current.muted = muted;
    setHardMuted(muted);
    if (!muted) return;
    endContinuous(true, onRelease);
    const runtime = session.current;
    if (runtime?.pendingRecord) runtime.pendingRecord.end = "cancel";
    if (runtime?.turn?.micStart) {
      runtime.turn.requestedEnd = "cancel";
      runtime.turn.studyResolve?.(null);
      if (runtime.turn.stage === "processing") setTranscript("");
      turns.endTurn(runtime);
    }
    shortcutTurn.current = null;
    recordGesture.current = null;
  }

  async function requestMute(next: boolean) {
    const generation = capture.current.continuous ? capture.current.generation : null;
    let release: (() => void) | undefined;
    if (next) applyMute(true, null, (owned) => { release = owned; });
    try {
      const status = await commands.setHardMute(next);
      applyMute(status.hardMuted, status.muteSeq);
    } catch (failure) {
      if (next && generation !== null) await commands.stopContinuousConversation(generation).catch(console.error);
      await commands.getMicStatus().then(status => applyMute(status.hardMuted, status.muteSeq)).catch(console.error);
      throw failure;
    } finally { release?.(); }
  }

  async function toggleMute() {
    try { await requestMute(!capture.current.muted); }
    catch (failure) { setError(errorMessage(failure)); }
  }

  async function toggleContinuous() {
    if (transitions.current) return;
    const runtime = session.current;
    transitions.current = true;
    try {
      if (capture.current.continuous) {
        await stopContinuous();
        return;
      }
      if (!ready || micWarmingUp || capture.current.muted || studyMode || sceneBusy || state.peeking ||
        state.autoPeekInFlightRef.current || state.touchBusyRef.current || !runtime?.config || runtime.turn ||
        runtime.pendingRecord || runtime.clearing || runtime.player.playing) return;
      if (!runtime.config.voiceCommands?.enabled && !runtime.config.llm.apiKey.trim()) { setShowLlmSetup(true); return; }
      runtime.startupGreeting = undefined;
      minimumGeneration.current = capture.current.generation + 1;
      capture.current.continuous = true;
      setContinuous(true);
      setPhase("preparing");
      await commands.startContinuousConversation({ language: runtime.config.asr.language, translate: false, studyMode: "none" });
      if (!runtime.alive) await commands.stopContinuousConversation(null);
    } catch (e) { endContinuous(); setError(errorMessage(e)); }
    finally { transitions.current = false; }
  }

  async function acceptCommand(event: CommandMatch) {
    const runtime = session.current;
    if (!capture.current.continuous || capture.current.muted || event.sessionGen < minimumGeneration.current ||
        event.sessionGen !== capture.current.generation || !runtime?.alive || runtime.clearing || studyMode ||
        !newerEvent(event, lastCommand.current)) return;
    lastCommand.current = event;
    whisperWarmed.current = true;
    setAsrElapsedMs(event.asrElapsedMs);
    await executeVoiceCommand(event.binding, event.text);
  }

  function acceptUtterance(event: Utterance) {
    const { sessionGen, utteranceId } = event;
    // A duplicate must not reject an already-held ID; stale IPC is harmless at native too.
    if (!newerEvent(event, lastUtterance.current)) return;
    lastUtterance.current = event;
    const acknowledge = (accepted: boolean) => commands.ackContinuousUtterance(sessionGen, utteranceId, accepted);
    const reject = () => { void acknowledge(false).catch((failure) => failContinuousSync(sessionGen, failure)); };
    const runtime = session.current;
    if (!capture.current.continuous || capture.current.muted || sessionGen < minimumGeneration.current || sessionGen !== capture.current.generation ||
        !runtime?.alive || runtime.clearing || runtime.turn || runtime.player.playing || state.touchBusyRef.current || studyMode || !event.text.trim()) {
      reject();
      return;
    }
    if (!runtime.config?.llm.apiKey.trim()) { reject(); setShowLlmSetup(true); return; }
    let released = false;
    const turn: Turn = { stage: "processing", mode, requestedEnd: null, continuous: true, continuousTurn: {
      sessionGen, utteranceId,
      release: () => {
        if (released) return;
        released = true;
        void commands.releaseContinuousTurn(sessionGen, utteranceId).catch((failure) => failContinuousSync(sessionGen, failure));
      },
    } };
    turns.beginTurn(runtime, turn, event.text);
    whisperWarmed.current = true;
    setAsrElapsedMs(event.asrElapsedMs);
    void turns.completeTurn(runtime, turn, async () => {
      let accepted;
      try { accepted = await acknowledge(true); }
      catch (failure) { failContinuousSync(sessionGen, failure); return; }
      if (accepted && isCurrent(runtime, turn)) await respond(runtime, turn, event.text, event.durationMs);
    });
  }

  const { setTurnStage, beginTurn, prepareTurnBubble, reportVoiceFailure, endTurn, completeTurn, admitOperation } = turns;
  useEffect(() => {
    let active = true;
    const unlisteners = [
      listen<WakeStatus>("wake-status-changed", ({ payload }) => { if (active) setWakeStatus(payload); }),
      listen<WakeHit>("wake-word-triggered", ({ payload }) => { if (active) handlers.current.acceptWake(payload); }),
      listen<Barge>("tts-barge-in-requested", ({ payload }) => { if (active) handlers.current.acceptBarge(payload); }),
      listen("whisper-warmup-ready", () => { if (active) whisperWarmed.current = true; }),
      listen<{ muted: boolean; seq: number }>("mic-hard-mute-changed", ({ payload }) => {
        if (active) handlers.current.applyMute(payload.muted, payload.seq);
      }),
      listen("pet-toggle-continuous", () => { if (active) void handlers.current.toggleContinuous(); }),
      listen<CommandMatch>("continuous-command-matched", ({ payload }) => { if (active) void handlers.current.acceptCommand(payload); }),
      listen<Utterance>("continuous-utterance-ready", ({ payload }) => { if (active) handlers.current.acceptUtterance(payload); }),
      listen<ContinuousState>("continuous-conversation-state", ({ payload }) => { if (active) handlers.current.acceptState(payload); }),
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
    void Promise.all(unlisteners).then(() => commands.getWakeStatus()).then(status => { if (active) setWakeStatus(status); }).catch(console.error);
    // Query current warmup status so mounting after startup never misses mic-warmup-ready.
    void Promise.all(unlisteners).then(() => commands.getMicStatus()).then((status) => {
      if (active) handlers.current.applyMute(status.hardMuted, status.muteSeq);
      if (active && status.continuousActive && !capture.current.continuous) void commands.stopContinuousConversation(null).catch(console.error);
      if (active) setMicWarmingUp(!!status.warmingUp);
    }).catch(() => {
      if (active) setMicWarmingUp(false);
    });
    const fallbackTimer = window.setTimeout(() => {
      if (active) setMicWarmingUp(false);
    }, 8000);
    return () => {
      active = false;
      void handlers.current.stopContinuous(true).catch(console.error);
      window.clearTimeout(fallbackTimer);
      for (const listener of unlisteners) void listener.then((stop) => stop(), () => undefined);
    };
  }, []);

  async function startRecording(studyCapture?: {
    voiceMode: StudyVoiceMode;
    resolve: (text: string | null) => void;
    reject: (error: unknown) => void;
  }): Promise<void> {
    const runtime = session.current;
    if (capture.current.muted || capture.current.continuous || !runtime?.config || micWarmingUp || runtime.clearing || runtime.pendingRecord || sceneBusy || (runtime.turn && runtime.turn.stage !== "playing")) {
      studyCapture?.resolve(null);
      return;
    }
    if (studyMode && (!studyCapture || !canRecordStudy)) {
      studyCapture?.resolve(null);
      return;
    }
    const pending: NonNullable<Session["pendingRecord"]> = { end: null, shortcut: false, studyResolve: studyCapture?.resolve };
    runtime.startupGreeting = undefined;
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
    if (!studyMode && !runtime.config.voiceCommands?.enabled && !runtime.config.llm.apiKey.trim()) {
      setShowLlmSetup(true);
      void voiceReady.catch((failure) => { if (runtime.alive) reportVoiceFailure(failure); });
      studyCapture?.resolve(null);
      return;
    }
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
      await micStart;
      if (turn.requestedEnd === "cancel") return;
      if (!isCurrent(runtime, turn)) return;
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
          if (!isCurrent(runtime, turn)) return;
          await micCommands.run(() => commands.cancelMicRecording()).catch(() => undefined);
          if (!isCurrent(runtime, turn)) return;
          turn.studyResolve?.(null);
          setPetExpression(runtime, "neutral");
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
        if (!isCurrent(runtime, turn)) return;
        turn.studyResolve?.(null);
        setPetExpression(runtime, "neutral");
        return;
      }
      const studyModeOption: AsrStudyMode = turn.studyVoiceMode === "jpKana" ? "jpKana" : "none";
      const language = turn.studyVoiceMode ? "ja" : config.asr.language;
      const timeout = transcribeTimeout(config.asr.providerMode, whisperWarmed.current);
      let noticeShown = false;
      const noticeTimer = timeout === 90_000
        ? window.setTimeout(() => {
            if (isCurrent(runtime, turn)) {
              noticeShown = true;
              state.setVoiceNotice("首次启用本地显卡识别正在编译加速组件，仅首次出现，后续约 0.2 秒…");
            }
          }, 2_500)
        : undefined;
      let recording;
      try {
        recording = await withTimeout(
          micCommands.run(() => commands.stopMicAndTranscribe({
            language,
            translate: false,
            studyMode: studyModeOption,
          }, !turn.studyVoiceMode)),
          timeout,
          "语音转写超时，请稍后重试或检查语音识别设置",
        );
      } finally {
        if (noticeTimer !== undefined) window.clearTimeout(noticeTimer);
        if (noticeShown) state.setVoiceNotice("");
      }
      if (!isCurrent(runtime, turn)) return;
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
      const binding = await commands.matchVoiceCommand(trimmed);
      if (!isCurrent(runtime, turn) || capture.current.muted) return;
      if (binding) {
        prepareTurnBubble(turn, asr.text);
        setPetExpression(runtime, "neutral");
        endTurn(runtime);
        await executeVoiceCommand(binding, trimmed);
        return;
      }
      const chatText = recording.chatText ?? asr.text;
      prepareTurnBubble(turn, chatText);
      if (!config.llm.apiKey.trim()) { setShowLlmSetup(true); return; }
      await respond(runtime, turn, chatText, recording.durationMs);
    });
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
  return { acceptWake, acceptBarge, acceptState, wakeIndicator: wakeStatus?.enabled ? wakeStatusText(wakeStatus) : undefined, toggleMute, toggleContinuous, applyMute, acceptCommand, acceptUtterance, startRecording, finishRecording, captureStudyVoice, onRecordDown, onRecordEnd };
}
