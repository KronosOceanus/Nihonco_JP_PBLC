import type { AvatarController } from "./controller";

/**
 * Built-in royalty-free fallback sprite/SVG avatar renderer (works out of the box without Live2D).
 * Track C (M1) replaces this minimal placeholder with full differential sprite + mouth animation.
 */
export class FallbackSpriteAvatar implements AvatarController {
  private container: HTMLElement | null = null;
  private mouthValue = 0;

  async mount(container: HTMLElement): Promise<void> {
    this.container = container;
  }

  setMouth(rms: number): void {
    this.mouthValue = Math.max(0, Math.min(1, rms));
  }

  setExpression(_name: string): void {}

  playMotion(_group: string, _index?: number): void {}

  hitTest(_clientX: number, _clientY: number): boolean {
    return this.container !== null && this.mouthValue >= 0;
  }

  dispose(): void {
    this.container = null;
  }
}
