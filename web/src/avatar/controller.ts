export type AvatarFrameRates = readonly [active: number, idle: number];
export type AvatarZone = "head" | "face" | "body" | "unknown";
export type AvatarReactionKind = "tapHead" | "tapFace" | "tapBody" | "headpat" | "pokeAnnoyed";

/**
 * Pure TypeScript avatar controller interface, strictly isolated from React's render tree.
 * Track C (M1) implements concrete Sprite and optional Live2D renderers behind this interface.
 */
export interface AvatarController {
  mount(container: HTMLElement): Promise<void>;
  setMouth(rms: number): void;
  setActive?(active: boolean): void;
  setFrameRates?(rates: AvatarFrameRates): void;
  setLookTarget(clientX: number, clientY: number): void;
  setOffsetY(offsetY: number): void;
  setZoom?(scale: number): void;
  getHeadBounds(): DOMRectReadOnly | null;
  getVisibleBounds?(): DOMRectReadOnly | null;
  hitZone?(clientX: number, clientY: number): AvatarZone;
  react?(kind: AvatarReactionKind): void;
  tap(): void;
  setExpression(name: string): void;
  getCapabilities?(): { motionGroups: string[]; expressionNames: string[] };
  playMotion(group: string, index?: number): void;
  hitTest(clientX: number, clientY: number): boolean;
  dispose(): void;
}
