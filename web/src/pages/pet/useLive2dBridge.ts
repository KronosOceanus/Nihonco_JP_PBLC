import { useCallback, useRef, type PointerEvent, type RefObject } from "react";
import type { AvatarFrameRates, AvatarReactionKind } from "../../avatar/controller";
import { Live2dAvatar } from "../../avatar/live2d";
import { FallbackSpriteAvatar } from "../../avatar/sprite";
import { commands, type AppConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import {
  cancelExpressionReset, holdPetExpression, wakeAvatar, type Session, type TouchReaction,
} from "./petSession";
import type { PetState } from "./usePetState";
import { isTtsStarting, sameVoice } from "./usePetVoice";

const DRAG_DISTANCE = 4;
const HIT_INTERVAL_MS = 40;
const IDLE_AFTER_MS = 1500;
const HEADPAT_GESTURE_COOLDOWN_MS = 1200;
const POKE_WINDOW_MS = 2500;
const POKE_ANNOYED_COUNT = 4;
const touchReactionPools: Record<AvatarReactionKind, readonly Omit<TouchReaction, "kind">[]> = {
  headpat: [
    { jp: "えへへ、なでなで気持ちいい〜", zh: "嘿嘿，摸头好舒服呀～", expression: "happy" },
    { jp: "むぅ…もうちょっと撫でてくれてもいいよ？", zh: "唔…再多摸一会儿也可以哦？", expression: "shy" },
    { jp: "わっ、頭なでられると落ち着くなぁ…", zh: "哇，被摸头感觉好安心呀…", expression: "happy" },
  ],
  tapHead: [
    { jp: "わっ、びっくりした〜！", zh: "哇，吓我一跳～！", expression: "happy" },
    { jp: "ん？どうしたの？", zh: "嗯？怎么啦？", expression: "happy" },
    { jp: "えへへ、呼んだ？", zh: "嘿嘿，叫我吗？", expression: "happy" },
  ],
  tapFace: [
    { jp: "ほっぺつんつんしないでよ〜", zh: "别老戳人家脸颊啦～", expression: "shy" },
    { jp: "ちょっと、くすぐったいってば！", zh: "喂，很痒的啦！", expression: "shy" },
  ],
  tapBody: [
    { jp: "ーはい、何か用？", zh: "在呢，有什么事吗？", expression: "happy" },
    { jp: "なになに、一緒に話そっか！", zh: "怎么啦怎么啦，一起聊聊天吧！", expression: "happy" },
  ],
  pokeAnnoyed: [
    { jp: "もう！そんなにつつかないでよ〜！", zh: "真是的！不要一直戳啦～！", expression: "annoyed" },
    { jp: "こらっ、くすぐったいってば〜！", zh: "喂！说了很痒的啦～！", expression: "annoyed" },
  ],
};
function pickTouchReaction(kind: AvatarReactionKind): TouchReaction {
  const pool = touchReactionPools[kind];
  const item = pool[Math.floor(Math.random() * pool.length)];
  return { kind, ...item };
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

export function useLive2dBridge(state: PetState, compactDragActive?: RefObject<boolean>) {
  const hoverWrites = useRef(Promise.resolve());
  const dialogFrame = useRef(0);
  const pokeTimestamps = useRef<number[]>([]);
  const lastHeadpatAt = useRef(0);
  const touchCooldownUntilRef = useRef(0);
  const patTracker = useRef<{ lastX: number; lastDir: number; reversals: number; travel: number; startedAt: number } | null>(null);
  const menuOpen = useRef(false);
  const nativeDrag = useRef(false);
  const {
    host, session, triggerTouch, recordGesture, avatarGesture, touchBusyRef, touchVoiceRevision,
    autoPeekGenerationRef, lastInteractionEndedAt, setAudioPlaying, setTouchTtsBusy, setMenuMaxWidth, setChatMaxWidth, setError, setVoiceNotice,
    setAvatarError, setTranscript, setReply, setScreenReply, setTouchReaction, studyMode,
  } = state;
  const scheduleDialog = useCallback(() => {
    if (dialogFrame.current) return;
    dialogFrame.current = requestAnimationFrame(() => {
      dialogFrame.current = 0;
      const viewport = host.current?.parentElement;
      if (!viewport) return;
      const bounds = viewport.getBoundingClientRect();
      const runtime = session.current;
      const visible = runtime?.avatar.getVisibleBounds?.() ?? runtime?.avatar.getHeadBounds() ?? bounds;
      if (bounds.width > 20) {
        const menuWidth = Math.round(Math.min(bounds.width - 16, Math.max(240, Math.min(visible.width * 1.65, 440))));
        setMenuMaxWidth(menuWidth);
        setChatMaxWidth(Math.round(Math.min(bounds.width - 12, Math.max(menuWidth, 340))));
      }
    });
  }, []);
  const setAvatarOffset = useCallback((runtime: Session, offsetY: number) => {
    runtime.offsetY = Math.max(-0.30, Math.min(0.72, offsetY));
    runtime.avatar.setOffsetY(runtime.offsetY);
    scheduleDialog();
  }, [scheduleDialog]);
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
      const owner = session.current;
      void commands.beginPetDrag(gesture.x * gesture.ratio, gesture.y * gesture.ratio)
        .catch((failure) => { if (owner?.alive) setError(errorMessage(failure)); })
        .finally(() => {
          nativeDrag.current = false;
        });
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
      if (runtime.config?.petUi.touchInteractionEnabled ?? true) {
        const now = performance.now();
        pokeTimestamps.current = pokeTimestamps.current.filter((at) => now - at < POKE_WINDOW_MS);
        pokeTimestamps.current.push(now);
        if (pokeTimestamps.current.length >= POKE_ANNOYED_COUNT) {
          pokeTimestamps.current = [];
          handleTouchReaction("pokeAnnoyed");
        } else {
          const zone = runtime.avatar.hitZone?.(event.clientX, event.clientY) ?? "body";
          handleTouchReaction(zone === "head" ? "tapHead" : zone === "face" ? "tapFace" : "tapBody");
        }
      }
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
    const owner = session.current;
    if (!owner || menuOpen.current) return;
    menuOpen.current = true;
    try {
      await commands.showPetContextMenu();
    } catch (failure) {
      if (owner.alive) setError(errorMessage(failure));
    } finally {
      menuOpen.current = false;
    }
  }

  function handleTouchReaction(kind: AvatarReactionKind) {
    const runtime = session.current;
    if (!runtime?.config || runtime.clearing || !(runtime.config.petUi.touchInteractionEnabled ?? true)) return;
    wakeAvatar(runtime);
    const expressionRevision = cancelExpressionReset(runtime);
    // Always trigger visual Live2D reaction animation/expression even while locked.
    runtime.avatar.react?.(kind);

    // Do not interrupt an active recording/chat turn or overwrite a study card.
    if (runtime.turn || studyMode || state.capture.current.continuous) return;
    // Cancel any silent background auto-peek in flight so it cannot overwrite touch interaction.
    autoPeekGenerationRef.current++;

    // State-driven lock: while synthesizing or playing previous touch voice, or within
    // the short post-playback quiet cooldown, keep current bubble & audio intact.
    const now = performance.now();
    if (touchBusyRef.current || runtime.player.playing || now < touchCooldownUntilRef.current) {
      return;
    }

    const reaction = pickTouchReaction(kind);
    setReply(undefined);
    setScreenReply(undefined);
    setTranscript("");
    setError("");
    setVoiceNotice("");
    setTouchReaction(reaction);

    touchBusyRef.current = true;
    setTouchTtsBusy(true);
    const startedIn = runtime.generation.current;
    const voiceRevision = ++touchVoiceRevision.current;
    void (async () => {
      try {
        const unlocked = await runtime.player.tryStartupUnlock();
        if (!unlocked || !runtime.alive || runtime.turn || voiceRevision !== touchVoiceRevision.current) return;
        const voiceConfig = await commands.getConfig();
        const req = await commands.resolveTtsRequest({
          text: reaction.jp,
          mode: "chat",
          sceneId: null,
          expression: reaction.expression,
          useCache: true,
        });
        const speech = await commands.synthesizeTts(req);
        const currentConfig = await commands.getConfig();
        if (
          !runtime.alive ||
          runtime.turn ||
          voiceRevision !== touchVoiceRevision.current ||
          !sameVoice(voiceConfig, currentConfig) ||
          (currentConfig.tts.mode === "voicevoxBuiltin" && speech.engineId === "mock-tts")
        ) {
          return;
        }
        if (expressionRevision === runtime.expressionRevision) {
          runtime.avatar.setExpression(reaction.expression);
        }
        try {
          await runtime.player.playWavBase64(speech.wavBase64);
        } finally {
          holdPetExpression(runtime, expressionRevision);
        }
      } catch (failure) {
        if (runtime.alive && !runtime.turn && voiceRevision === touchVoiceRevision.current && isTtsStarting(failure)) {
          setVoiceNotice("配音引擎正在启动或预热声线中，请稍候~");
        }
      } finally {
        if (!runtime.alive || runtime.generation.current !== startedIn) return;
        touchBusyRef.current = false;
        if (runtime.alive) setTouchTtsBusy(false);
        const endedAt = performance.now();
        lastInteractionEndedAt.current = endedAt;
        const cooldownMs = Math.max(0, (runtime.config?.petUi.touchCooldownSecs ?? 2) * 1000);
        touchCooldownUntilRef.current = endedAt + cooldownMs;
      }
    })();
  }

  const zoomQueue = useRef(Promise.resolve());
  function queueZoom(apply: (runtime: Session) => Promise<void>) {
    const runtime = session.current;
    const next = zoomQueue.current.then(async () => {
      if (!runtime?.alive) return;
      await apply(runtime);
      if (runtime.alive) scheduleDialog();
    });
    zoomQueue.current = next.catch(() => {});
    return next;
  }
  function zoomBy(factor: number) {
    return queueZoom(async runtime => {
      if (factor < 1 && runtime.zoomScale > 1) {
        const previous = runtime.zoomScale;
        runtime.zoomScale = Math.max(1, previous * factor);
        runtime.avatar.setZoom?.(runtime.zoomScale);
        factor *= previous / runtime.zoomScale;
      }
      if (Math.abs(factor - 1) > 0.001) {
        const applied = await commands.zoomPetWindow(factor);
        if (runtime.alive && factor > 1 && applied !== null && applied > 0 && applied < factor) {
          runtime.zoomScale = Math.min(3, runtime.zoomScale * factor / applied);
          runtime.avatar.setZoom?.(runtime.zoomScale);
        }
      }
    });
  }
  function resetZoom() {
    return queueZoom(async runtime => {
      await commands.resetPetWindowZoom();
      if (!runtime.alive) return;
      runtime.zoomScale = 1;
      runtime.avatar.setZoom?.(1);
    });
  }

  function attachAvatar(runtime: Session, fallback: FallbackSpriteAvatar, container: HTMLElement, report: (failure: unknown) => void) {
    const dialogObserver = new ResizeObserver(scheduleDialog);
    dialogObserver.observe(container);
    runtime.player.onMouth((rms) => { if (runtime.alive) runtime.avatar.setMouth(rms); });
    runtime.player.onPlaying((playing) => {
      if (!runtime.alive) return;
      setAudioPlaying(playing);
      if (playing) runtime.avatar.setActive?.(true);
      else lastInteractionEndedAt.current = performance.now();
    });
    let avatarRevision = 0;
    let avatarKey = "";
    let avatarReady = Promise.resolve();
    let candidate: Live2dAvatar | undefined;

    let frameRates: AvatarFrameRates = [60, 60];

    function reportCapabilities(mode: string) {
      const capabilities = runtime.avatar.getCapabilities?.();
      if (capabilities) void commands.reportAvatarCapabilities({ mode, ...capabilities }).catch(report);
    }

    async function showFallback() {
      const revision = avatarRevision;
      if (!runtime.alive) return;
      fallback.setOffsetY(runtime.offsetY);
      fallback.setZoom(runtime.zoomScale);
      try {
        await fallback.mount(container);
        if (runtime.alive && avatarRevision === revision && runtime.avatar === fallback) {
          reportCapabilities("sprite");
          scheduleDialog();
        }
      } catch (failure) {
        report(failure);
      }
    }

    const loadAvatar = async (config: AppConfig_Serialize["avatar"], revision: number) => {
      candidate?.dispose();
      candidate = undefined;
      setAvatarError("");
      const { mode, cubismCorePath, live2dModelPath, scale } = config;
      if (runtime.avatar !== fallback) {
        runtime.avatar.dispose();
        runtime.avatar = fallback;
      }
      if (mode !== "live2d") {
        await showFallback();
        return;
      }
      try {
        if (!cubismCorePath || !live2dModelPath) throw new Error("请在设置里填写 Live2D 本地文件路径");

        const avatar = new Live2dAvatar({
          corePath: cubismCorePath,
          modelPath: live2dModelPath,
          scale: scale ?? undefined,
          frameRates,
          onError: (failure) => {
            if (runtime.alive && revision === avatarRevision) setAvatarError(errorMessage(failure));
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
        avatar.setZoom(runtime.zoomScale);
        fallback.dispose();
        runtime.avatar = avatar;
        reportCapabilities("live2d");
        avatar.setActive(runtime.player.playing || nativeDrag.current || !!avatarGesture.current ||
          performance.now() - runtime.lastActivity < IDLE_AFTER_MS);
        candidate = undefined;
        scheduleDialog();
      } catch (failure) {
        if (runtime.alive && revision === avatarRevision) {
          candidate?.dispose();
          candidate = undefined;
          setAvatarError(errorMessage(failure));
          await showFallback();
        }
      }
    };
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
          await zoomBy(Math.exp(amount));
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
    const onVisibility = () => {
      if (document.hidden) {
        patTracker.current = null;
        setHover(false, true);
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    let pollFailed = false;
    const pickCursorTarget = async () => {
      try {
        if (nativeDrag.current) {
          ignoring = undefined;
          patTracker.current = null;
          setHover(false);
        } else {
          const [physicalX, physicalY] = await commands.getPetCursorPosition();
          if (!runtime.alive) return;
          const ratio = window.devicePixelRatio;
          const x = (physicalX ?? -ratio) / ratio;
          const y = (physicalY ?? -ratio) / ratio;
          const moved = !cursor || Math.hypot(x - cursor.x, y - cursor.y) >= 1;
          if (moved) {
            cursor = { x, y };
            wakeAvatar(runtime);
          }
          runtime.avatar.setLookTarget(x, y);
          const control = document.elementFromPoint(x, y)?.closest("[data-pet-control]");
          const onAvatar = !control && x >= 0 && y >= 0 && hitAvatar(runtime, container, x, y);
          setHover(!document.hidden && !menuOpen.current && onAvatar);

          // Gentle left-right stroke over the head triggers a headpat reaction ("摸头杀").
          const touchEnabled = runtime.config?.petUi.touchInteractionEnabled ?? true;
          if (touchEnabled && onAvatar && !avatarGesture.current && !menuOpen.current && !document.hidden) {
            const zone = runtime.avatar.hitZone?.(x, y) ?? "unknown";
            const now = performance.now();
            if (zone === "head") {
              const tracker = patTracker.current;
              if (!tracker || now - tracker.startedAt > 1100) {
                patTracker.current = { lastX: x, lastDir: 0, reversals: 0, travel: 0, startedAt: now };
              } else {
                const dx = x - tracker.lastX;
                if (Math.abs(dx) >= 4) {
                  const dir = dx > 0 ? 1 : -1;
                  tracker.travel += Math.abs(dx);
                  if (tracker.lastDir !== 0 && tracker.lastDir !== dir) {
                    tracker.reversals += 1;
                  }
                  tracker.lastDir = dir;
                  tracker.lastX = x;
                  if (tracker.reversals >= 2 && tracker.travel >= 48 && now - lastHeadpatAt.current >= HEADPAT_GESTURE_COOLDOWN_MS) {
                    lastHeadpatAt.current = now;
                    patTracker.current = null;
                    triggerTouch.current("headpat");
                  }
                }
              }
            } else {
              patTracker.current = null;
            }
          } else {
            patTracker.current = null;
          }

          const locked = avatarGesture.current || recordGesture.current || menuOpen.current || compactDragActive?.current;
          const interactive = locked || control || onAvatar;
          const ignore = (runtime.config?.window.clickThrough ?? true) && !interactive;
          if (!nativeDrag.current && ignore !== ignoring) {
            await commands.setPetClickThrough(ignore);
            ignoring = ignore;
          }
        }
        if (!runtime.alive) return;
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
    function configure(config: AppConfig_Serialize, rates: AvatarFrameRates) {
      if (!runtime.alive) return;
      frameRates = rates;
      runtime.avatar.setFrameRates?.(rates);
      candidate?.setFrameRates(rates);
      const { mode, cubismCorePath, live2dModelPath, scale } = config.avatar;
      const nextAvatar = JSON.stringify([mode, cubismCorePath, live2dModelPath, scale]);
      if (nextAvatar !== avatarKey) {
        avatarKey = nextAvatar;
        avatarReady = loadAvatar(config.avatar, ++avatarRevision);
      }
    }
    return {
      configure,
      showFallback,
      waitForAvatar: () => avatarReady,
      stopPolling: () => clearTimeout(timer),
      disconnectLayout() {
        dialogObserver.disconnect();
        cancelAnimationFrame(dialogFrame.current);
        dialogFrame.current = 0;
      },
      detachHover() {
        document.removeEventListener("visibilitychange", onVisibility);
        patTracker.current = null;
        setHover(false, true);
      },
      dispose: () => {
        container.parentElement?.removeEventListener("wheel", onWheel);
        candidate?.dispose();
        runtime.avatar.dispose();
      },
    };
  }
  return { zoomBy, resetZoom, scheduleDialog, setAvatarOffset, handleTouchReaction, onAvatarDown, onAvatarMove, onAvatarEnd, attachAvatar };
}
