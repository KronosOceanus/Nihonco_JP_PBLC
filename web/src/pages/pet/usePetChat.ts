import { emitTo, listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useMemo, useRef, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type AppMode } from "../../bindings";
import { errorMessage } from "../../errors";
import {
  BUBBLE_CLOSED_EVENT, BUBBLE_CONTENT_EVENT, BUBBLE_INTERACTION_EVENT, BUBBLE_READY_EVENT,
  BUBBLE_REPLAY_EVENT, BUBBLE_SPEAK_EVENT, type BubbleContentPayload, type BubbleInteractionPayload,
} from "../bubble/bubbleProtocol";
import {
  holdPetExpression, isCurrent, micCommands, setPetExpression, wakeAvatar, type ChatMode, type Session, type
  Stage, type TouchReaction, type Turn,
} from "./petSession";
import type { PetState } from "./usePetState";
import type { PetTurns } from "./usePetTurns";
import { bubbleAudioKey, type PetVoice } from "./usePetVoice";

const AUTO_PEEK_QUIET_MS = 15_000;
export const VOICE_NOTICE_AUTO_HIDE_MS = 5_000;

export function shouldAutoHideVoiceNotice(notice: string): boolean {
  return !!notice && !notice.endsWith("…");
}

export function buildBubblePayload(params: {
  studyMode: PetState["studyMode"];
  error: string;
  avatarError: string;
  peeking: boolean;
  screenReply: PetState["screenReply"];
  reply: PetState["reply"];
  chatOnly: boolean;
  transcript: string;
  stage: Stage;
  touchReaction?: TouchReaction;
  bubbleReplaying: boolean;
  voiceNotice: string;
}): BubbleContentPayload {
  const {
    studyMode, error, avatarError, peeking, screenReply, reply, chatOnly,
    transcript, stage, touchReaction, bubbleReplaying, voiceNotice,
  } = params;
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
      ruby: screenReply.ruby,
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
      ruby: reply.response.ruby,
      echoJp: chatOnly ? null : reply.response.echoJp,
      echoRuby: !chatOnly && reply.response.echoJp ? reply.response.echoRuby : undefined,
      explanationZh: chatOnly ? null : reply.response.explanationZh,
      correction: chatOnly ? null : reply.response.correction,
      showCorrection,
      badge: transcript ? `「${transcript}」` : undefined,
      canReplay: !!reply.response.speechText.trim(),
      replaying: bubbleReplaying,
    };
  }
  if (transcript && stage === "processing") {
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
}
function effectiveChatMode(mode: ChatMode, companionMode: AppConfig_Serialize["companionMode"] | undefined): ChatMode {
  if (companionMode === "chatOnly") return "chat";
  if (companionMode === "studyOnly") return "explain";
  return mode;
}

const hintMotions: Record<string, string[]> = {
  greet: ["greet", "tap", "wave"], nod: ["nod", "head"], happy: ["happy", "joy"],
  shy: ["shy", "face"], angry: ["angry", "shake"], surprised: ["surprised", "shock"],
};

export function usePetChat(state: PetState, turns: PetTurns, voice: PetVoice) {
  const manualPeekRevision = useRef(0);
  const bubbleSyncQueue = useRef(Promise.resolve());
  const {
    session, autoPeek, speakFromBubble, replayFromBubble, latestBubblePayload, generation,
    modeSelected, touchBusyRef, touchVoiceRevision, autoPeekInFlightRef, autoPeekGenerationRef, lastInteractionEndedAt,
    bubbleInteractingRef, stage, setStage, audioPlaying, touchTtsBusy, bubbleInteracting,
    setBubbleInteracting, error, setError, voiceNotice, setVoiceNotice, avatarError, transcript,
    setTranscript, setMode, input, setInput, reply, setReply, screenReply, setScreenReply,
    touchReaction, setTouchReaction, peeking, setPeeking, autoPeekInterval, config, chatOnly, mode,
    scenes, setScenes, setActiveScene, sceneBusy, setSceneBusy, studyMode, study,
  } = state;

  const { beginTurn, reportVoiceFailure, endTurn, completeTurn, admitOperation } = turns;
  const { playSpeech } = voice;
  useEffect(() => {
    if (state.continuous || studyMode || autoPeekInterval === undefined) return;
    const timer = window.setInterval(() => autoPeek.current(), autoPeekInterval * 60_000);
    return () => window.clearInterval(timer);
  }, [autoPeekInterval, state.continuous, studyMode]);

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
  const bubbleReplaying = stage === "playing" || audioPlaying || touchTtsBusy;

  const bubblePayload = useMemo<BubbleContentPayload>(() => buildBubblePayload({
    studyMode, error, avatarError, peeking, screenReply, reply, chatOnly,
    transcript, stage, touchReaction, bubbleReplaying, voiceNotice,
  }), [studyMode, error, avatarError, peeking, screenReply, reply, chatOnly, transcript, stage, touchReaction, bubbleReplaying, voiceNotice]);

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
      ? (config?.petUi.bubble.touchAutoHideSecs ?? 2)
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

  // Auto-hide transient status notices (such as idle continuous-conversation exit)
  // unconditionally after 5s — even while hovered — while keeping active progress notices ("…").
  useEffect(() => {
    if (!shouldAutoHideVoiceNotice(voiceNotice)) return;
    const notice = voiceNotice;
    const timer = window.setTimeout(() => {
      if (generation !== session.current?.generation.current) return;
      setVoiceNotice((current) => (current === notice ? "" : current));
    }, VOICE_NOTICE_AUTO_HIDE_MS);
    return () => window.clearTimeout(timer);
  }, [voiceNotice, generation]);

  function dismissBubble(generation: string) {
    const runtime = session.current;
    if (!runtime?.alive || generation !== runtime.generation.current) return;
    runtime.startupGreeting = undefined;
    touchVoiceRevision.current++;
    if (runtime.turn?.continuous) turns.cancelContinuousTurn(runtime);
    else runtime.player.stop();
    bubbleInteractingRef.current = false;
    setBubbleInteracting(false);
    setTouchReaction(undefined);
    setReply(undefined);
    setScreenReply(undefined);
    setTranscript("");
    setError("");
    setVoiceNotice("");
  }

  useEffect(() => {
    let active = true;
    const unlisteners = [
      listen(BUBBLE_READY_EVENT, () => {
        if (!active) return;
        const payload = latestBubblePayload.current;
        if (payload.generation === session.current?.generation.current) void emitTo("bubble", BUBBLE_CONTENT_EVENT, payload).catch(console.error);
      }),
      listen<{ generation: string }>(BUBBLE_CLOSED_EVENT, ({ payload }) => {
        if (active && payload?.generation) dismissBubble(payload.generation);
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
    ];
    return () => {
      active = false;
      for (const listener of unlisteners) void listener.then((stop) => stop(), () => undefined);
    };
  }, []);
  async function changeScene(id: string) {
    const owner = session.current;
    if (!owner?.alive) return;
    const startedIn = owner.generation.current;
    setSceneBusy(true);
    setError("");
    try {
      const nextId = await commands.setActiveScene(id || null);
      if (!owner.alive) return;
      setActiveScene(nextId);
      const preset = scenes.find((item) => item.id === nextId);
      const runtime = session.current;
      if (preset && preset.openingJa && runtime?.alive && startedIn === runtime.generation.current &&
          !state.capture.current.continuous && !studyMode && !runtime.turn) {
        const ruby = await commands.furiganaJp(preset.openingJa).catch(() => []);
        if (!runtime.alive || state.capture.current.continuous || runtime.turn || startedIn !== runtime.generation.current) return;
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
            motionHint: null,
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
      if (owner.alive) setError(errorMessage(failure));
    } finally {
      if (owner.alive) setSceneBusy(false);
    }
  }

  async function submitText(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (studyMode || state.capture.current.continuous) return;
    const runtime = session.current;
    const text = input.trim();
    if (!text || !runtime?.config || runtime.clearing || sceneBusy ||
        (runtime.turn && runtime.turn.stage !== "playing")) return;
    runtime.startupGreeting = undefined;
    const revision = manualPeekRevision.current;
    const admitted = await admitOperation(runtime);
    if (state.capture.current.continuous || revision !== manualPeekRevision.current || admitted !== runtime.generation.current ||
        !runtime.alive || runtime.clearing || (runtime.turn && runtime.turn.stage !== "playing")) return;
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
    const hint = response.motionHint || "greet";
    const groups = runtime.avatar.getCapabilities?.().motionGroups ?? [];
    const group = (Object.hasOwn(hintMotions, hint) ? hintMotions[hint] : [hint]).map(name =>
      groups.find(group => group.toLowerCase() === name) ?? groups.find(group => group.toLowerCase().includes(name))
    ).find(Boolean);
    runtime.avatar.playMotion(group ?? hint);
    await playSpeech(runtime, turn, response.speechText, response.expression, {
      expectedRuby: response.ruby,
      bubbleKey: bubbleAudioKey(runtime.config, effectiveMode, response.speechText),
    });
  }

  async function peekScreen(auto: boolean) {
    if (state.capture.current.continuous) return;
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

    const admittedRevision = auto ? autoPeekGenerationRef.current : manualPeekRevision.current;
    const startedIn = await admitOperation(runtime);
    if (state.capture.current.continuous || admittedRevision !== (auto ? autoPeekGenerationRef.current : manualPeekRevision.current) ||
        startedIn !== runtime.generation.current || !runtime.alive || runtime.turn || runtime.clearing ||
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
      if (!isCurrent(runtime, turn) || manualPeekRevision.current !== admittedRevision || !response) return;
      setPeeking(false);
      setTranscript("");
      setReply(undefined);
      setTouchReaction(undefined);
      setScreenReply(response);
      wakeAvatar(runtime);
      turn.expressionRevision = setPetExpression(runtime, response.expression ?? "neutral");
      runtime.avatar.playMotion("greet");
      if (runtime.player.unlocked || await audioReady) {
        if (isCurrent(runtime, turn) && manualPeekRevision.current === admittedRevision) {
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

  function chooseMode(next: AppMode) {
    if (state.capture.current.continuous && (next === "vocab" || next === "pattern")) return;
    modeSelected.current = true;
    setError("");
    setScreenReply(undefined);
    setTouchReaction(undefined);
    const runtime = session.current;
    if (runtime) setPetExpression(runtime, "neutral");
    const changingStudy = next !== mode && (!!studyMode || next === "vocab" || next === "pattern");
    if (changingStudy) {
      autoPeekGenerationRef.current++;
      manualPeekRevision.current++;
      setPeeking(false);
      if (runtime) runtime.startupGreeting = undefined;
      if (runtime?.pendingRecord) {
        runtime.pendingRecord.end = "cancel";
        runtime.pendingRecord.studyResolve?.(null);
        runtime.pendingRecord = undefined;
      }
    }
    if (runtime?.turn && (changingStudy || runtime.turn.stage === "playing" || (next !== mode && runtime.turn.continuous))) {
      const turn = runtime.turn;
      if (turn.micStart && (turn.stage === "starting" || turn.stage === "recording")) {
        turn.requestedEnd = "cancel";
        void micCommands.run(() => commands.cancelMicRecording()).catch(console.error);
      }
      turn.studyResolve?.(null);
      runtime.player.stop();
      if (turn.stage === "processing") setTranscript("");
      endTurn(runtime);
    }
    setMode(next);
  }

  function applyChatConfig(runtime: Session, previous: AppConfig_Serialize | null, config: AppConfig_Serialize) {
    if (previous) {
      const before = previous.screenPeek, after = config.screenPeek;
      const privacyChanged = before.captureScope !== after.captureScope ||
        before.sendWindowTitle !== after.sendWindowTitle || before.maxImageWidth !== after.maxImageWidth ||
        JSON.stringify(before.blockedWindowKeywords) !== JSON.stringify(after.blockedWindowKeywords) ||
        (before.visionBaseUrl || previous.llm.baseUrl) !== (after.visionBaseUrl || config.llm.baseUrl) ||
        (before.visionApiKey || previous.llm.apiKey) !== (after.visionApiKey || config.llm.apiKey);
      if (privacyChanged) manualPeekRevision.current++;
      if (privacyChanged || before.autoEnabled !== after.autoEnabled) autoPeekGenerationRef.current++;
    }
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
  }

  return { dismissBubble, applyChatConfig, changeScene, submitText, respond, peekScreen, chooseMode };
}
