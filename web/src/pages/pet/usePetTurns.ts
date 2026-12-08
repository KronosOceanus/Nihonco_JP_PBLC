import { commands } from "../../bindings";
import { errorMessage } from "../../errors";
import {
  MissingVoiceModel, holdPetExpression, isCurrent, micCommands, setPetExpression, wakeAvatar, type
  Session, type Turn,
} from "./petSession";
import type { PetState } from "./usePetState";
import { isTtsStarting } from "./usePetVoice";

export function usePetTurns(state: PetState) {
  const {
    session, latestBubblePayload, setGeneration, shortcutTurn, recordGesture, touchBusyRef,
    touchVoiceRevision, lastBubbleAudioRef, speakLockRef, autoPeekInFlightRef,
    autoPeekGenerationRef, lastInteractionEndedAt, bubbleInteractingRef, setStage, setTouchTtsBusy,
    setBubbleInteracting, setError, setVoiceNotice, setTranscript, setClearing, setReply,
    setScreenReply, setTouchReaction, setPeeking, setAsrElapsedMs, setResourceHint,
  } = state;

  function setTurnStage(turn: Turn, next: Turn["stage"]) {
    turn.stage = next;
    setStage(next);
  }

  function beginTurn(runtime: Session, turn: Turn, text = "") {
    runtime.startupGreeting = undefined;
    turn.generation = runtime.generation.current;
    autoPeekGenerationRef.current++;
    runtime.turn?.continuousTurn?.release();
    runtime.turn = turn;
    setAsrElapsedMs(undefined);
    setResourceHint(undefined);
    touchVoiceRevision.current++;
    runtime.player.stop();
    wakeAvatar(runtime);
    if (turn.stage !== "starting") prepareTurnBubble(turn, text);
    setStage(turn.stage);
  }

  function prepareTurnBubble(turn: Turn, text: string) {
    setTouchReaction(undefined);
    setError("");
    setVoiceNotice("");
    if (turn.mode === "chat" || turn.mode === "explain") {
      setTranscript(text);
      setReply(undefined);
      setScreenReply(undefined);
    }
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

  function endTurn(runtime: Session, onRelease = (release: () => void) => release()) {
    const turn = runtime.turn;
    holdPetExpression(runtime, turn?.expressionRevision);
    runtime.turn = null;
    if (turn?.continuousTurn) onRelease(turn.continuousTurn.release);
    lastInteractionEndedAt.current = performance.now();
    setStage("idle");
  }

  function cancelContinuousTurn(runtime: Session) {
    if (!runtime.turn?.continuous) return;
    runtime.player.stop();
    if (runtime.turn.stage === "processing") setTranscript("");
    endTurn(runtime);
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
      old?.continuousTurn?.release();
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
    const characterId = state.config?.activeCharacterId;
    if (!runtime || runtime.clearing || !characterId) return;
    runtime.clearing = true;
    setClearing(true);
    try {
      const next = await commands.clearChatHistory(characterId);
      if (runtime.alive) observeGeneration(runtime, next);
    } catch (failure) {
      if (runtime.alive) setError(errorMessage(failure));
    } finally {
      runtime.clearing = false;
      if (runtime.alive) setClearing(false);
    }
  }
  return { setTurnStage, beginTurn, prepareTurnBubble, reportVoiceFailure, endTurn, cancelContinuousTurn, completeTurn, observeGeneration, admitOperation, clearHistory };
}

export type PetTurns = ReturnType<typeof usePetTurns>;
