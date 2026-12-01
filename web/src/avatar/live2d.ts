import { convertFileSrc } from "@tauri-apps/api/core";
import type { Application, Rectangle, Renderer } from "pixi.js";
import type { Live2DModel } from "pixi-live2d-display/cubism4";
import type { AvatarController, AvatarFrameRates } from "./controller";

interface Live2dOptions {
  corePath: string;
  modelPath: string;
  scale?: number;
  frameRates: AvatarFrameRates;
  onError: (error: unknown) => void;
}

let loadedCore: { path: string; ready: Promise<void> } | undefined;

function assetUrl(path: string): string {
  const url = new URL(convertFileSrc(path.replaceAll("\\", "/")));
  // Relative references in model3.json need real URL directory separators.
  url.pathname = url.pathname.replace(/%2f/gi, "/");
  return url.href;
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
  private baseY = 0;
  private headBounds: DOMRectReadOnly | null = null;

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
      this.headBounds = new DOMRect(
        layout.tx + (artwork.x + artwork.width * 0.1) * layout.a,
        layout.ty + artwork.y * layout.d,
        artwork.width * 0.8 * layout.a,
        artwork.height * 0.28 * layout.d,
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
      // Cubism restores saved motion parameters each frame. Apply gaze during its focus pass.
      internal.updateFocus = () => {
        const blend = 1 - Math.exp(-app.ticker.deltaMS / 130);
        gazeX += (this.lookTarget.x - gazeX) * blend;
        gazeY += (this.lookTarget.y - gazeY) * blend;
        const core = internal.coreModel;
        core.addParameterValueById("ParamAngleX", gazeX * 30);
        core.addParameterValueById("ParamAngleY", gazeY * 30);
        core.addParameterValueById("ParamEyeBallX", gazeX);
        core.addParameterValueById("ParamEyeBallY", gazeY);
        core.addParameterValueById("ParamBodyAngleX", gazeX * 10);
      };
      internal.on("beforeModelUpdate", () => {
        internal.coreModel.setParameterValueById("ParamMouthOpenY", this.mouth);
      });
      app.stage.addChild(model);
      app.ticker.add(() => model.update(app.ticker.deltaMS));
      app.view.style.pointerEvents = "none";
      app.view.style.display = "block";
      container.append(app.view);

      const resize = () => {
        const { width, height } = container.getBoundingClientRect();
        if (width < 1 || height < 1) return;
        renderer.resolution = window.devicePixelRatio;
        renderer.resize(width, height);
        const scale = Math.min(width / internal.width, height / internal.height) * (this.options.scale ?? 1);
        model.scale.set(scale);
        this.baseY = height - internal.height * scale;
        model.position.set((width - internal.width * scale) / 2, this.baseY + height * this.offsetY);
      };
      this.observer = new ResizeObserver(resize);
      this.observer.observe(container);
      resize();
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
    if (this.model && this.renderer) {
      this.model.y = this.baseY + this.renderer.screen.height * offsetY;
    }
  }

  getHeadBounds(): DOMRectReadOnly | null {
    const { model, renderer, headBounds } = this;
    if (!model || !renderer || !headBounds) return null;
    const canvas = renderer.view.getBoundingClientRect();
    return new DOMRect(
      canvas.left + model.x + headBounds.x * model.scale.x,
      canvas.top + model.y + headBounds.y * model.scale.y,
      headBounds.width * model.scale.x,
      headBounds.height * model.scale.y,
    );
  }

  tap(): void {
    this.playMotion("TapBody");
  }

  setExpression(name: string): void {
    this.model?.expression(name).catch(this.options.onError);
  }

  playMotion(group: string, index?: number): void {
    this.model?.motion(group, index).catch(this.options.onError);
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
    this.headBounds = null;
  }
}
