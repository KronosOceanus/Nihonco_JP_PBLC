import type { AvatarController } from "./controller";

/**
 * Optional PixiJS + Live2D Cubism renderer (activated when user imports Cubism Core & model).
 * Track C (M1) implements Live2D model loading, idle breathing, and mouth parameter binding here.
 */
export class Live2dAvatar implements AvatarController {
  async mount(_container: HTMLElement): Promise<void> {
    throw new Error("Live2D renderer not yet wired (Track C M1 task)");
  }

  setMouth(_rms: number): void {}
  setExpression(_name: string): void {}
  playMotion(_group: string, _index?: number): void {}
  hitTest(_clientX: number, _clientY: number): boolean {
    return false;
  }
  dispose(): void {}
}
