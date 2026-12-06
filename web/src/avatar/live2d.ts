import { convertFileSrc } from "@tauri-apps/api/core";
import type { Application, Rectangle, Renderer } from "pixi.js";
import type { Cubism4InternalModel, Live2DModel } from "pixi-live2d-display/cubism4";
import type { AvatarController, AvatarFrameRates, AvatarReactionKind, AvatarZone } from "./controller";

interface TouchImpulse {
  kind: AvatarReactionKind;
  startedAt: number;
  durationMs: number;
  sign: number;
}

interface Live2dOptions {
  corePath: string;
  modelPath: string;
  scale?: number;
  frameRates: AvatarFrameRates;
  onError: (error: unknown) => void;
}

const expressionAliases: Record<string, string[]> = {
  happy: ["happy", "smile", "joy", "glad"],
  excited: ["excited", "enthusiastic", "energetic", "upbeat", "happy"],
  playful: ["playful", "tease", "smug", "wink", "shy"],
  angry: ["angry", "anger", "pout", "annoy"],
  sad: ["sad", "cry", "sorrow"],
  whisper: ["whisper", "hush", "secret"],
  gentle: ["gentle", "soft", "warm", "smile"],
  surprised: ["surpris", "shock", "startled"],
  calm: ["calm", "relax", "neutral", "normal", "default"],
  shy: ["shy", "blush", "embarrass"],
  annoyed: ["angry", "pout", "annoy"],
  listening: ["listen", "think", "curious", "neutral", "normal"],
  neutral: ["neutral", "normal", "default"],
};

const maxFrameStepMs = 50;
const idleBlinkGraceSecs = 0.45;

function avoidOverlappingIdleBlinks(internal: Cubism4InternalModel) {
  const { motionManager, eyeBlink } = internal;
  if (!eyeBlink) return;
  let idleDrivesEyes = false;
  let grace = 0;
  const finishMotion = () => {
    if (idleDrivesEyes) grace = idleBlinkGraceSecs;
    idleDrivesEyes = false;
  };
  motionManager.on("motionFinish", finishMotion);
  motionManager.on("motionStart", (group: string, index: number) => {
    finishMotion();
    if (group !== motionManager.groups.idle) return;
    const motion = motionManager.motionGroups[group]?.[index];
    idleDrivesEyes = motion?._motionData.curves.some(({ id }) =>
      id === "ParamEyeLOpen" || id === "ParamEyeROpen" || id === "EyeBlink" || motionManager.eyeBlinkIds.includes(id),
    ) ?? false;
  });
  // Cubism skips automatic blinks on frames updated by a motion. Keep them
  // out of the short hand-off between eye-animated idle clips as well.
  const autoBlink = eyeBlink.updateParameters.bind(eyeBlink);
  eyeBlink.updateParameters = (core, dt) => {
    if (idleDrivesEyes) return;
    if (grace > 0) {
      grace -= Math.min(dt, maxFrameStepMs / 1000);
      return;
    }
    autoBlink(core, Math.min(dt, maxFrameStepMs / 1000));
  };
}

let loadedCore: { path: string; ready: Promise<void> } | undefined;

function assetUrl(path: string): string {
  const url = new URL(convertFileSrc(path.replaceAll("\\", "/")));
  // Relative references in model3.json need real URL directory separators.
  url.pathname = url.pathname.replace(/%2f/gi, "/");
  return url.href;
}

interface CubismCoreGlobal {
  Version?: { csmGetVersion?: () => number };
  Model?: {
    fromMoc?: (...args: unknown[]) => unknown;
    __nihoncoCore6Shimmed?: boolean;
  };
}

function getCubismCore(): CubismCoreGlobal | undefined {
  return (window as unknown as { Live2DCubismCore?: CubismCoreGlobal }).Live2DCubismCore;
}

/**
 * Live2D Cubism Core 6.x initializes its embedded Emscripten WASM asynchronously after
 * `script.onload`. Wait until `csmGetVersion()` succeeds before instantiating any model.
 */
async function waitForCubismCoreReady(timeoutMs = 5000): Promise<void> {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    const core = getCubismCore();
    if (core?.Version?.csmGetVersion) {
      try {
        const version = core.Version.csmGetVersion();
        if (typeof version === "number" && version > 0) return;
      } catch {
        // Core 6 WASM module is still compiling; retry shortly.
      }
    }
    await new Promise((resolve) => window.setTimeout(resolve, 15));
  }
  throw new Error("Live2D Cubism Core 初始化超时，请检查脚本文件是否完整");
}

/**
 * Bridges Cubism Core 6.x's moved `renderOrders` field (top-level `model.renderOrders`
 * instead of `model.drawables.renderOrders`) so `pixi-live2d-display` works seamlessly
 * across Cubism Core 4, 5, and 6.
 */
function installCubismCore6CompatShim(): void {
  const modelApi = getCubismCore()?.Model;
  if (!modelApi || typeof modelApi.fromMoc !== "function" || modelApi.__nihoncoCore6Shimmed) {
    return;
  }
  const originalFromMoc = modelApi.fromMoc.bind(modelApi);
  modelApi.fromMoc = (...args: unknown[]) => {
    const model = originalFromMoc(...args) as {
      drawables?: { count?: number; renderOrders?: Int32Array };
      renderOrders?: Int32Array;
    } | null;
    if (
      model &&
      model.drawables &&
      model.drawables.renderOrders === undefined &&
      model.renderOrders !== undefined
    ) {
      Object.defineProperty(model.drawables, "renderOrders", {
        configurable: true,
        enumerable: true,
        get() {
          const orders = model.renderOrders;
          const count = model.drawables?.count;
          if (orders && typeof count === "number" && orders.length > count && typeof orders.subarray === "function") {
            return orders.subarray(0, count);
          }
          return orders;
        },
      });
    }
    return model;
  };
  modelApi.__nihoncoCore6Shimmed = true;
}

function loadCore(path: string): Promise<void> {
  if (loadedCore) {
    if (loadedCore.path !== path) {
      return Promise.reject(new Error("请重新启动 Nihonco 以加载新配置的 Cubism Core"));
    }
    return loadedCore.ready;
  }
  const ready = new Promise<void>((resolve, reject) => {
    const script = document.createElement("script");
    script.src = assetUrl(path);
    script.onload = () => {
      script.remove();
      if ("Live2DCubismCore" in window) resolve();
      else reject(new Error("指定的脚本未提供 Live2D Cubism Core"));
    };
    script.onerror = () => {
      script.remove();
      reject(new Error("无法读取本地 Cubism Core 脚本"));
    };
    document.head.append(script);
  }).then(async () => {
    await waitForCubismCoreReady();
    installCubismCore6CompatShim();
  });
  loadedCore = { path, ready };
  return ready.catch((error) => {
    loadedCore = undefined;
    throw error;
  });
}

export class Live2dAvatar implements AvatarController {
  private app: Application | null = null;
  private renderer: Renderer | null = null;
  private model: Live2DModel | null = null;
  private observer: ResizeObserver | null = null;
  private generation = 0;
  private mouth = 0;
  private active = true;
  private frameRates: AvatarFrameRates;
  private pixel = new Uint8Array(4);
  private lookTarget = { x: 0, y: 0 };
  private offsetY = 0;
  private baseX = 0;
  private baseY = 0;
  private zoom = 1;
  private fitScale = 1;
  private visibleBounds: DOMRectReadOnly | null = null;
  private headBounds: DOMRectReadOnly | null = null;
  private motionGroups: string[] = [];
  private expressionNames: string[] = [];
  private impulse: TouchImpulse | null = null;
  private expressionRevertTimer = 0;
  private tiltSign = 1;

  constructor(private readonly options: Live2dOptions) {
    this.frameRates = options.frameRates;
  }

  async mount(container: HTMLElement): Promise<void> {
    this.dispose();
    const generation = this.generation;
    await loadCore(this.options.corePath);
    const [pixi, live2d] = await Promise.all([
      import("pixi.js"),
      import("pixi-live2d-display/cubism4"),
    ]);
    if (this.generation !== generation) return;

    const model = await live2d.Live2DModel.from(
      assetUrl(this.options.modelPath),
      { autoInteract: false, autoUpdate: false },
    );
    if (this.generation !== generation) {
      model.destroy({ children: true, texture: true, baseTexture: true });
      return;
    }
    this.model = model;
    try {
      const internal = model.internalModel;
      if (!(internal instanceof live2d.Cubism4InternalModel)) {
        throw new Error("需要 Cubism 3 或 4 的 .model3.json 模型");
      }
      avoidOverlappingIdleBlinks(internal);
      // Discover real motion groups & expressions declared by this model3.json.
      const defs = internal.motionManager.definitions as Record<string, unknown[] | undefined> | undefined;
      this.motionGroups = defs
        ? Object.entries(defs).filter(([, list]) => Array.isArray(list) && list.length > 0).map(([name]) => name)
        : [];
      const exprDefs = (internal.motionManager.expressionManager?.definitions ?? []) as Array<{ Name?: string; name?: string }>;
      this.expressionNames = exprDefs
        .map((item) => item?.Name ?? item?.name ?? "")
        .filter((name) => name.length > 0);
      // Use the neutral silhouette so empty canvas margins and idle animations do not move bubbles.
      let silhouette: Rectangle | undefined;
      const meshBounds = new pixi.Rectangle();
      internal.getDrawableIDs().forEach((_, index) => {
        if (internal.coreModel.getDrawableDynamicFlagIsVisible(index) &&
            internal.coreModel.getDrawableOpacity(index) > 0) {
          internal.getDrawableBounds(index, meshBounds);
          if (silhouette) silhouette.enlarge(meshBounds);
          else silhouette = meshBounds.clone();
        }
      });
      const artwork = silhouette ?? new pixi.Rectangle(0, 0, internal.originalWidth, internal.originalHeight);
      const layout = internal.localTransform;
      const visX = layout.tx + artwork.x * layout.a;
      const visY = layout.ty + artwork.y * layout.d;
      const visW = Math.max(1, artwork.width * layout.a);
      const visH = Math.max(1, artwork.height * layout.d);
      this.visibleBounds = new DOMRect(visX, visY, visW, visH);
      this.headBounds = new DOMRect(
        visX + visW * 0.1,
        visY,
        visW * 0.8,
        visH * 0.28,
      );
      const app = new pixi.Application({
        autoStart: false,
        autoDensity: true,
        backgroundAlpha: 0,
        // Cubism textures supply edge alpha without a full-canvas MSAA resolve each frame.
        antialias: false,
        preserveDrawingBuffer: true,
        resolution: window.devicePixelRatio,
      });
      this.app = app;
      this.applyFrameRate();
      if (!(app.renderer instanceof pixi.Renderer)) throw new Error("Live2D 需要 WebGL");
      const renderer = app.renderer;
      this.renderer = renderer;

      let gazeX = 0;
      let gazeY = 0;
      // Cubism restores saved motion parameters each frame. Apply gaze & touch impulse during its focus pass.
      internal.updateFocus = () => {
        const blend = 1 - Math.exp(-Math.min(app.ticker.deltaMS, maxFrameStepMs) / 130);
        gazeX += (this.lookTarget.x - gazeX) * blend;
        gazeY += (this.lookTarget.y - gazeY) * blend;
        const core = internal.coreModel;
        let addAngleX = gazeX * 30;
        let addAngleY = gazeY * 30;
        let addAngleZ = 0;
        let addBodyX = gazeX * 10;
        let addBodyZ = 0;
        if (this.impulse) {
          const elapsed = performance.now() - this.impulse.startedAt;
          if (elapsed >= this.impulse.durationMs) {
            this.impulse = null;
          } else {
            const t = elapsed / this.impulse.durationMs;
            const env = Math.sin(Math.PI * t);
            const s = this.impulse.sign;
            if (this.impulse.kind === "headpat") {
              const sway = Math.sin(t * Math.PI * 3);
              addAngleZ += sway * 11 * env;
              addAngleY += 6 * env;
              addBodyZ += sway * 3 * env;
              core.addParameterValueById("ParamEyeLSmile", 0.85 * env);
              core.addParameterValueById("ParamEyeRSmile", 0.85 * env);
              core.addParameterValueById("ParamCheek", 0.7 * env);
            } else if (this.impulse.kind === "tapHead") {
              addAngleZ += s * 13 * env;
              addAngleY += -7 * Math.sin(t * Math.PI * 2) * env;
              core.addParameterValueById("ParamEyeLSmile", 0.65 * env);
              core.addParameterValueById("ParamEyeRSmile", 0.65 * env);
            } else if (this.impulse.kind === "tapFace") {
              addAngleZ += s * 10 * env;
              addAngleX += s * 8 * env;
              core.addParameterValueById("ParamCheek", 0.85 * env);
            } else if (this.impulse.kind === "pokeAnnoyed") {
              const shake = Math.sin(t * Math.PI * 4);
              addAngleX += shake * 18 * env;
              addAngleZ += shake * 6 * env;
              addBodyX += shake * 5 * env;
            } else {
              addAngleZ += s * 8 * env;
              addBodyX += s * 7 * env;
              addBodyZ += s * 4 * env;
            }
          }
        }
        core.addParameterValueById("ParamAngleX", addAngleX);
        core.addParameterValueById("ParamAngleY", addAngleY);
        core.addParameterValueById("ParamAngleZ", addAngleZ);
        core.addParameterValueById("ParamEyeBallX", Math.max(-1, Math.min(1, gazeX)));
        core.addParameterValueById("ParamEyeBallY", gazeY);
        core.addParameterValueById("ParamBodyAngleX", addBodyX);
        core.addParameterValueById("ParamBodyAngleZ", addBodyZ);
      };
      internal.on("beforeModelUpdate", () => {
        internal.coreModel.setParameterValueById("ParamMouthOpenY", this.mouth);
      });
      app.stage.addChild(model);
      app.ticker.add(() => model.update(Math.min(app.ticker.deltaMS, maxFrameStepMs)));
      app.view.style.pointerEvents = "none";
      app.view.style.display = "block";
      container.append(app.view);

      const resize = () => {
        const { width, height } = container.getBoundingClientRect();
        if (width < 1 || height < 1) return;
        renderer.resolution = window.devicePixelRatio;
        renderer.resize(width, height);
        // Scale against visible silhouette bounds so models with large transparent canvas margins
        // (such as Hiyori) can grow to the same visual size as full-bleed models.
        const vis = this.visibleBounds ?? new DOMRect(0, 0, internal.width, internal.height);
        this.fitScale = Math.min((width * 0.99) / vis.width, (height * 0.99) / vis.height);
        this.updateScale();
      };
      this.observer = new ResizeObserver(resize);
      this.observer.observe(container);
      resize();
      // Trial-render the first frame synchronously so any Core/WebGL incompatibility
      // fails inside mount() before the pet page adopts this avatar.
      model.update(16);
      app.render();
      app.start();
    } catch (error) {
      this.dispose();
      throw error;
    }
  }

  setMouth(rms: number): void {
    this.mouth = Math.max(0, Math.min(1, rms * 6));
  }

  setActive(active: boolean): void {
    if (this.active === active) return;
    this.active = active;
    this.applyFrameRate();
  }

  setFrameRates(rates: AvatarFrameRates): void {
    this.frameRates = rates;
    this.applyFrameRate();
  }

  private applyFrameRate(): void {
    const [active, idle] = this.frameRates;
    const cap = this.active ? active : idle;
    const ticker = this.app?.ticker;
    // Pixi uses 0 to render on each WebView animation frame.
    if (ticker && ticker.maxFPS !== cap) ticker.maxFPS = cap;
  }

  setLookTarget(clientX: number, clientY: number): void {
    const rect = this.renderer?.view.getBoundingClientRect();
    if (!rect?.width || !rect.height) return;
    const x = (clientX - rect.left - rect.width / 2) / (rect.width * 0.75);
    const y = (rect.top + rect.height * (0.32 + this.offsetY) - clientY) / (rect.height * 0.75);
    const extent = Math.max(1, Math.hypot(x, y));
    this.lookTarget = { x: x / extent, y: y / extent };
  }

  setOffsetY(offsetY: number): void {
    this.offsetY = offsetY;
    this.applyPosition();
  }

  setZoom(scale: number): void {
    this.zoom = scale;
    this.updateScale();
  }

  private updateScale(): void {
    const { model, renderer, visibleBounds: vis } = this;
    if (!model || !renderer || !vis) return;
    const scale = this.fitScale * (this.options.scale ?? 1);
    const zoomed = scale * this.zoom;
    model.scale.set(zoomed);
    const upperBody = vis.y + vis.height * 0.32;
    this.baseX = renderer.screen.width / 2 - (vis.x + vis.width / 2) * zoomed;
    this.baseY = renderer.screen.height - (vis.y + vis.height) * scale
      - upperBody * (zoomed - scale);
    this.applyPosition();
  }

  private applyPosition(): void {
    const { model, renderer, visibleBounds: vis } = this;
    if (!model || !renderer || !vis) return;
    const { height } = renderer.screen;
    model.pivot.set(0, 0);
    model.rotation = 0;
    model.position.set(this.baseX, this.baseY + height * this.offsetY);
  }

  private clientBounds(bounds: DOMRectReadOnly | null): DOMRectReadOnly | null {
    const { model, renderer } = this;
    if (!model || !renderer || !bounds) return null;
    const canvas = renderer.view.getBoundingClientRect();
    const corners = [
      { x: bounds.left, y: bounds.top }, { x: bounds.right, y: bounds.top },
      { x: bounds.left, y: bounds.bottom }, { x: bounds.right, y: bounds.bottom },
    ].map((point) => model.toGlobal(point));
    const left = Math.min(...corners.map((point) => point.x));
    const right = Math.max(...corners.map((point) => point.x));
    const top = Math.min(...corners.map((point) => point.y));
    const bottom = Math.max(...corners.map((point) => point.y));
    return new DOMRect(canvas.left + left, canvas.top + top, right - left, bottom - top);
  }

  getHeadBounds(): DOMRectReadOnly | null {
    return this.clientBounds(this.headBounds);
  }

  getVisibleBounds(): DOMRectReadOnly | null {
    return this.clientBounds(this.visibleBounds);
  }

  hitZone(clientX: number, clientY: number): AvatarZone {
    if (!this.hitTest(clientX, clientY)) return "unknown";
    const { model, renderer } = this;
    if (model && renderer) {
      const rect = renderer.view.getBoundingClientRect();
      const localX = clientX - rect.left;
      const localY = clientY - rect.top;
      try {
        const areas = model.hitTest(localX, localY);
        for (const area of areas) {
          const lower = area.toLowerCase();
          if (lower.includes("head") || lower.includes("hair") || lower.includes("ear")) return "head";
          if (lower.includes("face") || lower.includes("cheek") || lower.includes("eye") || lower.includes("mouth")) return "face";
          if (lower.includes("body") || lower.includes("chest") || lower.includes("arm") || lower.includes("hand") || lower.includes("skirt")) return "body";
        }
      } catch {
        // Model may not define HitAreas; fall through to silhouette headBounds fallback.
      }
    }
    const head = this.getHeadBounds();
    if (head && clientX >= head.left && clientX <= head.right && clientY >= head.top && clientY <= head.bottom) {
      return clientY <= head.top + head.height * 0.55 ? "head" : "face";
    }
    return "body";
  }

  react(kind: AvatarReactionKind): void {
    this.tiltSign = -this.tiltSign;
    this.impulse = {
      kind,
      startedAt: performance.now(),
      durationMs: kind === "headpat" ? 1150 : kind === "pokeAnnoyed" ? 680 : 580,
      sign: this.tiltSign,
    };
    const motionPatterns: Record<AvatarReactionKind, string[]> = {
      headpat: ["head", "flick_head", "happy", "tap"],
      tapHead: ["head", "flick_head", "tap_head", "tap"],
      tapFace: ["face", "cheek", "shy", "tap"],
      tapBody: ["tap_body", "tapbody", "body", "tap"],
      pokeAnnoyed: ["shake", "angry", "flick", "tap"],
    };
    const matchedMotion = this.findMotionGroup(motionPatterns[kind]);
    if (matchedMotion) this.playMotion(matchedMotion);

    const exprPatterns: Record<AvatarReactionKind, string[]> = {
      headpat: ["happy", "smile", "joy", "shy", "blush"],
      tapHead: ["happy", "smile", "joy"],
      tapFace: ["shy", "blush", "surprise", "happy"],
      tapBody: ["surprise", "happy", "smile"],
      pokeAnnoyed: ["angry", "pout", "sad", "annoy"],
    };
    const matchedExpr = this.findExpression(exprPatterns[kind]);
    this.setExpression(matchedExpr ?? "neutral");
    if (matchedExpr) {
      this.expressionRevertTimer = window.setTimeout(() => {
        this.setExpression("neutral");
      }, 1800);
    }
  }

  private findMotionGroup(patterns: string[]): string | undefined {
    for (const pattern of patterns) {
      const found = this.motionGroups.find((group) => group.toLowerCase().includes(pattern));
      if (found) return found;
    }
    return this.motionGroups.find((group) => !group.toLowerCase().includes("idle"));
  }

  private findExpression(patterns: string[]): string | undefined {
    for (const pattern of patterns) {
      const found = this.expressionNames.find((name) => name.toLowerCase().includes(pattern));
      if (found) return found;
    }
    return undefined;
  }

  tap(): void {
    this.react("tapBody");
  }

  setExpression(name: string): void {
    clearTimeout(this.expressionRevertTimer);
    if (!this.model || !this.expressionNames.length) return;
    const lower = name.trim().toLowerCase();
    const aliases = Object.hasOwn(expressionAliases, lower) ? expressionAliases[lower] : [lower];
    const resolved = this.expressionNames.find((item) => item.toLowerCase() === lower)
      ?? (lower ? this.findExpression(aliases) : undefined);
    const manager = this.model.internalModel.motionManager.expressionManager;
    if (!manager) return;
    manager.reserveExpressionIndex = -1;
    if (resolved) {
      this.model.expression(resolved).catch(() => undefined);
    } else {
      manager.currentExpression = manager.defaultExpression;
      manager.resetExpression();
    }
  }

  getCapabilities() {
    return { motionGroups: [...this.motionGroups], expressionNames: [...this.expressionNames] };
  }

  playMotion(group: string, index?: number): void {
    if (!this.model || !this.motionGroups.length) return;
    const lower = group.trim().toLowerCase();
    const resolved = this.motionGroups.find((item) => item.toLowerCase() === lower)
      ?? this.motionGroups.find((item) => item.toLowerCase().includes(lower));
    if (resolved) {
      this.model.motion(resolved, index).catch(() => undefined);
    }
  }

  hitTest(clientX: number, clientY: number): boolean {
    const renderer = this.renderer;
    if (!renderer) return false;
    const rect = renderer.view.getBoundingClientRect();
    if (clientX < rect.left || clientX >= rect.right || clientY < rect.top || clientY >= rect.bottom) {
      return false;
    }
    const gl = renderer.gl;
    if (gl.isContextLost()) return false;
    const x = Math.floor((clientX - rect.left) * gl.drawingBufferWidth / rect.width);
    const y = Math.floor((clientY - rect.top) * gl.drawingBufferHeight / rect.height);
    // WebGL's framebuffer origin is at the bottom left.
    this.pixel.fill(0);
    gl.readPixels(x, gl.drawingBufferHeight - 1 - y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, this.pixel);
    return this.pixel[3] > 0;
  }

  dispose(): void {
    this.generation++;
    clearTimeout(this.expressionRevertTimer);
    this.impulse = null;
    this.motionGroups = [];
    this.expressionNames = [];
    this.observer?.disconnect();
    this.observer = null;
    if (this.model) {
      this.model.parent?.removeChild(this.model);
      this.model.destroy({ children: true, texture: true, baseTexture: true });
    }
    this.app?.destroy(true);
    this.app = null;
    this.renderer = null;
    this.model = null;
    this.visibleBounds = null;
    this.headBounds = null;
  }
}
