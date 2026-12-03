import type { AvatarController, AvatarEdgePeekSide, AvatarReactionKind, AvatarZone } from "./controller";

// Original, project-owned vector art. The face layers share a single painted silhouette.
const artwork = `
<svg viewBox="0 0 300 332" width="100%" height="100%" aria-hidden="true"
     xmlns="http://www.w3.org/2000/svg" style="display:block;pointer-events:none">
  <g stroke="#35263a" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"
     style="pointer-events:visiblePainted;transform-box:fill-box;transform-origin:center bottom">
    <path fill="#a86d60" d="M196 276c20-14 45-13 62-35 18-22 3-37 14-38 19-1 24 28 14 47-14 31-42 47-79 51z"/>
    <path fill="#d09a7f" d="M258 241c12-15 10-27 11-33 4-14 22-1 22 18l-1 12c-7 7-21 10-32 3z"/>
    <path fill="#b77e69" d="M77 231c11-21 37-35 72-35s64 14 75 39c11 24 7 56-9 71-7 7-21 9-36 9h-60c-31 0-51-12-52-38-1-18 2-35 10-46z"/>
    <path fill="#ffe8cf" stroke="none" d="M107 255c11-15 25-17 42-17 26 0 47 13 50 36 0 16-7 25-16 30h-65c-14-5-19-15-19-28 0-8 3-15 8-21z"/>
    <path fill="#815469" d="M71 273c-14 4-26 14-20 26 5 11 23 16 41 12 12-3 19-9 15-22-2-10-19-20-36-16zm154 0c14 4 26 14 20 26-5 11-23 16-41 12-12-3-19-9-15-22 2-10 19-20 36-16z"/>
    <path fill="#88596b" d="M53 90C35 76 32 46 49 32c15-13 41-2 61 21m79 0c20-23 46-34 61-21 17 14 14 44-4 58"/>
    <path fill="#e9afa7" stroke="none" d="M55 74c-9-10-10-24-1-30 8-5 22 2 32 13m125 0c10-11 24-18 32-13 9 6 8 20-1 30"/>
    <path fill="#e5af8d" d="M150 49c48 0 94 18 111 65 17 44 0 84-28 101-19 12-42 17-83 17s-64-5-83-17c-28-17-45-57-28-101 17-47 63-65 111-65z"/>
    <path fill="#ffead4" stroke="none" d="M99 166c23 0 33-10 51-10s28 10 51 10 42 4 54 16c-15 35-52 43-105 43s-90-8-105-43c12-12 31-16 54-16z"/>
    <path fill="#916074" stroke="none" d="M54 137c8-21 23-27 45-20 19 5 35 17 34 31-1 16-23 24-45 20-24-2-40-15-34-31zm192 0c-8-21-23-27-45-20-19 5-35 17-34 31 1 16 23 24 45 20 24-2 40-15 34-31z"/>
    <path fill="none" stroke="#825064" stroke-width="4" d="M137 86l-2-9m14 8v-11m12 12 3-9"/>
    <g data-eyes="neutral" fill="#35263a" stroke="none">
      <ellipse cx="101" cy="143" rx="9" ry="12"/><ellipse cx="199" cy="143" rx="9" ry="12"/>
      <circle cx="104" cy="140" r="2.8" fill="#fff9ef"/><circle cx="202" cy="140" r="2.8" fill="#fff9ef"/>
    </g>
    <path data-eyes="happy" visibility="hidden" fill="none" d="M91 146q10-14 20 0m78 0q10-14 20 0"/>
    <g data-eyes="listening" visibility="hidden" fill="#35263a" stroke="none">
      <ellipse cx="101" cy="141" rx="10" ry="15"/><ellipse cx="199" cy="141" rx="10" ry="15"/>
      <circle cx="104" cy="137" r="3.4" fill="#fff9ef"/><circle cx="202" cy="137" r="3.4" fill="#fff9ef"/>
    </g>
    <ellipse cx="74" cy="174" rx="14" ry="6" fill="#e89d9b" stroke="none"/>
    <ellipse cx="226" cy="174" rx="14" ry="6" fill="#e89d9b" stroke="none"/>
    <path d="M137 165q13-8 26 0-3 6-13 9-10-3-13-9z" fill="#35263a" stroke="none"/>
    <path data-mouth-closed d="M139 183q11 10 22 0" fill="none" stroke-width="3.5"/>
    <g data-mouth-open visibility="hidden" stroke="none">
      <ellipse cx="150" cy="189" rx="11" ry="3" fill="#512b40"/>
      <ellipse cx="150" cy="189" rx="5.5" ry="1.5" fill="#e59b9b"/>
    </g>
    <path fill="#346d6c" d="M89 217c23 16 95 17 122 0l5 18c-7 8-30 14-62 14s-54-4-70-12z"/>
    <path fill="#54958a" d="M160 239c10 1 18-1 26-3l11 39-15-3-12 7z"/>
    <circle cx="157" cy="238" r="8" fill="#f7ca71" stroke-width="3"/>
  </g>
  <rect data-head-bounds x="32" y="23" width="236" height="208" visibility="hidden"/>
</svg>`;

export class FallbackSpriteAvatar implements AvatarController {
  private svg: SVGSVGElement | null = null;
  private offsetY = 0;
  private zoom = 1;
  private edgePeek: AvatarEdgePeekSide = null;
  private expression = "neutral";
  private tapTimer = 0;
  private sway: Animation | undefined;

  async mount(container: HTMLElement): Promise<void> {
    this.dispose();
    const template = document.createElement("template");
    template.innerHTML = artwork;
    this.svg = template.content.querySelector("svg")!;
    this.setOffsetY(this.offsetY);
    container.append(this.svg);
  }

  setMouth(rms: number): void {
    if (!this.svg) return;
    const amount = Math.max(0, Math.min(1, rms * 6));
    const closed = this.svg.querySelector("[data-mouth-closed]")!;
    const open = this.svg.querySelector("[data-mouth-open]")!;
    const [cavity, tongue] = open.querySelectorAll("ellipse");
    closed.setAttribute("visibility", amount < 0.07 ? "visible" : "hidden");
    open.setAttribute("visibility", amount < 0.07 ? "hidden" : "visible");
    cavity.setAttribute("ry", String(2 + amount * 9));
    tongue.setAttribute("cy", String(189 + amount * 4));
    tongue.setAttribute("ry", String(0.8 + amount * 3));
  }

  setExpression(name: string): void {
    clearTimeout(this.tapTimer);
    this.expression = name === "happy" || name === "listening" ? name : "neutral";
    this.showEyes(this.expression);
  }

  setLookTarget(): void {
    // The built-in art has fixed eye positions.
  }

  setOffsetY(offsetY: number): void {
    this.offsetY = offsetY;
    this.applyTransform();
  }

  setEdgePeek(side: AvatarEdgePeekSide): void {
    this.edgePeek = side;
    this.applyTransform();
  }

  setZoom(scale: number): void {
    this.zoom = scale;
    this.applyTransform();
  }

  private applyTransform(): void {
    if (!this.svg) return;
    this.svg.style.transition = "transform 220ms ease-out";
    const side = this.edgePeek === "left" ? 1 : this.edgePeek === "right" ? -1 : 0;
    this.svg.style.transformOrigin = side === 0 ? "50% 32%" : side > 0 ? "22% bottom" : "78% bottom";
    this.svg.style.transform = `translate(${side * 5}%, ${this.offsetY * 100}%) rotate(${side * 25}deg) scale(${this.zoom})`;
  }

  getHeadBounds(): DOMRectReadOnly | null {
    return this.svg?.querySelector("[data-head-bounds]")?.getBoundingClientRect() ?? null;
  }

  getVisibleBounds(): DOMRectReadOnly | null {
    return this.svg?.firstElementChild?.getBoundingClientRect() ?? this.svg?.getBoundingClientRect() ?? null;
  }

  hitZone(clientX: number, clientY: number): AvatarZone {
    if (!this.hitTest(clientX, clientY)) return "unknown";
    const head = this.getHeadBounds();
    if (head && clientX >= head.left && clientX <= head.right && clientY >= head.top && clientY <= head.bottom) {
      return clientY <= head.top + head.height * 0.55 ? "head" : "face";
    }
    return "body";
  }

  react(kind: AvatarReactionKind): void {
    clearTimeout(this.tapTimer);
    this.showEyes(kind === "pokeAnnoyed" ? "listening" : "happy");
    if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
      this.sway?.cancel();
      const keyframes = kind === "headpat"
        ? [{ transform: "rotate(0deg) scale(1)" }, { transform: "rotate(-4deg) scale(1.02, 0.98)" }, { transform: "rotate(4deg) scale(1.02, 0.98)" }, { transform: "rotate(0deg) scale(1)" }]
        : kind === "pokeAnnoyed"
          ? [{ transform: "translateX(0)" }, { transform: "translateX(-4px) rotate(-2deg)" }, { transform: "translateX(4px) rotate(2deg)" }, { transform: "translateX(0)" }]
          : [{ transform: "rotate(0deg)" }, { transform: "rotate(-3deg) translateY(-3px)" }, { transform: "rotate(0deg)" }];
      this.sway = this.svg?.firstElementChild?.animate(keyframes, { duration: kind === "headpat" ? 640 : 340 });
    }
    this.tapTimer = window.setTimeout(() => this.showEyes(this.expression), kind === "headpat" ? 1200 : 750);
  }

  tap(): void {
    this.react("tapBody");
  }

  private showEyes(expression: string): void {
    this.svg?.querySelectorAll("[data-eyes]").forEach((eyes) => {
      eyes.setAttribute("visibility", eyes.getAttribute("data-eyes") === expression ? "visible" : "hidden");
    });
  }

  playMotion(group: string): void {
    if (group === "greet" && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
      this.sway?.cancel();
      this.sway = this.svg?.firstElementChild?.animate(
        [{ transform: "rotate(0deg)" }, { transform: "rotate(-3deg)" }, { transform: "rotate(0deg)" }],
        { duration: 320 },
      );
    }
  }

  hitTest(clientX: number, clientY: number): boolean {
    const paintedElement = document.elementFromPoint(clientX, clientY);
    return !!this.svg && paintedElement !== this.svg && this.svg.contains(paintedElement);
  }

  dispose(): void {
    clearTimeout(this.tapTimer);
    this.sway?.cancel();
    this.svg?.remove();
    this.svg = null;
  }
}
