/**
 * Pure TypeScript avatar controller interface, strictly isolated from React's render tree.
 * Track C (M1) implements concrete Sprite and optional Live2D renderers behind this interface.
 */
export interface AvatarController {
  mount(container: HTMLElement): Promise<void>;
  setMouth(rms: number): void;
  setActive?(active: boolean): void;
  setLookTarget(clientX: number, clientY: number): void;
  setOffsetY(offsetY: number): void;
  getHeadBounds(): DOMRectReadOnly | null;
  tap(): void;
  setExpression(name: string): void;
  playMotion(group: string, index?: number): void;
  hitTest(clientX: number, clientY: number): boolean;
  dispose(): void;
}
