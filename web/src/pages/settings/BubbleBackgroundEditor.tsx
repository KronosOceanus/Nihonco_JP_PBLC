import { convertFileSrc } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type PointerEvent } from "react";
import { commands, type BubbleConfig_Serialize, type CardBackgroundSlot_Serialize, type ManagedBubbleBackground } from "../../bindings";
import { errorMessage } from "../../errors";
import {
  backgroundSlots, cardBackdropVars, emptyBackgroundSlot, resolveBubbleThemeVars,
  type BackgroundMode, type BackgroundSettings, type BackgroundSlotKey,
} from "../../theme/bubbleTheme";
import { fieldStyle, primaryButton } from "./PathPicker";

const modes = { chat: "对话气泡", vocab: "单词卡", pattern: "句型卡" } satisfies Record<BackgroundMode, string>;
const frames = { bubble: "气泡横向 16:9", vocab: "单词卡 4:3", free: "自由铺满" };
type Frame = keyof typeof frames;
type Point = { x: number; y: number };
type Crop = Point & { width: number; height: number };
type Draft = {
  image: HTMLImageElement;
  key: BackgroundSlotKey;
  scrim: number;
  frame: Frame;
};
type EditorPatch = Partial<Omit<BackgroundSettings, BackgroundSlotKey>
  & Record<BackgroundSlotKey, Pick<CardBackgroundSlot_Serialize, "scrimOpacity">>>;

const maxBytes = 10 * 1024 * 1024;
const checkbox = "inline-flex w-fit justify-self-start cursor-pointer items-center gap-2";
const action = fieldStyle + " bg-white disabled:opacity-40";
const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));
const imageExtension = (name: string) => /\.(png|jpe?g|webp)$/i.test(name);

function selectCrop(image: HTMLImageElement, ratio: number, zoom: number, center: Point): Crop {
  const width = Math.min(image.naturalWidth, image.naturalHeight * ratio) / zoom;
  const height = width / ratio;
  return {
    x: clamp(center.x * image.naturalWidth - width / 2, 0, image.naturalWidth - width),
    y: clamp(center.y * image.naturalHeight - height / 2, 0, image.naturalHeight - height),
    width, height,
  };
}

function drawCrop(canvas: HTMLCanvasElement, image: HTMLImageElement, crop: Crop, longestEdge: number) {
  const scale = Math.min(1, longestEdge / Math.max(crop.width, crop.height));
  canvas.width = Math.max(1, Math.round(crop.width * scale));
  canvas.height = Math.max(1, Math.round(crop.height * scale));
  const context = canvas.getContext("2d");
  if (!context) throw new Error("无法创建图片画布");
  context.imageSmoothingQuality = "high";
  context.drawImage(image, crop.x, crop.y, crop.width, crop.height, 0, 0, canvas.width, canvas.height);
}

async function decodeFile(blob: Blob) {
  if (blob.size === 0 || blob.size > maxBytes) throw new Error("请选择 10 MB 以内的图片");
  const image = new Image();
  const url = URL.createObjectURL(blob);
  try {
    image.src = url;
    await image.decode();
    return image;
  } catch (failure) {
    URL.revokeObjectURL(url);
    throw failure;
  }
}

async function readAssetImage(path: string) {
  const chunks: Blob[] = [];
  let offset = 0;
  let total: number;
  do {
    // Tauri caps each asset-protocol range response at 1000 KiB.
    const response = await fetch(convertFileSrc(path), { headers: { Range: `bytes=${offset}-` } });
    if (!response.ok) throw new Error("无法读取图片");
    const range = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get("Content-Range") ?? "");
    if (!range || Number(range[1]) !== offset) throw new Error("无法读取完整图片");
    total = Number(range[3]);
    if (total > maxBytes) throw new Error("请选择 10 MB 以内的图片");
    const chunk = await response.blob();
    if (!chunk.size || offset + chunk.size !== Number(range[2]) + 1) throw new Error("图片读取中断");
    chunks.push(chunk);
    offset += chunk.size;
  } while (offset < total);
  return decodeFile(new Blob(chunks));
}

function CropDialog({ draft, bubble, disabled, onClose, onSave }: {
  draft: Draft;
  bubble: BubbleConfig_Serialize;
  disabled: boolean;
  onClose: () => void;
  onSave: (key: BackgroundSlotKey, slot: CardBackgroundSlot_Serialize, blur: number) => Promise<void>;
}) {
  const { image } = draft;
  const dialog = useRef<HTMLDialogElement>(null);
  const viewport = useRef<HTMLDivElement>(null);
  const sample = useRef<HTMLCanvasElement>(null);
  const drag = useRef<{ id: number; x: number; y: number; crop: Crop } | null>(null);
  const [frame, setFrame] = useState(draft.frame);
  const [zoom, setZoom] = useState(1);
  const [center, setCenter] = useState<Point>({ x: 0.5, y: 0.5 });
  const [scrim, setScrim] = useState(draft.scrim);
  const [blur, setBlur] = useState(bubble.frostedGlassBlurPx);
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState("");
  const [saved, setSaved] = useState<{ asset: ManagedBubbleBackground; crop: Crop }>();
  const ratio = frame === "bubble" ? 16 / 9 : frame === "vocab" ? 4 / 3 : image.naturalWidth / image.naturalHeight;
  const crop = selectCrop(image, ratio, zoom, center);
  const focusX = 100 * (crop.x + crop.width / 2) / image.naturalWidth;
  const focusY = 100 * (crop.y + crop.height / 2) / image.naturalHeight;
  const effectiveBlur = bubble.frostedGlassEnabled ? blur : 0;
  const locked = disabled || saving;

  useEffect(() => {
    const element = dialog.current;
    if (element && !element.open) element.showModal();
    return () => element?.close();
  }, []);
  useEffect(() => {
    const element = viewport.current;
    if (!element || locked) return;
    const wheel = (event: WheelEvent) => {
      event.preventDefault();
      setZoom((value) => clamp(value + (event.deltaY < 0 ? 0.1 : -0.1), 1, 4));
    };
    element.addEventListener("wheel", wheel, { passive: false });
    return () => element.removeEventListener("wheel", wheel);
  }, [locked]);
  useLayoutEffect(() => {
    if (sample.current) drawCrop(sample.current, image, crop, 720);
  }, [image, crop.x, crop.y, crop.width, crop.height]);

  function dragStart(event: PointerEvent<HTMLDivElement>) {
    if (event.button !== 0 || locked) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { id: event.pointerId, x: event.clientX, y: event.clientY, crop };
  }

  function dragMove(event: PointerEvent<HTMLDivElement>) {
    const start = drag.current;
    if (!start || start.id !== event.pointerId) return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const { width, height } = start.crop;
    const x = clamp(start.crop.x - (event.clientX - start.x) * width / bounds.width, 0, image.naturalWidth - width);
    const y = clamp(start.crop.y - (event.clientY - start.y) * height / bounds.height, 0, image.naturalHeight - height);
    setCenter({ x: (x + width / 2) / image.naturalWidth, y: (y + height / 2) / image.naturalHeight });
  }

  async function confirmCrop() {
    if (locked) return;
    setSaving(true);
    setFailure("");
    try {
      let asset = saved && saved.crop.x === crop.x && saved.crop.y === crop.y
        && saved.crop.width === crop.width && saved.crop.height === crop.height ? saved.asset : undefined;
      if (!asset) {
        const canvas = document.createElement("canvas");
        drawCrop(canvas, image, crop, 1600);
        const data = canvas.toDataURL("image/webp", 0.92);
        const ext = data.startsWith("data:image/webp;") ? "webp" : "png";
        asset = await commands.saveBubbleBackground(data.slice(data.indexOf(",") + 1), ext);
        setSaved({ asset, crop });
      }
      await onSave(draft.key, {
        imageId: asset.id,
        // The exported asset is already cropped to the framed region, so keep it centered.
        focusX: 50,
        focusY: 50,
        scrimOpacity: scrim,
      }, blur);
      onClose();
    } catch (error) {
      setFailure(errorMessage(error));
    } finally {
      setSaving(false);
    }
  }

  const imageStyle = {
    width: image.naturalWidth / crop.width * 100 + "%",
    height: image.naturalHeight / crop.height * 100 + "%",
    left: -crop.x / crop.width * 100 + "%",
    top: -crop.y / crop.height * 100 + "%",
  };

  return <dialog ref={dialog} className="fixed inset-0 m-auto max-h-[90dvh] w-[min(54rem,calc(100%-2rem))] overflow-auto rounded-2xl bg-white p-5 text-sm text-slate-900 shadow-2xl backdrop:bg-slate-950/50"
    aria-labelledby="bubble-crop-heading" onCancel={(event) => { event.preventDefault(); if (!locked) onClose(); }}>
    <h3 id="bubble-crop-heading" className="text-lg font-semibold">背景构图与预览</h3>
    <div className="mt-4 grid gap-5 md:grid-cols-2">
      <div className="grid min-w-0 content-start gap-3">
        <label className="grid gap-1">
          参考框
          <select className={fieldStyle} value={frame} disabled={locked} onChange={(event) => setFrame(event.target.value as Frame)}>
            {Object.entries(frames).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
          </select>
        </label>
        <div className="grid min-h-36 place-items-center rounded-xl bg-slate-100 p-2">
          <div ref={viewport} className="relative touch-none cursor-grab overflow-hidden rounded-sm outline-2 outline-teal-600 active:cursor-grabbing"
            style={{ aspectRatio: ratio, width: `min(100%, ${Math.min(800, 250 * ratio)}px)` }}
            onPointerDown={dragStart} onPointerMove={dragMove} onLostPointerCapture={() => { drag.current = null; }}>
            <img className="pointer-events-none absolute max-w-none select-none" draggable={false} alt="" src={image.src} style={imageStyle} />
            <div aria-hidden="true" className="pointer-events-none absolute inset-0 bg-[linear-gradient(to_right,transparent_33%,#fff8_33%,#fff8_33.5%,transparent_33.5%,transparent_66%,#fff8_66%,#fff8_66.5%,transparent_66.5%),linear-gradient(to_bottom,transparent_33%,#fff8_33%,#fff8_33.5%,transparent_33.5%,transparent_66%,#fff8_66%,#fff8_66.5%,transparent_66.5%)]" />
          </div>
        </div>
        <p className="text-slate-600">拖动框内图片调整位置，滚轮或滑块缩放。</p>
        <label className="grid gap-1">
          缩放 · {Math.round(zoom * 100)}%
          <input type="range" min={1} max={4} step={0.05} value={zoom} disabled={locked}
            onChange={(event) => setZoom(event.target.valueAsNumber)} />
        </label>
      </div>
      <div className="grid min-w-0 content-start gap-3">
        <div className="bubble-window min-h-36 justify-center rounded-xl" style={{
          ...resolveBubbleThemeVars(bubble),
          ...cardBackdropVars({ url: null, focusX, focusY, blurPx: effectiveBlur, glassEnabled: bubble.frostedGlassEnabled, scrimOpacity: scrim }),
          aspectRatio: clamp(ratio, 0.8, 2.8),
        } as CSSProperties}>
          <div className="bubble-bg-layer" aria-hidden="true"><canvas ref={sample} /></div>
          <div className="relative z-1 grid gap-2 p-4 text-center">
            <p className="text-lg font-semibold" lang="ja"><ruby>今日<rt>きょう</rt></ruby>も<ruby>一緒<rt>いっしょ</rt></ruby>に<ruby>日本語<rt>にほんご</rt></ruby>を<ruby>練習<rt>れんしゅう</rt></ruby>しよう。</p>
            <p className="text-[var(--bubble-muted)]">今天也一起练习日语吧。</p>
          </div>
        </div>
        <label className={`grid gap-1 ${bubble.frostedGlassEnabled ? "" : "text-slate-400"}`}>
          毛玻璃程度（0–20 px） · {blur} px
          <input type="range" min={0} max={20} value={blur} disabled={locked || !bubble.frostedGlassEnabled}
            onChange={(event) => setBlur(event.target.valueAsNumber)} />
        </label>
        <label className="grid gap-1">
          文字遮罩浓度 · {Math.round(scrim * 100)}%
          <input type="range" min={0} max={0.92} step={0.01} value={scrim} disabled={locked}
            onChange={(event) => setScrim(event.target.valueAsNumber)} />
        </label>
      </div>
    </div>
    {failure && <p role="alert" className="mt-3 text-red-800">{failure}</p>}
    <div className="mt-5 flex flex-wrap justify-end gap-2">
      <button type="button" className={action} disabled={locked} onClick={onClose}>取消</button>
      <button type="button" className={primaryButton} disabled={locked} onClick={() => void confirmCrop()}>
        {saving ? "正在保存…" : "确认并保存到资源库"}
      </button>
    </div>
  </dialog>;
}

export function BubbleBackgroundEditor({ bubble, active, hideRevision, disabled, assets, libraryFailure, onPreview, onBind }: {
  bubble: BubbleConfig_Serialize;
  active: boolean;
  hideRevision: number;
  disabled: boolean;
  assets: ManagedBubbleBackground[];
  libraryFailure: unknown;
  onPreview: (patch: EditorPatch) => void;
  onBind: (key: BackgroundSlotKey, slot: CardBackgroundSlot_Serialize, blurPx?: number) => Promise<void>;
}) {
  const [mode, setMode] = useState<BackgroundMode>("chat");
  const [draft, setDraft] = useState<Draft>();
  const [loading, setLoading] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [failure, setFailure] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);
  const dropZone = useRef<HTMLDivElement>(null);
  const importRevision = useRef(0);
  const key: BackgroundSlotKey = bubble.shareBackgroundImage ? "sharedBackground" : backgroundSlots[mode];
  const slot = bubble[key];
  const scrim = slot.scrimOpacity ?? emptyBackgroundSlot.scrimOpacity;
  const current = useRef({ active, disabled, draft, key, scrim, mode });
  current.current = { active, disabled, draft, key, scrim, mode };

  useEffect(() => {
    const close = () => {
      importRevision.current++;
      setLoading(false);
      setDraft(undefined);
      setDragging(false);
    };
    close();
    if (!active) return;
    const visibility = () => { if (document.hidden) close(); };
    document.addEventListener("visibilitychange", visibility);
    return () => {
      importRevision.current++;
      document.removeEventListener("visibilitychange", visibility);
    };
  }, [active, hideRevision]);

  useEffect(() => {
    if (draft) return () => URL.revokeObjectURL(draft.image.src);
  }, [draft]);

  async function openCrop(load: () => Promise<HTMLImageElement>) {
    const { active, disabled, draft, key, scrim, mode } = current.current;
    if (!active || disabled || draft) return;
    const request = ++importRevision.current;
    setLoading(true);
    setFailure("");
    try {
      const image = await load();
      if (request === importRevision.current) {
        setDraft({ image, key, scrim, frame: key === "sharedBackground" || mode === "chat" ? "bubble" : "vocab" });
      } else {
        URL.revokeObjectURL(image.src);
      }
    } catch (error) {
      if (request === importRevision.current) setFailure(errorMessage(error));
    } finally {
      if (request === importRevision.current) setLoading(false);
    }
  }
  const openCropRef = useRef(openCrop);
  openCropRef.current = openCrop;
  useEffect(() => {
    if (!active) return;
    let mounted = true;
    let imageDrag = false;
    const subscription = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (!mounted) return;
      if (payload.type === "enter") imageDrag = payload.paths.some(imageExtension);
      if (payload.type === "leave") {
        imageDrag = false;
        setDragging(false);
        return;
      }
      const { x, y } = payload.position;
      const target = document.elementFromPoint(x / window.devicePixelRatio, y / window.devicePixelRatio);
      const inside = dropZone.current?.contains(target) ?? false;
      setDragging(payload.type !== "drop" && imageDrag && inside);
      if (payload.type === "drop" && inside) {
        const path = payload.paths.find(imageExtension);
        if (path) void openCropRef.current(() => readAssetImage(path));
        else setFailure("请拖入 PNG、JPG 或 WebP 图片");
      }
    });
    void subscription.catch(() => undefined);
    return () => {
      mounted = false;
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, [active]);

  function openFile(file: File | undefined) {
    if (!file) return;
    if (!imageExtension(file.name)) { setFailure("请选择 PNG、JPG 或 WebP 图片"); return; }
    void openCrop(() => decodeFile(file));
  }

  async function bind(slot: CardBackgroundSlot_Serialize) {
    setFailure("");
    try {
      await onBind(key, slot);
    } catch (error) {
      setFailure(errorMessage(error));
    }
  }

  const locked = disabled || loading || !!draft;
  return <div id="pet-ui-backgrounds" className="scroll-mt-20 grid gap-3 rounded-lg border border-slate-200 p-3 sm:col-span-2">
    <h3 className="font-semibold">自定义背景与毛玻璃</h3>
    <label className={checkbox}>
      <input type="checkbox" checked={bubble.frostedGlassEnabled} disabled={disabled}
        onChange={(event) => onPreview({ frostedGlassEnabled: event.target.checked })} />
      开启窗口内毛玻璃效果
    </label>
    <label className={`grid gap-1 ${bubble.frostedGlassEnabled ? "" : "text-slate-400"}`}>
      毛玻璃程度（0–20 px） · {bubble.frostedGlassBlurPx} px
      <input type="range" min={0} max={20} value={bubble.frostedGlassBlurPx} disabled={disabled || !bubble.frostedGlassEnabled}
        onChange={(event) => onPreview({ frostedGlassBlurPx: event.target.valueAsNumber })} />
    </label>
    <div className="grid gap-1">
      <label className={checkbox}>
        <input type="checkbox" checked={bubble.systemAcrylicEnabled} disabled={disabled}
          onChange={(event) => onPreview({ systemAcrylicEnabled: event.target.checked })} />
        独立气泡启用系统级桌面毛玻璃（Windows Acrylic，实验）
      </label>
      <p className="text-slate-600">保存后可模糊桌面壁纸和底层窗口。模糊半径由系统决定，若 Windows 10 拖窗卡顿可关闭。</p>
    </div>
    <label className={checkbox}>
      <input type="checkbox" checked={bubble.shareBackgroundImage} disabled={disabled}
        onChange={(event) => onPreview({ shareBackgroundImage: event.target.checked })} />
      对话气泡、单词卡、句型卡共用一张背景图
    </label>
    {!bubble.shareBackgroundImage && <div className="flex flex-wrap gap-x-4 gap-y-2" role="radiogroup" aria-label="背景槽位">
      {(Object.keys(modes) as BackgroundMode[]).map((item) => <label key={item} className={checkbox}>
        <input type="radio" name="background-slot" checked={mode === item} disabled={locked} onChange={() => setMode(item)} />
        {modes[item]}
      </label>)}
    </div>}
    <div ref={dropZone} className={`flex flex-wrap items-center gap-3 rounded-lg border border-dashed p-3 ${dragging ? "border-teal-600 bg-teal-50" : "border-slate-300"}`}
      onDragOver={(event) => { event.preventDefault(); if (!locked) setDragging(true); }}
      onDragLeave={(event) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDragging(false);
      }}
      onDrop={(event) => { event.preventDefault(); setDragging(false); if (!locked) openFile(event.dataTransfer.files[0]); }}>
      <button type="button" className={action} disabled={locked} onClick={() => fileInput.current?.click()}>浏览选择图片…</button>
      <input ref={fileInput} type="file" hidden accept=".png,.jpg,.jpeg,.webp" onChange={(event) => {
        openFile(event.target.files?.[0]);
        event.target.value = "";
      }} />
      <span className="text-slate-600">{loading ? "正在读取图片…" : "也可拖入 PNG、JPG 或 WebP（最多 10 MB）"}</span>
    </div>
    <label className="grid gap-1">
      文字遮罩浓度（0%–92%） · {Math.round(scrim * 100)}%
      <input type="range" min={0} max={0.92} step={0.01} value={scrim} disabled={locked}
        onChange={(event) => onPreview({ [key]: { scrimOpacity: event.target.valueAsNumber } })} />
    </label>
    {slot.imageId && <button type="button" className={action + " w-fit"} disabled={locked}
      onClick={() => void bind({ ...slot, imageId: null })}>移除当前背景图</button>}
    <h4 className="font-medium">已保存的背景库</h4>
    {libraryFailure ? <p role="alert" className="text-red-800">{errorMessage(libraryFailure)}</p>
      : !assets.length && <p className="text-slate-600">还没有背景图。</p>}
    <ul className="flex flex-wrap gap-3">
      {assets.map((asset, index) => <li key={asset.id} className="grid w-28 gap-1">
        <button type="button" disabled={locked} className="overflow-hidden rounded border border-slate-200 focus-visible:outline-2"
          aria-label={`重新构图 · 背景 ${index + 1}`} onClick={() => void openCrop(() => readAssetImage(asset.path))}>
          <img alt="" loading="lazy" className="aspect-video w-full object-cover" src={convertFileSrc(asset.path)} />
        </button>
        <button type="button" className={action} disabled={locked || slot.imageId === asset.id}
          aria-label={`选用背景 ${index + 1}`} onClick={() => void bind({ ...slot, imageId: asset.id, focusX: 50, focusY: 50 })}>
          {slot.imageId === asset.id ? "当前背景" : "直接选用"}
        </button>
      </li>)}
    </ul>
    {failure && <p role="alert" className="text-red-800">{failure}</p>}
    {active && draft && <CropDialog draft={draft} bubble={bubble} disabled={disabled} onClose={() => setDraft(undefined)} onSave={onBind} />}
  </div>;
}
