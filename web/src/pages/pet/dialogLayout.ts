export const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));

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
