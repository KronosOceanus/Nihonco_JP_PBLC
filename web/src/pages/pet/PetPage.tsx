import { listen } from "@tauri-apps/api/event";
import {
  useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent,
  type ReactNode, type WheelEvent as ReactWheelEvent,
} from "react";
import { AvatarAudioPlayer } from "../../avatar/audio_player";
import { FallbackSpriteAvatar } from "../../avatar/sprite";
import { commands, type AivisStatus_Serialize, type PetMenuConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { resolveBubbleThemeVars, resolveBubbleToneVars, resolveCardBackdrop, useBubbleBackgroundLibrary } from "../../theme/bubbleTheme";
import { BUBBLE_PREVIEW_EVENT, type BubblePreviewPayload } from "../bubble/bubbleProtocol";
import { CHAT_CLEARED_EVENT, ChatGeneration } from "./chatGeneration";
import { CompactPetBar } from "./CompactPetBar";
import { DailyStudyCard } from "./DailyStudy";
import { clamp, computeBalancedMenuRows } from "./dialogLayout";
import { cancelExpressionReset, micCommands, writePetUi, type ContinuousPhase, type Session, type Stage } from "./petSession";
import { useLive2dBridge } from "./useLive2dBridge";
import { usePetChat } from "./usePetChat";
import { usePetRecording } from "./usePetRecording";
import { usePetState } from "./usePetState";
import { usePetToolbar } from "./usePetToolbar";
import { usePetTurns } from "./usePetTurns";
import { usePetVoice } from "./usePetVoice";

const MIDDLE_CLICK_COOLDOWN_MS = 350;
const COMPACT_MIN_SCALE = 0.65;
const COMPACT_MAX_MANUAL_SCALE = 1.6;
const stageLabels: Record<Stage, string> = {
  idle: "语音输入",
  starting: "准备麦克风…",
  recording: "结束输入",
  processing: "思考中…",
  playing: "打断并输入",
};
// The playback announcement protects capture before Web Audio starts. Only the
// player's actual audio callback can make the UI say that speech is playing.
export function continuousPhaseLabel(phase: ContinuousPhase, stage: Stage, audioPlaying: boolean) {
  if (audioPlaying) return "播报中";
  if (phase === "cooldown") return "回声冷却中";
  if (stage === "playing" || phase === "playing") return "准备播报";
  if (stage === "processing" || phase === "thinking") return "思考中";
  if (phase === "recognizing") return "识别中";
  if (phase === "speaking") return "说话中";
  if (phase === "listening") return "聆听中";
  return "准备中";
}

export function petMicMenuVisibility(menu: PetMenuConfig_Serialize | undefined, continuous: boolean, hardMuted: boolean) {
  return {
    continuousButton: continuous || (menu?.showContinuousButton ?? true),
    hardMuteButton: hardMuted || (menu?.showHardMuteButton ?? false),
  };
}

export function PetPage() {
  const lastMiddleClickAt = useRef(0);
  const auxItemRefs = useRef<Record<string, HTMLElement | null>>({});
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
  const dialogEl = useRef<HTMLDivElement>(null);
  const compactDragActive = useRef(false);
  const state = usePetState();
  const turns = usePetTurns(state);
  const voice = usePetVoice(state, turns);
  const chat = usePetChat(state, turns, voice);
  const bridge = useLive2dBridge(state, compactDragActive);
  const recording = usePetRecording(state, turns, chat.respond, { ...chat, ...bridge }, voice.playWakeReply);
  const {
    host, session, autoPeek, speakFromBubble, replayFromBubble, triggerTouch, avatarGesture,
    modeSelected, whisperWarmed, ready, setReady, micWarmingUp, stage, audioPlaying, touchTtsBusy,
    dialogOffsetY, setDialogOffsetY, studyCardSize, setStudyCardSize, menuMaxWidth, chatMaxWidth,
    auxWidths, setAuxWidths, setError, setMode, input, setInput, furigana, setFurigana, clearing,
    peeking, setAutoPeekInterval, config, setConfig, asrElapsedMs, resourceHint, textOpen,
    setTextOpen, menu, expanded, chatOnly, mode, showLlmSetup, setShowLlmSetup, scenes, activeScene,
    sceneBusy, studyMode, study, modeLocked, canStartTurn,
  } = state;
  const compact = !!menu?.collapsed && !studyMode;
  const [compactZoom, setCompactZoom] = useState(1);
  const compactBaseScale = Math.min(menuMaxWidth / 280, clamp(menuMaxWidth / 360, 0.72, 1.25));
  const compactScale = Math.max(COMPACT_MIN_SCALE, compactBaseScale * compactZoom);
  const { toolbar, offset: compactOffsetY, compactDrag } = usePetToolbar(compact, compact ? menu?.compactOffsetY ?? 0 : 0,
    compactDragActive, async (offset) => {
      const runtime = session.current;
      if (!runtime?.alive) return;
      try {
        await writePetUi(runtime, { menu: { compactOffsetY: offset } });
      } catch (failure) {
        setError(errorMessage(failure));
        throw failure;
      }
    });

  function onCompactWheel(event: ReactWheelEvent<HTMLButtonElement>) {
    if (!event.deltaY || event.ctrlKey || compactDragActive.current) return;
    const sensitivity = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 0.03 :
      event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? 0.12 : 0.00085;
    const factor = Math.exp(clamp(-event.deltaY * sensitivity, -0.25, 0.25));
    setCompactZoom((zoom) => clamp(
      Math.max(COMPACT_MIN_SCALE / compactBaseScale, zoom) * factor,
      COMPACT_MIN_SCALE / compactBaseScale,
      COMPACT_MAX_MANUAL_SCALE,
    ));
  }

  useEffect(() => {
    const stopPlayback = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      const runtime = session.current;
      if (!runtime) return;
      if (runtime.turn?.continuous) turns.cancelContinuousTurn(runtime);
      else runtime.player.stop();
    };
    window.addEventListener("keydown", stopPlayback);
    return () => window.removeEventListener("keydown", stopPlayback);
  }, [session]);

  const { observeGeneration, admitOperation, clearHistory } = turns;
  const { replayCurrentBubble, speakWord, attachStartupVoice } = voice;
  const { changeScene, submitText, peekScreen, chooseMode } = chat;
  const { startRecording, finishRecording, captureStudyVoice, onRecordDown, onRecordEnd } = recording;
  const { scheduleDialog, setAvatarOffset, handleTouchReaction, onAvatarDown, onAvatarMove, onAvatarEnd, attachAvatar } = bridge;

  useLayoutEffect(scheduleDialog, [config, resourceHint, state.aivisFailure, showLlmSetup, mode, study.word, study.pattern, study.feedback, scheduleDialog]);

  // One mount owns the native session. Long-lived listeners capture this session;
  // render-dependent user actions are refreshed in the layout effect below.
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
      player: new AvatarAudioPlayer(voice.notifyPlayback),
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
    const avatar = attachAvatar(runtime, fallback, container, report);
    const listeners: Promise<() => void>[] = [];
    let configRevision = 0;
    const startup = attachStartupVoice(runtime, avatar.waitForAvatar, report);
    const loadConfig = async () => {
      const revision = ++configRevision;
      try {
        const [config, rates] = await Promise.all([commands.getConfig(), commands.getAvatarFrameRates()]);
        if (!runtime.alive || revision !== configRevision) return;
        const previous = runtime.config;
        runtime.config = config;
        chat.applyChatConfig(runtime, previous, config);
        voice.applyVoiceConfig(runtime, previous, config);
        setConfig(config);
        setFurigana(config.petUi.bubbleShowFurigana);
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
        if (!modeSelected.current) setMode(config.mode);
        if (avatarGesture.current?.button !== 2 && !runtime.offsetSaving) {
          setAvatarOffset(runtime, config.avatar.offsetY ?? 0);
        }
        if (!config.tts.startupGreeting) runtime.startupGreeting = undefined;
        avatar.configure(config, rates);
        setReady(true);
        startup.configure(config, previous);
      } catch (failure) {
        if (runtime.alive && revision === configRevision && !runtime.config) void avatar.showFallback();
        report(failure);
      }
    };
    listeners.push(listen<string>(CHAT_CLEARED_EVENT, ({ payload }) => {
      if (runtime.alive) observeGeneration(runtime, payload);
    }));
    listeners.push(listen<AivisStatus_Serialize>("aivis-status-changed", ({ payload }) => {
      startup.receiveStatus(payload);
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
      startup.receiveSnapshot(snapshot);
      void loadConfig();
    });
    window.addEventListener("pointerdown", startup.onInteraction, true);
    window.addEventListener("keydown", startup.onInteraction, true);
    return () => {
      runtime.alive = false;
      session.current = null;
      cancelExpressionReset(runtime);
      avatar.stopPolling();
      startup.clearAivisNoticeTimer();
      avatar.disconnectLayout();
      for (const listener of listeners) void listener.then((stop) => stop(), () => {});
      avatar.detachHover();
      window.removeEventListener("pointerdown", startup.onInteraction, true);
      window.removeEventListener("keydown", startup.onInteraction, true);
      avatar.dispose();
      const turn = runtime.turn;
      turn?.continuousTurn?.release();
      if (turn?.micStart && (turn.stage === "starting" || turn.stage === "recording" || turn.requestedEnd === "cancel")) {
        void micCommands.run(() => commands.cancelMicRecording()).catch(report);
      }
      turn?.studyResolve?.(null);
      void runtime.player.dispose().catch(report);
    };
  }, [scheduleDialog, setAvatarOffset, setError]);
  useLayoutEffect(() => {
    autoPeek.current = () => void peekScreen(true);
    speakFromBubble.current = (text) => void speakWord(text, "screenPeek");
    replayFromBubble.current = () => void replayCurrentBubble();
    triggerTouch.current = (kind) => handleTouchReaction(kind);
  });
  const persistStudyCardLayout = useCallback((next: { offsetY?: number; width?: number | null; height?: number | null }) => {
    window.clearTimeout(studyLayoutSaveTimer.current);
    studyLayoutSaveTimer.current = window.setTimeout(() => {
      const runtime = session.current;
      if (!runtime?.alive) return;
      void writePetUi(runtime, {
        ...(next.offsetY !== undefined ? { studyCardOffsetY: clamp(Math.round(next.offsetY), 0, 900) } : {}),
        ...(next.width !== undefined ? { studyCardWidth: next.width === null ? null : clamp(Math.round(next.width), 220, 640) } : {}),
        ...(next.height !== undefined ? { studyCardHeight: next.height === null ? null : clamp(Math.round(next.height), 160, 720) } : {}),
      }).catch(() => undefined);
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
  const { continuous, hardMuted, phase } = state;
  const { continuousButton, hardMuteButton } = petMicMenuVisibility(menu, continuous, hardMuted);
  const activePhase = continuousPhaseLabel(phase, stage, audioPlaying);
  const compactPhase = phase === "listening" && activePhase === "聆听中" ? "聆听中（可以说了）" : activePhase;
  const openSettings = () => void commands.openSettingsWindow(null).catch((failure) => setError(errorMessage(failure)));
  const lockHint = continuous ? "连续对话中，请先结束对话" : undefined;
  const scene = scenes.find(({ id }) => id === activeScene);
  const canSubmit = !continuous && canStartTurn && !!input.trim();
  const grammarActive = mode === "explain" || config?.companionMode === "studyOnly";
  const { assets: backgroundAssets } = useBubbleBackgroundLibrary();
  const [studyPreview, setStudyPreview] = useState<Extract<BubblePreviewPayload, { active: true }> | null>(null);
  useEffect(() => {
    let mounted = true;
    let sentAt = -Infinity;
    const subscription = listen<BubblePreviewPayload>(BUBBLE_PREVIEW_EVENT, ({ payload }) => {
      if (!mounted || payload.sentAt < sentAt) return;
      sentAt = payload.sentAt;
      setStudyPreview(payload.active ? payload : null);
    });
    void subscription.catch(() => undefined);
    return () => {
      mounted = false;
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, []);
  const darkMode = config?.petUi.darkMode ?? false;
  const studyBackdrop = studyMode
    ? studyPreview?.backdrops[studyMode] ?? resolveCardBackdrop(config?.petUi.bubble ?? {}, studyMode, backgroundAssets, darkMode)
    : undefined;
  const studyThemeStyle = useMemo(
    () => ({
      ...resolveBubbleThemeVars(studyPreview ?? config?.petUi.bubble ?? {}, darkMode),
      ...resolveBubbleToneVars(studyPreview ?? config?.petUi.bubble ?? {}, darkMode),
    }) as CSSProperties,
    [config?.petUi.bubble, studyPreview, darkMode],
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
          title={lockHint} disabled={continuous || clearing || sceneBusy || study.submitting} aria-pressed={mode === "vocab"}
          onClick={() => chooseMode(mode === "vocab" ? "chat" : "vocab")}>单词</button>,
      });
    }
    if (!chatOnly && menu.showPatternButton) {
      auxItems.push({
        id: "pattern",
        fallbackWidth: 50,
        learning: true,
        node: <button key="pattern" ref={bindRef("pattern")} type="button" className="pet-learning" data-pet-control
          title={lockHint} disabled={continuous || clearing || sceneBusy || study.submitting} aria-pressed={mode === "pattern"}
          onClick={() => chooseMode(mode === "pattern" ? "chat" : "pattern")}>句型</button>,
      });
    }
    if (menu.showScreenPeekButton) {
      auxItems.push({
        id: "screenPeek",
        fallbackWidth: 50,
        node: <button key="screenPeek" ref={bindRef("screenPeek")} type="button" data-pet-control title={lockHint ?? "看一眼屏幕"}
          disabled={continuous || !canStartTurn || stage !== "idle"} onClick={() => void peekScreen(false)}>看屏</button>,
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
      {hardMuteButton && <button type="button" data-pet-control className="pet-mute" aria-pressed={hardMuted}
        title={hardMuted ? "已彻底闭麦，点击解除" : "彻底闭麦"} onClick={() => void recording.toggleMute()}>
        {hardMuted ? "⊘ 解除闭麦" : "闭麦"}
      </button>}
      {continuous ? <button type="button" data-pet-control className="pet-record" data-recording="true" data-continuous="true"
        onClick={() => void recording.toggleContinuous()}>结束对话 · {activePhase}</button> : <>
          <button
            type="button"
            className="pet-record"
            data-pet-control
            data-recording={!studyMode && (stage === "starting" || stage === "recording")}
          disabled={hardMuted || !!studyMode || !ready || micWarmingUp || clearing || sceneBusy || stage === "processing"}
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
        {continuousButton && <button type="button" data-pet-control className="pet-continuous" disabled={hardMuted || !ready || micWarmingUp || !!studyMode || peeking || stage !== "idle" || clearing || sceneBusy}
          title={recording.wakeIndicator} onClick={() => void recording.toggleContinuous()}>连续对话</button>}</>}
          {!studyMode && (stage === "starting" || stage === "recording") && (
            <button type="button" data-pet-control className="pet-cancel" aria-label="取消语音输入"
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
  return (
    <main
      className="pet"
      data-dark={darkMode ? "true" : undefined}
      onMouseDownCapture={(event) => {
        if (event.button !== 1) return;
        event.preventDefault();
        const now = performance.now();
        if (now - lastMiddleClickAt.current < MIDDLE_CLICK_COOLDOWN_MS) return;
        lastMiddleClickAt.current = now;
        const runtime = session.current;
        if (runtime?.config) void writePetUi(runtime, (ui) => ({
          menu: { collapsed: !ui.menu.collapsed },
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
          {state.aivisFailure && <div role="status">
            <p>{state.aivisFailure}</p>
            <button type="button" onClick={() => void voice.restartAivis()}>重启配音引擎</button>
          </div>}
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
                hardMuted={hardMuted}
                blocked={!canStartTurn}
                speaking={stage === "playing" || audioPlaying || touchTtsBusy}
                furigana={furigana}
                themeStyle={studyThemeStyle}
                backdrop={studyBackdrop}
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
      {!studyMode && expanded && menu?.showTextInputButton && textOpen && (
        <form className="pet-chat-input" data-pet-control style={{ maxWidth: `${chatMaxWidth}px` }} onSubmit={(event) => void submitText(event)}>
          <button type="button" className="pet-chat-clear" disabled={!ready || clearing} onClick={() => void clearHistory()}>清空上下文</button>
          <input autoFocus aria-label="对话输入" placeholder="日语或中文"
            value={input} onChange={(event) => setInput(event.target.value)} />
          <button type="submit" className="pet-chat-send" disabled={!canSubmit} title={lockHint}>发送</button>
        </form>
      )}
      {compactDrag ? <div key="compact" ref={toolbar} className="pet-compact-bar" role="group" aria-label="桌宠简洁菜单" style={{
        width: menuMaxWidth * compactScale / compactBaseScale,
        "--pet-compact-scale": compactScale,
        transform: "translateY(" + -compactOffsetY + "px)",
      } as CSSProperties}>
        <CompactPetBar input={input} setInput={setInput} inputDisabled={continuous || !canStartTurn}
          canSubmit={canSubmit} onSubmit={(event) => void submitText(event)}
          hardMuted={hardMuted} recording={!continuous && (stage === "starting" || stage === "recording")}
          recordDisabled={continuous || !ready || micWarmingUp || clearing || sceneBusy || stage === "processing"}
          recordLabel={hardMuted ? "已彻底闭麦，点击解除" : lockHint ?? recordLabel + " · 按住说话，Esc 取消"}
          onRecordDown={onRecordDown} onRecordEnd={onRecordEnd} onRecordKey={() => {
            if (stage === "starting" || stage === "recording") void finishRecording();
            else void startRecording();
          }} onUnmute={() => void recording.toggleMute()}
          continuous={continuous}
          continuousDisabled={hardMuted || !ready || micWarmingUp || peeking || stage !== "idle" || clearing || sceneBusy}
          continuousLabel={continuous ? compactPhase + " · 点击结束连续对话" : "开启连续对话"}
          onToggleContinuous={() => void recording.toggleContinuous()}
          onSettings={() => { if (!compactDragActive.current) openSettings(); }} onSettingsWheel={onCompactWheel} drag={compactDrag} />
        </div> : <div
        key="full"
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
      </div>}
    </main>
  );
}
