import { listen } from "@tauri-apps/api/event";
import { useLayoutEffect, useRef, useState, type PointerEvent, type RefObject } from "react";
import { commands } from "../../bindings";
import { clamp } from "./dialogLayout";

const TOP_GAP = 8;

export function clampCompactOffset(offset: number, baseHeight: number, viewportHeight: number, bubbleLimit: number) {
  const limit = Math.min(2000, viewportHeight - TOP_GAP - baseHeight, bubbleLimit - baseHeight);
  return clamp(offset, 0, Math.max(0, limit));
}

export function toolbarClearance(height: number, compact: boolean, bottomGap: number, offset: number) {
  return compact ? height + bottomGap + offset : height;
}

export function usePetToolbar(compact: boolean, savedOffset: number, dragging: RefObject<boolean>, saveOffset: (offset: number) => Promise<unknown>) {
  const toolbar = useRef<HTMLDivElement>(null);
  const gesture = useRef<{ pointerId: number; startY: number; origin: number } | null>(null);
  const [draftOffset, setDraftOffset] = useState<number>();
  const [layout, setLayout] = useState({ base: 0, viewport: 0, limit: 0, confirmed: 0 });
  const desired = compact ? draftOffset ?? savedOffset : 0;
  const target = useRef(desired);
  const schedule = useRef(() => {});
  const offset = compact ? clampCompactOffset(Math.min(desired, layout.confirmed), layout.base, layout.viewport, layout.limit) : 0;

  useLayoutEffect(() => {
    target.current = desired;
    schedule.current();
  }, [desired]);
  useLayoutEffect(() => {
    if (draftOffset === savedOffset && !gesture.current) setDraftOffset(undefined);
  }, [draftOffset, savedOffset]);

  useLayoutEffect(() => {
    const bar = toolbar.current;
    const root = bar?.parentElement;
    if (!bar || !root) return;
    let active = true;
    let frame = 0;
    let pending = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let retryDelay = 100;
    let lastHeight = -1;
    let lastBase = -1;
    if (!compact) setLayout({ base: 0, viewport: 0, limit: 0, confirmed: 0 });
    const subscription = compact ? listen<number>("pet-toolbar-limit-updated", ({ payload }) => {
      if (!active) return;
      // Apply a tighter limit immediately if the pet moves or the bubble grows.
      setLayout((previous) => ({ ...previous, limit: payload }));
      queue();
    }) : undefined;
    void subscription?.catch(console.error);

    function queue() {
      if (active && !frame && !pending && retry === undefined) frame = requestAnimationFrame(() => void report());
    }

    async function report() {
      frame = 0;
      if (!bar || !root) return;
      const height = bar.getBoundingClientRect().height;
      const bottomGap = compact ? parseFloat(getComputedStyle(root).paddingBottom) : 0;
      const base = toolbarClearance(height, compact, bottomGap, 0);
      const viewport = root.clientHeight;
      const requestedOffset = compact ? clampCompactOffset(target.current, base, viewport, Infinity) : 0;
      const clearance = toolbarClearance(height, compact, bottomGap, requestedOffset);
      if (compact) setLayout((previous) => previous.base === base && previous.viewport === viewport
        ? previous
        : { ...previous, base, viewport });
      if (clearance === lastHeight && base === lastBase) return;
      pending = true;
      try {
        const bubbleLimit = await commands.setPetToolbarHeight(clearance, compact ? base : null);
        lastHeight = clearance;
        lastBase = base;
        retryDelay = 100;
        // Raise the bar only after the native bubble has moved out of its path.
        if (active && compact) setLayout({ base, viewport, limit: bubbleLimit ?? 0, confirmed: requestedOffset });
      } catch (failure) {
        console.error(failure);
        if (active) {
          retry = setTimeout(() => { retry = undefined; queue(); }, retryDelay);
          retryDelay = Math.min(retryDelay * 2, 1000);
        }
      } finally {
        pending = false;
        queue();
      }
    }

    schedule.current = queue;
    const observer = new ResizeObserver(queue);
    observer.observe(bar);
    if (compact) observer.observe(root);
    void report();
    return () => {
      active = false;
      cancelAnimationFrame(frame);
      clearTimeout(retry);
      observer.disconnect();
      void subscription?.then((unlisten) => unlisten(), () => undefined);
      if (gesture.current) setDraftOffset(undefined);
      gesture.current = null;
      dragging.current = false;
    };
  }, [compact, dragging]);

  function onPointerDown(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 2) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    gesture.current = { pointerId: event.pointerId, startY: event.clientY, origin: offset };
    dragging.current = true;
  }

  function finish(event: PointerEvent<HTMLButtonElement>, commit: boolean) {
    const current = gesture.current;
    if (!current || current.pointerId !== event.pointerId) return;
    event.stopPropagation();
    gesture.current = null;
    dragging.current = false;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
    const next = commit
      ? clampCompactOffset(current.origin + current.startY - event.clientY, layout.base, layout.viewport, layout.limit)
      : undefined;
    setDraftOffset(next);
    if (next !== undefined && next !== savedOffset) {
      void saveOffset(next).catch(() => setDraftOffset((draft) => draft === next ? undefined : draft));
    }
  }

  function onPointerMove(event: PointerEvent<HTMLButtonElement>) {
    const current = gesture.current;
    if (!current || event.pointerId !== current.pointerId) return;
    if (!(event.buttons & 2)) {
      finish(event, true);
      return;
    }
    event.stopPropagation();
    setDraftOffset(Math.max(0, current.origin + current.startY - event.clientY));
  }

  return {
    toolbar, offset,
    compactDrag: compact ? {
      onPointerDown, onPointerMove,
      onPointerUp: (event: PointerEvent<HTMLButtonElement>) => finish(event, true),
      onPointerCancel: (event: PointerEvent<HTMLButtonElement>) => finish(event, false),
      onLostPointerCapture: (event: PointerEvent<HTMLButtonElement>) => finish(event, false),
    } : undefined,
  };
}
