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

/**
 * Partitions auxiliary bottom-menu buttons into balanced contiguous rows such that:
 * 1. Total width stays within `maxRowWidth` (capped at <= 2.5x visible avatar width).
 * 2. No row ever has only 1 isolated button (unless the user only enabled 1 button in total).
 * 3. When split into 2+ rows, row widths are as visually even as possible.
 */
export function computeBalancedMenuRows(
  widths: readonly number[],
  maxRowWidth: number,
  gap = 4,
): number[][] {
  const n = widths.length;
  if (n === 0) return [];
  if (n === 1) return [[0]];

  const rowWidth = (start: number, end: number) => {
    let sum = 0;
    for (let i = start; i < end; i++) sum += widths[i];
    return sum + Math.max(0, end - start - 1) * gap;
  };

  // Single row fits cleanly within maxRowWidth, or n <= 3 where any split would leave an orphan 1-button row.
  if (n <= 3 || rowWidth(0, n) <= maxRowWidth) {
    return [Array.from({ length: n }, (_, i) => i)];
  }

  // Generate all contiguous partitions into `r` rows where every row has >= 2 items.
  const maxRows = Math.floor(n / 2);
  let bestPartition: number[][] | null = null;
  let bestFits = false;
  let bestOverflow = Infinity;
  let bestSpread = Infinity;

  const currentCuts: number[] = [];
  const search = (start: number, remainingRows: number) => {
    if (remainingRows === 1) {
      const count = n - start;
      if (count < 2) return;
      const bounds = [0, ...currentCuts, n];
      const rWidths: number[] = [];
      let maxW = 0;
      let minW = Infinity;
      for (let r = 0; r < bounds.length - 1; r++) {
        const w = rowWidth(bounds[r], bounds[r + 1]);
        rWidths.push(w);
        if (w > maxW) maxW = w;
        if (w < minW) minW = w;
      }
      const fits = maxW <= maxRowWidth;
      const overflow = Math.max(0, maxW - maxRowWidth);
      const spread = maxW - minW;
      const better =
        !bestPartition ||
        (fits && !bestFits) ||
        (fits === bestFits &&
          (fits
            ? spread < bestSpread || (spread === bestSpread && rWidths.length < bestPartition.length)
            : overflow < bestOverflow || (overflow === bestOverflow && spread < bestSpread)));
      if (better) {
        bestFits = fits;
        bestOverflow = overflow;
        bestSpread = spread;
        bestPartition = [];
        for (let r = 0; r < bounds.length - 1; r++) {
          const row: number[] = [];
          for (let i = bounds[r]; i < bounds[r + 1]; i++) row.push(i);
          bestPartition.push(row);
        }
      }
      return;
    }
    const minEnd = start + 2;
    const maxEnd = n - (remainingRows - 1) * 2;
    for (let end = minEnd; end <= maxEnd; end++) {
      currentCuts.push(end);
      search(end, remainingRows - 1);
      currentCuts.pop();
    }
  };

  for (let rows = 2; rows <= maxRows; rows++) {
    search(0, rows);
    // Prefer the fewest rows that fit cleanly without exceeding maxRowWidth.
    if (bestFits) break;
  }

  return bestPartition ?? [Array.from({ length: n }, (_, i) => i)];
}
