import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  BUBBLE_FURIGANA_STORAGE_KEY, BUBBLE_FURIGANA_SYNC_EVENT, readStoredBubbleFurigana,
} from "../bubble/bubbleProtocol";
import type { AvatarReactionKind } from "../../avatar/controller";
import type {
  AppConfig_Serialize, AppMode, ChatTurnResponse_Serialize, ScenePresetDto, ScreenPeekResponse,
} from "../../bindings";
import type { BubbleContentPayload } from "../bubble/bubbleProtocol";
import { useDailyStudy } from "./DailyStudy";
import {
  MissingVoiceModel, type AvatarGesture, type ChatMode, type ContinuousPhase, type RecordGesture, type Session, type
  Stage, type TouchReaction, type Turn,
} from "./petSession";

export function usePetState() {
  const host = useRef<HTMLDivElement>(null);
  const session = useRef<Session | null>(null);
  const autoPeek = useRef<() => void>(() => undefined);
  const speakFromBubble = useRef<(text: string) => void>(() => undefined);
  const replayFromBubble = useRef<() => void>(() => undefined);
  const triggerTouch = useRef<(kind: AvatarReactionKind) => void>(() => undefined);
  const latestBubblePayload = useRef<BubbleContentPayload>({ kind: "empty" });
  const [generation, setGeneration] = useState("0");
  const shortcutTurn = useRef<Turn | null>(null);
  const recordGesture = useRef<RecordGesture | null>(null);
  const avatarGesture = useRef<AvatarGesture | null>(null);
  const modeSelected = useRef(false);
  const [hardMuted, setHardMuted] = useState(false);
  const [continuous, setContinuous] = useState(false);
  const [phase, setPhase] = useState<ContinuousPhase>("idle");
  const capture = useRef({ muted: false, continuous: false, generation: 0 });
  const whisperWarmed = useRef(false);
  const touchBusyRef = useRef(false);
  const touchVoiceRevision = useRef(0);
  const lastBubbleAudioRef = useRef<{ key: string; wavs: string[] } | undefined>(undefined);
  const speakLockRef = useRef(false);
  const autoPeekInFlightRef = useRef(false);
  const autoPeekGenerationRef = useRef(0);
  const lastInteractionEndedAt = useRef(0);
  const bubbleInteractingRef = useRef(false);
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
  const [aivisFailure, setAivisFailure] = useState("");
  const [voiceNotice, setVoiceNotice] = useState("");
  const [avatarError, setAvatarError] = useState("");
  const [transcript, setTranscript] = useState("");
  const [selectedMode, setMode] = useState<AppMode>("chat");
  const [input, setInput] = useState("");
  const [furigana, setFurigana] = useState(readStoredBubbleFurigana);
  useEffect(() => {
    let active = true;
    const subscription = listen<boolean>(BUBBLE_FURIGANA_SYNC_EVENT, ({ payload }) => {
      if (active && typeof payload === "boolean") setFurigana(payload);
    });
    const onStorage = (event: StorageEvent) => {
      if (event.key === BUBBLE_FURIGANA_STORAGE_KEY) setFurigana(readStoredBubbleFurigana());
    };
    window.addEventListener("storage", onStorage);
    void subscription.catch(() => undefined);
    return () => {
      active = false;
      window.removeEventListener("storage", onStorage);
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, []);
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
  const modeLocked = clearing || sceneBusy || study.submitting || (stage !== "idle" && stage !== "playing");
  const canStartTurn = ready && !modeLocked;
  const canRecordStudy = !!(study.word || study.pattern) && !study.feedback && !study.submitting;
  return {
    hardMuted, setHardMuted, continuous, setContinuous, phase, setPhase, capture,
    host, session, autoPeek, speakFromBubble, replayFromBubble, triggerTouch, latestBubblePayload,
    generation, setGeneration, shortcutTurn, recordGesture, avatarGesture, modeSelected,
    whisperWarmed, touchBusyRef, touchVoiceRevision, lastBubbleAudioRef, speakLockRef,
    autoPeekInFlightRef, autoPeekGenerationRef, lastInteractionEndedAt, bubbleInteractingRef, ready,
    setReady, micWarmingUp, setMicWarmingUp, stage, setStage, audioPlaying, setAudioPlaying,
    touchTtsBusy, setTouchTtsBusy, bubbleInteracting, setBubbleInteracting, dialogOffsetY,
    setDialogOffsetY, studyCardSize, setStudyCardSize, menuMaxWidth, setMenuMaxWidth, chatMaxWidth,
    setChatMaxWidth, auxWidths, setAuxWidths, error, errorRef, setError, voiceNotice,
    aivisFailure, setAivisFailure, setVoiceNotice, avatarError, setAvatarError, transcript, setTranscript, setMode, input,
    setInput, furigana, setFurigana, clearing, setClearing, reply, setReply, screenReply,
    setScreenReply, touchReaction, setTouchReaction, peeking, setPeeking, autoPeekInterval,
    setAutoPeekInterval, config, setConfig, asrElapsedMs, setAsrElapsedMs, resourceHint,
    setResourceHint, textOpen, setTextOpen, menu, expanded, chatOnly, mode, showLlmSetup,
    setShowLlmSetup, scenes, setScenes, activeScene, setActiveScene, sceneBusy, setSceneBusy,
    studyMode, study, modeLocked, canStartTurn, canRecordStudy,
  };
}

export type PetState = ReturnType<typeof usePetState>;
