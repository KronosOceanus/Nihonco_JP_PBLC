import { emitTo, listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState, type CSSProperties, type MouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { commands, type BubbleConfig_Serialize, type BubbleGeometryDto, type LookupResult_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { cardBackdropVars, resolveBubbleThemeVars, resolveBubbleToneVars, resolveCardBackdrop,
  useBubbleBackgroundLibrary, type BackgroundSettings, type BubbleTheme } from "../../theme/bubbleTheme";
import { ChatGeneration, CHAT_CLEARED_EVENT } from "../pet/chatGeneration";
import { JapaneseText } from "../pet/JapaneseText";
import {
  BUBBLE_CLEAN_MODE_STORAGE_KEY, BUBBLE_CLOSED_EVENT, BUBBLE_CONTENT_EVENT, BUBBLE_FONT_SIZE_SYNCED_EVENT,
  BUBBLE_FURIGANA_STORAGE_KEY, BUBBLE_FURIGANA_SYNC_EVENT, BUBBLE_INTERACTION_EVENT, BUBBLE_LANG_MODE_STORAGE_KEY,
  BUBBLE_PREVIEW_EVENT, BUBBLE_READY_EVENT, BUBBLE_REPLAY_EVENT, BUBBLE_SPEAK_EVENT,
  readStoredBubbleCleanMode, readStoredBubbleFurigana, readStoredBubbleLangMode,
  type BubbleContentPayload, type BubbleInteractionPayload, type BubbleLangMode, type BubblePreviewPayload,
} from "./bubbleProtocol";

const MIDDLE_CLICK_COOLDOWN_MS = 250;

const langModeOrder: readonly BubbleLangMode[] = ["both", "jp", "zh"];
const langModeLabels: Record<BubbleLangMode, string> = { both: "中日", jp: "日", zh: "中" };
const langModeTitles: Record<BubbleLangMode, string> = {
  both: "当前：中日双语（点击切换为仅显示日语）",
  jp: "当前：只显示日语（点击切换为只显示中文）",
  zh: "当前：只显示中文（点击切换为中日双语）",
};

const defaultWidth = 360;
const defaultHeight = 220;
const defaultFontSize = 14;
const minWidth = 200;
const minHeight = 90;
const resizeEdges = ["n", "e", "s", "w", "ne", "se", "sw", "nw"] as const;
type ResizeEdge = typeof resizeEdges[number];
type Geometry = Pick<BubbleGeometryDto, "width" | "height" | "offsetY" | "scale">;
type Preview = Extract<BubblePreviewPayload, { active: true }>;
type Appearance = Pick<BubbleConfig_Serialize, "opacity" | "fontSizePx" | "fontSizeMode" | "allowTextSelect"> & Partial<BubbleTheme & BackgroundSettings>;

const defaultAppearance: Appearance = { opacity: 0.94, fontSizePx: defaultFontSize, fontSizeMode: "auto", allowTextSelect: true };
const emptyContent: BubbleContentPayload = { kind: "empty" };
const previewContent: BubbleContentPayload = {
  kind: "chat",
  replyJp: "今日も一緒に日本語を楽しもう！",
  replyZh: "今天也一起享受日语学习吧！",
  ruby: [
    { text: "今日", reading: "きょう" }, { text: "も", reading: null }, { text: "一緒", reading: "いっしょ" },
    { text: "に", reading: null }, { text: "日本語", reading: "にほんご" }, { text: "を", reading: null },
    { text: "楽", reading: "たの" }, { text: "しもう！", reading: null },
  ],
};

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value));
}

function sizeRatio({ width, height }: Geometry) {
  return Math.sqrt((width * height) / (defaultWidth * defaultHeight));
}

function sizedGeometry(base: Geometry, width: number, height: number): Geometry {
  const next = { ...base, width, height };
  return { ...next, scale: clamp(sizeRatio(next), 0.55, 2.2) };
}

function wheelGeometry(base: BubbleGeometryDto, grow: boolean): Geometry {
  const { width, height, maxWidth, maxHeight, maxArea } = base;
  const smallest = Math.max(minWidth / width, minHeight / height);
  const largest = Math.min(maxWidth / width, maxHeight / height, Math.sqrt(maxArea / (width * height)));
  const factor = clamp(grow ? 1.15 : 1 / 1.15, smallest, largest);
  if (factor === 1) return base;
  const round = factor === largest ? Math.floor : Math.round;
  return sizedGeometry(base, round(width * factor), round(height * factor));
}

function dragGeometry(base: BubbleGeometryDto, edge: ResizeEdge, dx: number, dy: number): Geometry {
  // Horizontal edges move symmetrically around the pet's center line.
  const horizontal = edge.includes("e") ? 1 : edge.includes("w") ? -1 : 0;
  const vertical = edge.includes("s") ? 1 : edge.includes("n") ? -1 : 0;
  const maxWidth = vertical ? base.maxWidth : Math.min(base.maxWidth, Math.floor(base.maxArea / base.height));
  const maxHeight = horizontal ? base.maxHeight : Math.min(base.maxHeight, Math.floor(base.maxArea / base.width));
  const width = clamp(Math.round(base.width + 2 * horizontal * dx), minWidth, maxWidth);
  const height = clamp(Math.round(base.height + vertical * dy), minHeight, maxHeight);
  const factor = Math.min(1, Math.sqrt(base.maxArea / (width * height)));
  const fitHeight = Math.max(minHeight, Math.floor(height * factor));
  const fitWidth = clamp(Math.floor(width * factor), minWidth, Math.floor(base.maxArea / fitHeight));
  return sizedGeometry(base, fitWidth, fitHeight);
}

function bindBubbleMotion(element: HTMLElement, callbacks: {
  getCurrentFontSizePx: () => number;
  onResize: (fontSizePx: number) => boolean;
  onZoom: (percent: number) => void;
  onInteraction: (active: boolean) => void;
  onSave: (bubble: BubbleConfig_Serialize) => void;
  onError: (error: unknown) => void;
}) {
  type FontAnchor = { fontSizePx: number; ratio: number };
  type GeometryRequest = { target: Geometry; anchor: FontAnchor };
  let mounted = true;
  let geometry: BubbleGeometryDto | undefined;
  let pending: GeometryRequest | undefined;
  let inFlight: GeometryRequest | undefined;
  let gesture: { pointerId: number; x: number; y: number; start: BubbleGeometryDto; edge: ResizeEdge; anchor: FontAnchor } | undefined;
  let nativeDragging = false;
  let running = false;
  let frame: number | undefined;
  let wheelAnchor: FontAnchor | undefined;
  let wheelTimer: number | undefined;
  let refreshRequested = false;
  let saveRequested = false;
  let sizeChanged = false;
  let offsetChanged = false;
  let autoFontSize: number | undefined;

  function refresh() {
    refreshRequested = true;
    schedule();
  }

  function canRefreshGeometry() {
    return !saveRequested && !pending && !inFlight && !sizeChanged && !offsetChanged &&
      !nativeDragging && !gesture && !wheelAnchor;
  }

  function schedule() {
    if (!mounted || running || nativeDragging || frame !== undefined) return;
    if (!pending && !saveRequested && !(refreshRequested && canRefreshGeometry())) return;
    // Throttle updates and retain the newest target while native IPC is busy.
    frame = window.requestAnimationFrame(() => {
      frame = undefined;
      if (!nativeDragging && !running) void flush();
    });
  }

  async function flush() {
    const request = pending;
    pending = undefined;
    inFlight = request;
    running = true;
    try {
      if (request && geometry) {
        const { target: { width, height, offsetY, scale }, anchor } = request;
        const before = geometry;
        const applied = await commands.setBubbleGeometry(width, height, offsetY ?? 0, scale ?? 1, true);
        if (!mounted) return;
        geometry = applied;
        const ratio = sizeRatio(applied);
        callbacks.onZoom(Math.round(100 * ratio));
        if (applied.width !== before.width || applied.height !== before.height) {
          sizeChanged = true;
          const fontSize = clamp(Math.round(anchor.fontSizePx * (ratio / anchor.ratio)), 11, 28);
          autoFontSize = callbacks.onResize(fontSize) ? fontSize : undefined;
        }
        if (applied.offsetY !== before.offsetY) offsetChanged = true;
      } else if (saveRequested) {
        saveRequested = false;
        if (!geometry || (!sizeChanged && !offsetChanged)) return;
        const { width, height, scale, offsetY } = geometry;
        const saved = await commands.patchPetUi({
          bubble: {
            ...(sizeChanged ? { width, height, scale } : {}),
            ...(offsetChanged ? { offsetY } : {}),
          },
        }, autoFontSize ?? null);
        sizeChanged = false;
        offsetChanged = false;
        autoFontSize = undefined;
        callbacks.onSave(saved.petUi.bubble);
      } else if (refreshRequested && canRefreshGeometry()) {
        refreshRequested = false;
        const refreshed = await commands.getBubbleGeometry();
        // A resize may start while the geometry read is in flight.
        if (canRefreshGeometry()) geometry = refreshed;
        else refreshRequested = true;
      }
    } catch (error) {
      callbacks.onError(error);
    } finally {
      running = false;
      inFlight = undefined;
      schedule();
    }
  }

  function targetGeometry() {
    if (!geometry) return;
    const latest = pending ?? inFlight;
    return latest ? { ...geometry, ...latest.target } : geometry;
  }

  function queue(target: Geometry, anchor: FontAnchor) {
    pending = { target, anchor };
    schedule();
  }

  function fontAnchor(start: Geometry): FontAnchor {
    return { fontSizePx: callbacks.getCurrentFontSizePx(), ratio: sizeRatio(start) };
  }

  function requestSave() {
    saveRequested = true;
    schedule();
  }

  async function dragNative() {
    nativeDragging = true;
    callbacks.onInteraction(true);
    try {
      const moved = await commands.beginBubbleDrag();
      if (!mounted) return;
      geometry = moved;
      offsetChanged = true;
      saveRequested = true;
    } catch (error) {
      callbacks.onError(error);
    } finally {
      nativeDragging = false;
      if (mounted) {
        callbacks.onInteraction(false);
        // The drag can end as the window hides and animation frames pause.
        if (saveRequested) void flush();
        else schedule();
      }
    }
  }

  function onWheel(event: WheelEvent) {
    if (!event.ctrlKey) return;
    event.preventDefault();
    const base = targetGeometry();
    if (!base || !event.deltaY || gesture || nativeDragging) return;
    if (!wheelAnchor) {
      if (pending || inFlight) return;
      wheelAnchor = fontAnchor(base);
      callbacks.onInteraction(true);
    }
    saveRequested = false;
    queue(wheelGeometry(base, event.deltaY < 0), wheelAnchor);
    window.clearTimeout(wheelTimer);
    wheelTimer = window.setTimeout(() => {
      wheelTimer = undefined;
      wheelAnchor = undefined;
      callbacks.onInteraction(false);
      requestSave();
    }, 300);
  }

  function onPointerDown(event: PointerEvent) {
    const target = event.target;
    if (!(target instanceof Element) || gesture || wheelAnchor || nativeDragging) return;
    if (event.button === 2 && !target.closest("button, a, label, input, [role=button]")) {
      if (running || pending || saveRequested) return;
      event.preventDefault();
      void dragNative();
      return;
    }
    const edge = target.closest<HTMLElement>("[data-resize-edge]")?.dataset.resizeEdge as ResizeEdge | undefined;
    if (event.button !== 0 || !edge || !geometry || pending || inFlight) return;
    event.preventDefault();
    element.setPointerCapture(event.pointerId);
    saveRequested = false;
    gesture = { pointerId: event.pointerId, x: event.screenX, y: event.screenY, start: geometry, edge, anchor: fontAnchor(geometry) };
    callbacks.onInteraction(true);
  }

  function onPointerMove(event: PointerEvent) {
    if (gesture?.pointerId !== event.pointerId) return;
    const { start, edge, anchor } = gesture;
    const dx = event.screenX - gesture.x;
    const dy = event.screenY - gesture.y;
    // Screen coordinates stay stable as the window moves under pointer capture.
    const next = dragGeometry(start, edge, dx, dy);
    const previous = targetGeometry();
    if (previous && (next.width !== previous.width || next.height !== previous.height)) {
      queue(next, anchor);
    }
  }

  function onPointerEnd(event: PointerEvent) {
    if (gesture?.pointerId !== event.pointerId) return;
    if (event.type === "pointerup") onPointerMove(event);
    gesture = undefined;
    if (element.hasPointerCapture(event.pointerId)) element.releasePointerCapture(event.pointerId);
    callbacks.onInteraction(false);
    requestSave();
  }

  element.addEventListener("wheel", onWheel, { passive: false });
  element.addEventListener("pointerdown", onPointerDown);
  element.addEventListener("pointermove", onPointerMove);
  element.addEventListener("pointerup", onPointerEnd);
  element.addEventListener("pointercancel", onPointerEnd);
  element.addEventListener("lostpointercapture", onPointerEnd);

  return { refresh, dispose() {
    mounted = false;
    if (frame !== undefined) window.cancelAnimationFrame(frame);
    window.clearTimeout(wheelTimer);
    element.removeEventListener("wheel", onWheel);
    element.removeEventListener("pointerdown", onPointerDown);
    element.removeEventListener("pointermove", onPointerMove);
    element.removeEventListener("pointerup", onPointerEnd);
    element.removeEventListener("pointercancel", onPointerEnd);
    element.removeEventListener("lostpointercapture", onPointerEnd);
  } };
}

type Lookup = { query: string; result?: LookupResult_Serialize; enriching?: boolean; error?: string };

function BubbleMessage({ content, langMode, showFurigana, lookup, speak }: {
  content: BubbleContentPayload;
  langMode: BubbleLangMode;
  showFurigana: boolean;
  lookup: (word: string) => void;
  speak: (text: string) => void;
}) {
  const { kind, statusText, isError, replyJp, replyZh, ruby, echoJp, explanationZh, correction, showCorrection, vocabPicks, badge } = content;
  const visibleCorrection = showCorrection ? correction : null;
  const explanation = explanationZh?.trim();
  const effectiveFurigana = langMode !== "zh" && showFurigana;
  const hasJp = Boolean(replyJp || (kind === "touch" && statusText));
  const hasZh = Boolean(replyZh?.trim());
  const showJpReply = hasJp && (langMode !== "zh" || !hasZh);
  const showZhReply = hasZh && (langMode !== "jp" || !hasJp);
  if (kind === "empty") return null;
  return <div className="bubble-message">
    {badge && <p className="bubble-badge">{badge}</p>}
    {kind === "status" && <p className={isError ? "bubble-error" : undefined} role={isError ? "alert" : "status"}>{statusText}</p>}
    {kind === "chat" && echoJp && langMode !== "zh" && <div className="bubble-card bubble-echo">
      <strong>更自然的日语说法</strong>
      <p className="bubble-japanese"><JapaneseText text={echoJp} ruby={content.echoRuby} showFurigana={effectiveFurigana} onLookup={lookup} /></p>
    </div>}
    {kind !== "status" && <div aria-live="polite">
      {showJpReply && <p className="bubble-japanese bubble-reply">
        <JapaneseText text={replyJp ?? statusText ?? ""} ruby={effectiveFurigana ? ruby : undefined} showFurigana={effectiveFurigana} onLookup={lookup} />
      </p>}
      {showZhReply && <p className="bubble-translation">{replyZh}</p>}
      {(kind !== "touch" || replyJp) && statusText && <p className="bubble-badge" role="status">{statusText}</p>}
    </div>}
    {kind === "chat" && visibleCorrection && <aside className="bubble-card bubble-correction" aria-label="语法纠错">
      <strong>语法纠错</strong>
      {langMode !== "zh" && <>
        <p className="bubble-original" lang="ja">{visibleCorrection.original}</p>
        <p className="bubble-japanese"><span className="bubble-arrow" aria-hidden="true">→ </span>
          <JapaneseText text={visibleCorrection.corrected} ruby={effectiveFurigana ? visibleCorrection.ruby : undefined} showFurigana={effectiveFurigana} onLookup={lookup} />
        </p>
      </>}
      {langMode !== "jp" && <p className="bubble-note">{visibleCorrection.explanationZh}</p>}
    </aside>}
    {kind === "chat" && !visibleCorrection && explanation && langMode !== "jp" && <aside className="bubble-card bubble-explanation" aria-label="用法讲解">
      <strong>用法讲解</strong>
      <p className="bubble-note">{explanation}</p>
    </aside>}
    {kind === "screenPeek" && !!vocabPicks?.length && <ul className="bubble-vocab" aria-label="画面词卡">
      {vocabPicks.map((word, index) => <li className="bubble-card bubble-word-card" key={`${word.jp}-${index}`}>
        <div className="bubble-card-heading">
          <p lang="ja"><strong>{word.jp}</strong>{effectiveFurigana && word.reading ? ` ${word.reading}` : ""}</p>
          <div className="bubble-actions">
            <button type="button" aria-label={`查词 ${word.jp}`} onClick={() => lookup(word.jp)}>查词</button>
            <button type="button" className="bubble-speak" aria-label={`朗读 ${word.jp}`} onClick={() => speak(word.jp)}>朗读</button>
          </div>
        </div>
        {langMode !== "jp" && <p className="bubble-meaning">{word.zh}</p>}
        {langMode !== "jp" && word.noteZh && <p className="bubble-translation">{word.noteZh}</p>}
      </li>)}
    </ul>}
  </div>;
}

export function BubblePage() {
  const panel = useRef<HTMLElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const lookupCard = useRef<HTMLElement>(null);
  const closeWindow = useRef<() => void>(() => undefined);
  const updateLookupInteraction = useRef<(open: boolean) => void>(() => undefined);
  const lookupRevision = useRef(0);
  const press = useRef<{ pointerId: number; x: number; y: number; moved: boolean }>(null);
  const [content, setContent] = useState(emptyContent);
  const [savedAppearance, setSavedAppearance] = useState(defaultAppearance);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [previewDismissed, setPreviewDismissed] = useState(false);
  const [zoomBadge, setZoomBadge] = useState<{ percent: number; revision: number }>();
  const [lookup, setLookup] = useState<Lookup>();
  const [error, setError] = useState("");
  const [langMode, setLangMode] = useState<BubbleLangMode>(readStoredBubbleLangMode);
  const [showFurigana, setShowFurigana] = useState(readStoredBubbleFurigana);
  const [cleanMode, setCleanMode] = useState(readStoredBubbleCleanMode);
  const [darkMode, setDarkMode] = useState(false);
  const lastMiddleClickAt = useRef(0);
  const appearance = preview ? { ...savedAppearance, ...preview } : savedAppearance;
  const { assets } = useBubbleBackgroundLibrary();
  const backdrop = preview?.backdrops.chat ?? resolveCardBackdrop(savedAppearance, "chat", assets, darkMode);
  const isPreviewSample = Boolean(preview && !previewDismissed && content.kind === "empty");
  const renderedContent = isPreviewSample ? previewContent : content;
  const showReplay = !isPreviewSample && content.canReplay && content.kind !== "status" && content.kind !== "empty";
  const showDisplayControls = !cleanMode && renderedContent.kind !== "status" && renderedContent.kind !== "empty";
  const effectiveFurigana = langMode !== "zh" && showFurigana;
  const compact = !lookup && !error && (renderedContent.isStartupGreeting || renderedContent.kind === "touch" ||
    (renderedContent.kind === "status" && (renderedContent.statusText?.length ?? 0) <= 48));

  useEffect(() => {
    const element = panel.current;
    if (!element) return;
    let mounted = true;
    const generation = new ChatGeneration();
    let current = emptyContent;
    let draft: Preview | null = null;
    let saved = defaultAppearance;
    let configRevision = 0;
    let showingSample = false;
    let sampleDismissed = false;
    let lastDismissedAt = 0;
    let closing = false;
    let visibility = Promise.resolve();
    let hovered = false;
    let selected = false;
    let lookupOpen = false;
    let moving = false;
    let interactionActive = false;
    let interactionQueue = Promise.resolve();

    const report = (error: unknown) => { if (mounted) setError(errorMessage(error)); };

    function emitInteraction(active: boolean, force = false) {
      if (!force && active === interactionActive) return;
      interactionActive = active;
      const payload: BubbleInteractionPayload = { active, generation: generation.current };
      interactionQueue = interactionQueue.then(() => emitTo("pet", BUBBLE_INTERACTION_EVENT, payload)).catch(report);
    }

    function syncInteraction() {
      emitInteraction(!closing && !document.hidden && (current.kind !== "empty" || showingSample) &&
        (hovered || selected || lookupOpen || moving));
    }

    function onPointerEnter() {
      hovered = true;
      syncInteraction();
    }

    function onPointerLeave() {
      hovered = false;
      syncInteraction();
    }

    function onSelectionChange() {
      selected = !!window.getSelection()?.toString().trim();
      syncInteraction();
    }

    const onVisibilityChange = () => {
      hovered = !document.hidden && element.matches(":hover");
      onSelectionChange();
    };

    updateLookupInteraction.current = (open) => {
      lookupOpen = open;
      syncInteraction();
    };
    element.addEventListener("pointerenter", onPointerEnter);
    element.addEventListener("pointerleave", onPointerLeave);
    document.addEventListener("selectionchange", onSelectionChange);
    document.addEventListener("visibilitychange", onVisibilityChange);

    const applySaved = (appearance: Appearance) => {
      if (!mounted) return;
      saved = appearance;
      setSavedAppearance(saved);
    };
    const motion = bindBubbleMotion(element, {
      getCurrentFontSizePx: () => (draft ?? saved).fontSizePx,
      onResize(fontSizePx) {
        const appearance = draft ?? saved;
        if (appearance.fontSizeMode !== "auto") return false;
        if (fontSizePx !== appearance.fontSizePx) {
          if (draft) {
            draft = { ...draft, fontSizePx };
            setPreview(draft);
          } else {
            configRevision++;
            applySaved({ ...saved, fontSizePx });
          }
          void emitTo("settings", BUBBLE_FONT_SIZE_SYNCED_EVENT, { fontSizePx }).catch(report);
        }
        // Resizing during a settings preview never persists its unsaved font mode.
        return saved.fontSizeMode === "auto";
      },
      onZoom: (percent) => setZoomBadge((previous) => ({ percent, revision: (previous?.revision ?? 0) + 1 })),
      onInteraction: (active) => {
        moving = active;
        syncInteraction();
      },
      onSave: (bubble) => { configRevision++; applySaved(bubble); },
      onError: report,
    });

    async function refreshConfig() {
      const revision = ++configRevision;
      try {
        const config = await commands.getConfig();
        if (revision === configRevision && mounted) {
          applySaved(config.petUi.bubble);
          setDarkMode(config.petUi.darkMode);
          setLangMode(config.petUi.bubbleLangMode);
          setShowFurigana(config.petUi.bubbleShowFurigana);
          setCleanMode(config.petUi.bubbleCleanMode);
          try {
            window.localStorage.setItem(BUBBLE_LANG_MODE_STORAGE_KEY, config.petUi.bubbleLangMode);
            window.localStorage.setItem(BUBBLE_FURIGANA_STORAGE_KEY, String(config.petUi.bubbleShowFurigana));
            window.localStorage.setItem(BUBBLE_CLEAN_MODE_STORAGE_KEY, String(config.petUi.bubbleCleanMode));
          } catch { /* ignore */ }
        }
      } catch (error) {
        report(error);
      }
    }

    function queueVisibility(action: () => Promise<void>) {
      visibility = visibility.then(async () => { if (mounted) await action(); }).catch(report);
    }

    function showSample() {
      if (showingSample || sampleDismissed || closing || !draft || current.kind !== "empty") return;
      showingSample = true;
      queueVisibility(async () => {
        if (!showingSample || sampleDismissed || closing || !draft || current.kind !== "empty") return;
        try {
          await commands.setBubbleVisible(true);
          if (mounted) onVisibilityChange();
        } catch (error) {
          showingSample = false;
          syncInteraction();
          report(error);
        }
      });
    }

    function clearForGeneration(next: string) {
      return generation.observe(next, () => {
        showingSample = false;
        sampleDismissed = true;
        lastDismissedAt = performance.timeOrigin + performance.now();
        setPreviewDismissed(true);
        setError("");
        lookupRevision.current++;
        setLookup(undefined);
        window.getSelection()?.removeAllRanges();
        receiveContent({ kind: "empty", generation: next });
      });
    }

    function receiveContent(next: BubbleContentPayload) {
      if (next.kind !== current.kind || next.replyJp !== current.replyJp || next.replyZh !== current.replyZh ||
        next.statusText !== current.statusText) {
        lookupRevision.current++;
        setLookup(undefined);
        if (scroll.current) scroll.current.scrollTop = 0;
      }
      current = next;
      setContent(next);
      if (next.kind !== "empty") showingSample = false;
      else showSample();
      if (next.kind === "empty" && !showingSample) {
        hovered = false;
        selected = false;
      }
      // Content and preview visibility share a single queue owned by this window.
      queueVisibility(async () => {
        if (current === next && !showingSample) await commands.setBubbleVisible(next.kind !== "empty");
      });
      syncInteraction();
    }

    closeWindow.current = () => {
      if (closing) return;
      closing = true;
      const dismissed = current;
      void emitTo("pet", BUBBLE_CLOSED_EVENT, { generation: generation.current }).catch(console.error);
      sampleDismissed = true;
      lastDismissedAt = performance.timeOrigin + performance.now();
      setPreviewDismissed(true);
      showingSample = false;
      hovered = false;
      selected = false;
      emitInteraction(false, true);
      queueVisibility(async () => {
        try {
          if (current !== dismissed) return;
          await commands.setBubbleVisible(false);
          if (mounted && current === dismissed) {
            receiveContent({ ...emptyContent, generation: generation.current });
          }
        } finally {
          closing = false;
          if (mounted) {
            showSample();
            syncInteraction();
          }
        }
      });
    };

    const subscriptions = [
      listen<string>(CHAT_CLEARED_EVENT, ({ payload }) => { if (mounted) clearForGeneration(payload); }),
      listen<BubbleContentPayload>(BUBBLE_CONTENT_EVENT, ({ payload }) => {
        if (mounted && payload?.generation && clearForGeneration(payload.generation)) receiveContent(payload);
      }),
      listen<BubblePreviewPayload>(BUBBLE_PREVIEW_EVENT, ({ payload }) => {
        if (!mounted) return;
        // The settings window may have queued this edit before the user closed the preview.
        if (payload.active && payload.sentAt <= lastDismissedAt) return;
        draft = payload.active ? payload : null;
        setPreview(draft);
        if (payload.active) {
          sampleDismissed = false;
          setPreviewDismissed(false);
          showSample();
        } else {
          showingSample = false;
          void refreshConfig();
          if (current.kind === "empty") queueVisibility(async () => {
            if (!draft && current.kind === "empty") await commands.setBubbleVisible(false);
          });
        }
        syncInteraction();
      }),
      listen("pet-config-updated", () => {
        if (!mounted) return;
        void refreshConfig();
        motion.refresh();
      }),
    ];
    void Promise.all(subscriptions).then(async () => { if (mounted) await emitTo("pet", BUBBLE_READY_EVENT); }).catch(report);
    void refreshConfig();
    motion.refresh();
    return () => {
      mounted = false;
      lookupRevision.current++;
      updateLookupInteraction.current = () => undefined;
      motion.dispose();
      element.removeEventListener("pointerenter", onPointerEnter);
      element.removeEventListener("pointerleave", onPointerLeave);
      document.removeEventListener("selectionchange", onSelectionChange);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      emitInteraction(false);
      for (const subscription of subscriptions) void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, []);

  const lookupQuery = lookup?.query;
  const lookupOpen = !!lookup;
  useEffect(() => {
    updateLookupInteraction.current(lookupOpen);
    if (lookupQuery) lookupCard.current?.scrollIntoView({ block: "nearest" });
  }, [lookupOpen, lookupQuery]);

  async function lookupWord(query: string) {
    const revision = ++lookupRevision.current;
    setLookup({ query });
    try {
      const result = await commands.lookupWord(query);
      if (revision === lookupRevision.current) setLookup({ query, result });
    } catch (error) {
      if (revision === lookupRevision.current) setLookup({ query, error: errorMessage(error) });
    }
  }

  async function enrichWord() {
    if (!lookup?.result || lookup.enriching) return;
    const { query } = lookup;
    const revision = ++lookupRevision.current;
    setLookup({ ...lookup, enriching: true, error: undefined });
    try {
      const result = await commands.enrichWord(query);
      if (revision === lookupRevision.current) setLookup({ query, result });
    } catch (error) {
      if (revision === lookupRevision.current) setLookup({ ...lookup, enriching: false, error: errorMessage(error) });
    }
  }

  function speak(text: string) {
    void emitTo("pet", BUBBLE_SPEAK_EVENT, { text, generation: content.generation ?? "0" }).catch((error) => setError(errorMessage(error)));
  }

  function replay(event: MouseEvent<HTMLButtonElement>) {
    event.stopPropagation();
    void emitTo("pet", BUBBLE_REPLAY_EVENT, { generation: content.generation ?? "0" }).catch((error) => setError(errorMessage(error)));
  }

  function trackPress(event: ReactPointerEvent<HTMLElement>) {
    if (event.type === "pointerdown" && event.button === 0) {
      press.current = { pointerId: event.pointerId, x: event.screenX, y: event.screenY, moved: false };
    } else if (press.current?.pointerId === event.pointerId) {
      const { x, y } = press.current;
      if (event.type === "pointercancel" || Math.hypot(event.screenX - x, event.screenY - y) >= 5) press.current.moved = true;
    }
  }

  function guardLookupClick(event: MouseEvent<HTMLElement>) {
    if (event.detail === 0 || !(event.target instanceof Element) || !event.target.closest(".bubble-japanese [role=button]")) return;
    if (press.current?.moved || (appearance.allowTextSelect && window.getSelection()?.toString().trim())) {
      event.stopPropagation();
    }
  }

  function cycleLangMode(event: MouseEvent<HTMLButtonElement>) {
    event.stopPropagation();
    const next = langModeOrder[(langModeOrder.indexOf(langMode) + 1) % langModeOrder.length];
    setLangMode(next);
    try { window.localStorage.setItem(BUBBLE_LANG_MODE_STORAGE_KEY, next); } catch { /* ignore */ }
    void commands.patchPetUi({ bubbleLangMode: next }, null).catch(console.error);
  }

  function toggleFurigana(checked: boolean) {
    setShowFurigana(checked);
    try { window.localStorage.setItem(BUBBLE_FURIGANA_STORAGE_KEY, String(checked)); } catch { /* ignore */ }
    void emitTo("pet", BUBBLE_FURIGANA_SYNC_EVENT, checked).catch(() => undefined);
    void commands.patchPetUi({ bubbleShowFurigana: checked }, null).catch(console.error);
  }

  function handleMiddleClick(event: MouseEvent<HTMLElement>) {
    if (event.button !== 1) return;
    event.preventDefault();
    const now = performance.now();
    if (now - lastMiddleClickAt.current < MIDDLE_CLICK_COOLDOWN_MS) return;
    lastMiddleClickAt.current = now;
    setCleanMode((previous) => {
      const next = !previous;
      try { window.localStorage.setItem(BUBBLE_CLEAN_MODE_STORAGE_KEY, String(next)); } catch { /* ignore */ }
      void commands.patchPetUi({ bubbleCleanMode: next }, null).catch(console.error);
      return next;
    });
  }

  return <main ref={panel} className="bubble-window" data-kind={renderedContent.kind} data-selectable={appearance.allowTextSelect}
    data-compact={compact ? "true" : "false"} data-theme={darkMode ? "nightInk" : (appearance.themePreset ?? "warmPaper")} data-lang-mode={langMode}
    data-clean={cleanMode ? "true" : undefined}
    style={{ ...resolveBubbleThemeVars(appearance, darkMode), ...resolveBubbleToneVars(appearance, darkMode), ...cardBackdropVars(backdrop),
      "--bubble-opacity": appearance.opacity ?? defaultAppearance.opacity,
      fontSize: appearance.fontSizePx } as CSSProperties}
    onMouseDownCapture={handleMiddleClick}
    onAuxClickCapture={(event) => { if (event.button === 1) event.preventDefault(); }}
    onPointerDownCapture={trackPress} onPointerMoveCapture={trackPress} onPointerUpCapture={trackPress} onPointerCancelCapture={trackPress}
    onClickCapture={guardLookupClick} onContextMenu={(event) => event.preventDefault()}>
    {backdrop.url && <div className="bubble-bg-layer" aria-hidden="true"><img src={backdrop.url} alt="" draggable={false} /></div>}
    <header className="bubble-controls">
      {showDisplayControls && <div className="bubble-display-controls">
        <button type="button" className="bubble-lang-toggle" title={langModeTitles[langMode]} aria-label={langModeTitles[langMode]}
          onPointerDown={(event) => event.stopPropagation()} onClick={cycleLangMode}>
          {langModeLabels[langMode]}
        </button>
        {langMode !== "zh" && <label className="bubble-furigana" onPointerDown={(event) => event.stopPropagation()}>
          <input type="checkbox" checked={showFurigana} onChange={(event) => toggleFurigana(event.target.checked)} />
          <span>振假名</span>
        </label>}
      </div>}
      {showReplay && <button type="button" className="bubble-replay" data-playing={Boolean(content.replaying)} title={content.replaying ? "停止语音" : "重播语音"}
        onPointerDown={(event) => event.stopPropagation()} onClick={replay}>
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"
          strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3 9v6h4l5 4V5L7 9H3Zm13 0a4 4 0 0 1 0 6m3-9a8 8 0 0 1 0 12" />
        </svg>
        <span>{content.replaying ? "停止" : "重播"}</span>
      </button>}
      <button type="button" className="bubble-close" aria-label="关闭气泡" onClick={() => closeWindow.current()}>×</button>
    </header>
    <div ref={scroll} className="bubble-scroll" role="region" aria-label="气泡内容" tabIndex={0}>
      {error && <p className="bubble-error" role="alert">{error}</p>}
      {lookup && <aside ref={lookupCard} className="bubble-card bubble-lookup" aria-label="查词结果">
        <div className="bubble-card-heading">
          <strong lang="ja">{lookup.result?.baseForm || lookup.query}</strong>
          <div className="bubble-actions">
            <button type="button" className="bubble-speak" onClick={() => speak(lookup.result?.baseForm || lookup.query)}>朗读</button>
            {lookup.result && <button type="button" disabled={lookup.enriching} onClick={() => void enrichWord()}>
              {lookup.enriching ? "生成中…" : "AI 例句"}
            </button>}
            <button type="button" aria-label="关闭查词" onClick={() => { lookupRevision.current++; setLookup(undefined); }}>×</button>
          </div>
        </div>
        <div aria-live="polite">
          {lookup.result ? <>
            <p className="bubble-lookup-meta">
              <span lang="ja">{lookup.result.readingKana}</span>
              {lookup.result.jlptLevel && <span>{lookup.result.jlptLevel}</span>}
            </p>
            <p className="bubble-meaning">{lookup.result.glossZh.join("；") || "暂无中文释义"}</p>
            {lookup.result.examples.map((example, index) => <div className="bubble-example" key={`${example.jp}-${index}`}>
              <div className="bubble-card-heading">
                <p className="bubble-example-japanese"><JapaneseText text={example.jp} ruby={effectiveFurigana ? example.ruby : undefined} showFurigana={effectiveFurigana} /></p>
                <button type="button" className="bubble-speak" aria-label="朗读例句" onClick={() => speak(example.jp)}>朗读</button>
              </div>
              <p className="bubble-translation">{example.zh}</p>
            </div>)}
          </> : !lookup.error && <p>查词中…</p>}
          {lookup.error && <p className="bubble-error" role="alert">{lookup.error}</p>}
        </div>
      </aside>}
      <BubbleMessage content={renderedContent} langMode={langMode} showFurigana={showFurigana} lookup={(word) => void lookupWord(word)} speak={speak} />
    </div>
    {zoomBadge && <output key={zoomBadge.revision} className="bubble-zoom" aria-hidden="true">{zoomBadge.percent}%</output>}
    {resizeEdges.map((edge) => <span key={edge} className="bubble-resize" data-resize-edge={edge} aria-hidden="true" />)}
  </main>;
}
