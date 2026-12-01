const EDGE = 4;
const GAP = 8;
const MAX_WIDTH = 360;
const MIN_SIDE_WIDTH = 112;

const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));

export function positionPetDialog(dialog: HTMLElement, viewport: DOMRectReadOnly, head: DOMRectReadOnly) {
  const { width, height } = viewport;
  if (!dialog.childElementCount || width <= EDGE * 2 || height <= EDGE * 2) return;

  const top = clamp(head.top - viewport.top, EDGE, height - EDGE);
  const bottom = clamp(head.bottom - viewport.top, EDGE, height - EDGE);
  const center = (head.left + head.right) / 2 - viewport.left;
  const leftSpace = head.left - viewport.left - GAP - EDGE;
  const rightSpace = viewport.right - head.right - GAP - EDGE;
  const fullWidth = Math.min(width - EDGE * 2, MAX_WIDTH);
  const fullHeight = height - EDGE * 2;
  dialog.style.maxWidth = `${fullWidth}px`;
  dialog.style.maxHeight = `${fullHeight}px`;

  const above = top - GAP - EDGE;
  const below = height - EDGE - bottom - GAP;
  let x: number;
  let y: number;
  if (dialog.offsetHeight <= above) {
    x = center - dialog.offsetWidth / 2;
    y = top - GAP - dialog.offsetHeight;
  } else if (Math.max(leftSpace, rightSpace) >= MIN_SIDE_WIDTH) {
    // Keep the face free when there is no room directly above it.
    const onRight = rightSpace >= leftSpace;
    dialog.style.maxWidth = `${Math.min(fullWidth, onRight ? rightSpace : leftSpace)}px`;
    x = onRight
      ? head.right - viewport.left + GAP
      : head.left - viewport.left - GAP - dialog.offsetWidth;
    y = (top + bottom - dialog.offsetHeight) / 2;
  } else {
    const useAbove = above > below;
    const available = useAbove ? above : below;
    dialog.style.maxHeight = `${Math.min(fullHeight, Math.max(48, available))}px`;
    x = center - dialog.offsetWidth / 2;
    y = useAbove ? top - GAP - dialog.offsetHeight : bottom + GAP;
  }

  dialog.style.left = `${clamp(x, EDGE, width - EDGE - dialog.offsetWidth)}px`;
  dialog.style.top = `${clamp(y, EDGE, height - EDGE - dialog.offsetHeight)}px`;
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
