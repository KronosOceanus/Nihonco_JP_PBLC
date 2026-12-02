const EDGE = 4;
const GAP = 8;
const MAX_WIDTH = 360;
export const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));

export function positionPetDialog(dialog: HTMLElement, viewport: DOMRectReadOnly, head: DOMRectReadOnly,
  offsetY: number, scale: number) {
  const { width, height } = viewport;
  if (!dialog.childElementCount || width <= EDGE * 2 || height <= EDGE * 2) return;

  dialog.style.maxWidth = `${Math.min(width - EDGE * 2, MAX_WIDTH * scale)}px`;
  dialog.style.maxHeight = `${Math.min(height - EDGE * 2, Math.max(80, height * 0.65))}px`;
  const top = Math.max(EDGE, head.top - viewport.top - GAP - dialog.offsetHeight);
  dialog.style.left = `${(width - dialog.offsetWidth) / 2}px`;
  dialog.style.top = `${clamp(top + offsetY, EDGE, height - EDGE - dialog.offsetHeight)}px`;
}

export function positionPetLookup(card: HTMLElement, viewport: DOMRectReadOnly, dialog: DOMRectReadOnly) {
  const width = Math.min(252, viewport.width - EDGE * 2);
  const height = viewport.height - EDGE * 2;
  const left = dialog.left - viewport.left;
  const right = dialog.right - viewport.left;
  const top = dialog.top - viewport.top;
  const bottom = dialog.bottom - viewport.top;
  card.style.maxWidth = `${width}px`;
  card.style.maxHeight = `${height}px`;
  const cardWidth = card.offsetWidth;
  let x = left;
  let y = top;
  if (viewport.width - right >= cardWidth + GAP + EDGE) {
    x = right + GAP;
  } else if (left >= cardWidth + GAP + EDGE) {
    x = left - GAP - cardWidth;
  } else {
    const below = viewport.height - bottom - GAP - EDGE;
    const above = top - GAP - EDGE;
    const useBelow = below >= above;
    const space = useBelow ? below : above;
    card.style.maxHeight = `${Math.min(height, Math.max(104, space))}px`;
    y = useBelow ? bottom + GAP : top - GAP - card.offsetHeight;
  }
  card.style.left = `${clamp(x, EDGE, viewport.width - EDGE - cardWidth)}px`;
  card.style.top = `${clamp(y, EDGE, viewport.height - EDGE - card.offsetHeight)}px`;
}
