import { convertFileSrc } from "@tauri-apps/api/core";
import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type ReactNode,
} from "react";
import {
  commands,
  type AppConfig_Serialize,
  type AssetManifestItem,
  type AssetPathsDto_Serialize,
  type DroppedImportReport_Serialize,
  type JpDictionaryEngine,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { useBubbleBackgroundLibrary } from "../../theme/bubbleTheme";
import { fieldStyle, primaryButton } from "./PathPicker";
import { ResourceAssetRow, ghostButton } from "./ResourceAssetRow";
import {
  ANCHOR_ANCESTORS,
  ASSET_META,
  backgroundUsageLabels,
  computeReadinessChecklist,
  formatApproxSize,
  formatMiddleEllipsis,
  resolveVoicevoxAssetId,
  resolveWhisperAssetId,
  type ResourceRouteKey,
} from "./resourceCatalog";
import { revealTarget, useSettingsNav } from "./settingsNav";
import type { VoiceAssets } from "./VoiceAssets";

const profileLabels = { cloud: "纯云端", lightweight: "轻量版", heavy: "重量版" } as const;

function Chevron({ open }: { open: boolean }) {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={`shrink-0 text-slate-500 transition-transform duration-150 ${open ? "rotate-90" : ""}`}
    >
      <path d="M6 3.5 10.5 8 6 12.5" />
    </svg>
  );
}

function RouteGroup({
  title,
  badge,
  subtitle,
  summary,
  summaryTone = "neutral",
  headerRight,
  open,
  onToggle,
  nested,
  children,
}: {
  title: string;
  badge?: string;
  subtitle?: string;
  summary?: string;
  summaryTone?: "neutral" | "amber" | "teal";
  headerRight?: ReactNode;
  open: boolean;
  onToggle: () => void;
  nested?: boolean;
  children: ReactNode;
}) {
  const summaryColor =
    summaryTone === "amber"
      ? "text-amber-700"
      : summaryTone === "teal"
        ? "text-teal-800"
        : "text-slate-500";

  return (
    <div
      className={
        nested
          ? "mt-2 rounded-lg border border-slate-200/80 bg-slate-50/60 px-3 py-2"
          : "rounded-xl border border-slate-200 bg-white px-4 py-3"
      }
    >
      <div className="grid grid-cols-[auto_1fr_auto] items-center gap-x-2.5 gap-y-1">
        <button
          type="button"
          aria-expanded={open}
          onClick={onToggle}
          className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-1.5 rounded py-0.5 text-left font-medium text-slate-900 hover:text-teal-800"
        >
          <Chevron open={open} />
          <span>{title}</span>
        </button>
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-xs">
          {badge && (
            <span className="rounded-full bg-teal-50 px-2 py-0.5 font-medium text-teal-800">
              {badge}
            </span>
          )}
          {subtitle && <span className="truncate text-slate-500">{subtitle}</span>}
        </div>
        <div className="flex shrink-0 items-center gap-2 text-xs">
          {summary && <span className={`tabular-nums ${summaryColor}`}>{summary}</span>}
          {headerRight}
        </div>
      </div>
      <div hidden={!open} className={nested ? "mt-2 border-t border-slate-200/70 pt-2" : "mt-2.5 border-t border-slate-100 pt-1"}>
        {children}
      </div>
    </div>
  );
}

function summarizeRoute(
  items: readonly AssetManifestItem[],
  resources: VoiceAssets,
  active: boolean,
  emptyLabel = "未安装",
): { text: string; tone: "neutral" | "amber" | "teal" } {
  const downloading = items.filter((item) => resources.downloads[item.id]?.running).length;
  if (downloading > 0) return { text: `下载中 ${downloading} 项`, tone: "teal" };
  const broken = items.filter((item) => item.status === "error").length;
  if (broken > 0) return { text: `有 ${broken} 项需处理`, tone: "amber" };
  const installed = items.filter((item) => item.status === "installed");
  if (installed.length === 0) return { text: emptyLabel, tone: "neutral" };
  const bytes = installed.reduce((sum, item) => sum + (item.sizeBytes ?? 0), 0);
  if (!active) {
    return { text: `已装 ${installed.length} 项 · ${formatApproxSize(bytes).replace(/^约\s*/, "")} · 未在使用`, tone: "neutral" };
  }
  return { text: `已装 ${installed.length}/${items.length}`, tone: "neutral" };
}

function DictionaryEngineCard({
  item,
  engine,
  selected,
  switching,
  fallbackNote,
  metrics,
  resources,
  onSelect,
  onDeleted,
  onOpenDirectory,
  onRevealAnchor,
  onNetworkError,
}: {
  item?: AssetManifestItem;
  engine: JpDictionaryEngine;
  selected: boolean;
  switching: boolean;
  fallbackNote?: string;
  metrics: readonly string[];
  resources: VoiceAssets;
  onSelect: () => void;
  onDeleted: (config: AppConfig_Serialize) => void;
  onOpenDirectory: (subdir: string | null) => Promise<void>;
  onRevealAnchor: (targetId: string) => void;
  onNetworkError: () => void;
}) {
  const meta = item ? ASSET_META[item.id] : undefined;
  return (
    <div
      className={`flex flex-col justify-between rounded-xl border p-3.5 transition-colors ${
        selected ? "border-teal-800/40 bg-teal-50/40" : "border-slate-200 bg-white"
      }`}
    >
      <div className="space-y-1.5">
        <div className="flex items-center gap-2">
          <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2 font-medium text-slate-900">
            <input
              type="radio"
              name="jp-dictionary-engine"
              value={engine}
              checked={selected}
              disabled={switching}
              onChange={onSelect}
            />
            <span>{meta?.shortName ?? (engine === "ipadic" ? "轻量 IPADIC" : "现代 SudachiDict Core")}</span>
          </label>
          {engine === "ipadic" && (
            <span className="rounded bg-teal-50 px-1.5 py-0.5 text-[11px] font-medium text-teal-800">默认</span>
          )}
        </div>
        <div className="space-y-0.5 pl-6 text-xs text-slate-600">
          {metrics.map((line) => <p key={line}>{line}</p>)}
        </div>
      </div>

      <div className="mt-3 border-t border-slate-200/70 pt-1">
        {item ? (
          <ul className="list-none">
            <ResourceAssetRow
              item={item}
              resources={resources}
              inUse={selected && item.status === "installed"}
              compact
              onDeleted={onDeleted}
              onOpenDirectory={onOpenDirectory}
              onRevealAnchor={onRevealAnchor}
              onNetworkError={onNetworkError}
            />
          </ul>
        ) : (
          <p className="py-1.5 text-xs text-slate-500">正在读取词典信息…</p>
        )}
        {fallbackNote && (
          <p className="mt-1 rounded-md bg-amber-50 px-2 py-1 text-xs text-amber-800" role="status">
            {fallbackNote}
          </p>
        )}
      </div>
    </div>
  );
}

function BackgroundLibraryCard({
  config,
  onDeleted,
  onAddBackground,
}: {
  config?: AppConfig_Serialize | null;
  onDeleted: (config: AppConfig_Serialize) => void;
  onAddBackground: () => void;
}) {
  const { assets, failure, refresh } = useBubbleBackgroundLibrary();
  const [confirmId, setConfirmId] = useState<string>();
  const [deleting, setDeleting] = useState<string>();
  const [showAll, setShowAll] = useState(false);
  const [status, setStatus] = useState("");

  async function remove(id: string) {
    setDeleting(id);
    setStatus("");
    try {
      onDeleted(await commands.deleteBubbleBackground(id));
      await refresh();
      setConfirmId(undefined);
      setStatus("已删除背景图并恢复相关位置为默认背景。");
    } catch (error) {
      setStatus(errorMessage(error));
    } finally {
      setDeleting(undefined);
    }
  }

  const visible = showAll ? assets : assets.slice(0, 8);
  const hiddenCount = Math.max(0, assets.length - visible.length);

  return (
    <section
      id="resources-bubble-backgrounds"
      tabIndex={-1}
      aria-labelledby="resources-bubble-backgrounds-heading"
      className="flex scroll-mt-6 flex-col justify-between rounded-xl border border-slate-200 bg-white p-4 text-sm outline-none"
    >
      <div className="space-y-3">
        <div className="flex items-center justify-between gap-2">
          <h4 id="resources-bubble-backgrounds-heading" className="font-semibold text-slate-900">
            气泡与学习卡背景{assets.length > 0 ? ` · ${assets.length} 张` : ""}
          </h4>
          <button type="button" className="cursor-pointer text-xs font-medium text-teal-800 hover:underline"
            onClick={onAddBackground}>去外观与交互添加 →</button>
        </div>
        {failure ? (
          <p role="alert" className="text-xs text-red-800">{errorMessage(failure)}</p>
        ) : assets.length === 0 ? (
          <p className="text-xs leading-relaxed text-slate-600">
            还没有自定义背景。在「外观与交互」裁切的图片会托管保存在这里，删除电脑上的原图也不受影响。
          </p>
        ) : (
          <ul className="grid grid-cols-3 gap-2 sm:grid-cols-4">
            {visible.map((asset, index) => {
              const bound = backgroundUsageLabels(config?.petUi.bubble, asset.id);
              const confirming = confirmId === asset.id;
              return (
                <li key={asset.id} className="group relative aspect-video overflow-hidden rounded-lg border border-slate-200 bg-slate-100">
                  <img
                    alt={`背景 ${index + 1}`}
                    loading="lazy"
                    className="h-full w-full object-cover"
                    src={convertFileSrc(asset.path)}
                  />
                  {bound.length > 0 && !confirming && (
                    <div className="pointer-events-none absolute left-1 top-1 flex flex-wrap gap-0.5">
                      {bound.map((label) => (
                        <span key={label} className="rounded bg-slate-900/75 px-1.5 py-0.5 text-[10px] font-medium text-white">
                          {label}
                        </span>
                      ))}
                    </div>
                  )}
                  {!confirming && (
                    <>
                      <div className="pointer-events-none absolute inset-x-0 bottom-0 bg-gradient-to-t from-slate-950/70 to-transparent px-1.5 pb-1 pt-3 text-[10px] tabular-nums text-white opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100">
                        {(asset.sizeBytes / 1024).toLocaleString("zh-CN", { maximumFractionDigits: 0 })} KB
                      </div>
                      <button
                        type="button"
                        aria-label={`删除背景 ${index + 1}`}
                        disabled={deleting !== undefined}
                        onClick={() => setConfirmId(asset.id)}
                        className="absolute right-1 top-1 inline-flex h-6 w-6 cursor-pointer items-center justify-center rounded bg-slate-900/75 text-xs text-white opacity-0 transition-opacity hover:bg-red-700 focus-visible:opacity-100 group-hover:opacity-100"
                      >
                        ×
                      </button>
                    </>
                  )}
                  {confirming && (
                    <div className="absolute inset-0 flex flex-col items-center justify-center gap-1 bg-slate-950/85 p-1.5 text-center text-[11px] text-white">
                      <p className="font-medium">删除背景？</p>
                      {bound.length > 0 && (
                        <p className="line-clamp-2 text-[10px] text-amber-200">
                          正在用于：{bound.join("、")}
                        </p>
                      )}
                      <div className="flex items-center gap-2 pt-0.5">
                        <button type="button" disabled={deleting === asset.id}
                          className="cursor-pointer font-semibold text-red-300 hover:text-red-200"
                          onClick={() => void remove(asset.id)}>
                          {deleting === asset.id ? "删除中" : "删除"}
                        </button>
                        <button type="button" disabled={deleting === asset.id}
                          className="cursor-pointer text-slate-300 hover:text-white"
                          onClick={() => setConfirmId(undefined)}>
                          取消
                        </button>
                      </div>
                    </div>
                  )}
                </li>
              );
            })}
            <li>
              <button
                type="button"
                onClick={onAddBackground}
                className="flex aspect-video w-full cursor-pointer flex-col items-center justify-center rounded-lg border border-dashed border-slate-300 text-xs text-slate-500 hover:border-teal-600 hover:bg-teal-50/40 hover:text-teal-800"
              >
                + 添加
              </button>
            </li>
          </ul>
        )}
        {hiddenCount > 0 && (
          <button type="button" className="cursor-pointer text-xs font-medium text-teal-800 hover:underline"
            onClick={() => setShowAll(true)}>
            显示全部 {assets.length} 张
          </button>
        )}
        {status && <p role="status" className="text-xs text-slate-700">{status}</p>}
      </div>
    </section>
  );
}

export function ResourceCenter({
  config,
  resources,
  dragging,
  dropBusy,
  dropReport,
  aivis,
  httpProxy,
  setHttpProxy,
  githubProxyPrefix,
  setGithubProxyPrefix,
  onAssetDeleted,
  onNetworkSaved,
  onImportPaths,
  onClearDropReport,
  onOpenOnboarding,
}: {
  config?: AppConfig_Serialize | null;
  resources: VoiceAssets;
  dragging?: boolean;
  dropBusy?: boolean;
  dropReport?: DroppedImportReport_Serialize | null;
  aivis?: ReactNode;
  httpProxy: string;
  setHttpProxy: (value: string) => void;
  githubProxyPrefix: string;
  setGithubProxyPrefix: (value: string) => void;
  onAssetDeleted: (config: AppConfig_Serialize) => void;
  onNetworkSaved: (config: AppConfig_Serialize) => void;
  onImportPaths: (paths: string[], installBundledCore: boolean) => Promise<void>;
  onClearDropReport: () => void;
  onOpenOnboarding: () => void;
}) {
  const navigate = useSettingsNav();
  const [paths, setPaths] = useState<AssetPathsDto_Serialize>();
  const [pathsError, setPathsError] = useState("");
  const [openError, setOpenError] = useState("");
  const [copyRootDone, setCopyRootDone] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [scanFeedback, setScanFeedback] = useState("");
  const [dictionaryStatus, setDictionaryStatus] = useState("");
  const [switchingDictionary, setSwitchingDictionary] = useState(false);
  const [aivisLinkError, setAivisLinkError] = useState("");

  // Network inline editor state
  const savedNetwork = config?.network;
  const [useBuiltinMirrors, setUseBuiltinMirrors] = useState(savedNetwork?.useBuiltinGithubMirrors ?? true);
  const [networkSaving, setNetworkSaving] = useState(false);
  const [networkNotice, setNetworkNotice] = useState("");
  const [networkError, setNetworkError] = useState("");
  const [networkAttention, setNetworkAttention] = useState(false);
  const autoExpandedNetworkRef = useRef(false);

  // Batch checklist fill queue
  const [batchRunning, setBatchRunning] = useState(false);
  const [batchLabel, setBatchLabel] = useState("");
  const batchCancelRef = useRef(false);
  const [checklistExpanded, setChecklistExpanded] = useState(false);
  const [reportCollapsed, setReportCollapsed] = useState(false);

  // Manual route open/close overrides (persisted for this session)
  const [openOverrides, setOpenOverrides] = useState<Partial<Record<ResourceRouteKey, boolean>>>({});

  useEffect(() => {
    if (savedNetwork) setUseBuiltinMirrors(savedNetwork.useBuiltinGithubMirrors ?? true);
  }, [savedNetwork]);

  const loadPaths = useCallback(async () => {
    try {
      setPaths(await commands.getAssetPaths());
      setPathsError("");
    } catch (failure) {
      setPathsError(errorMessage(failure));
    }
  }, []);

  useEffect(() => { void loadPaths(); }, [loadPaths]);

  // Auto-collapse drop report after 8s if everything succeeded
  useEffect(() => {
    setReportCollapsed(false);
    if (!dropReport || dropReport.failedCount > 0 || dropReport.skippedCount > 0) return;
    const timer = window.setTimeout(() => setReportCollapsed(true), 8000);
    return () => window.clearTimeout(timer);
  }, [dropReport]);

  const byId = useMemo(() => new Map(resources.assets.map((item) => [item.id, item])), [resources.assets]);
  const dictEngine: JpDictionaryEngine = config?.petUi.jpDictionaryEngine ?? "ipadic";

  // Default open state driven by AppConfig
  const isAivisConfigured = useMemo(() => {
    if (!config || config.tts.mode !== "externalHttp") return false;
    const aivisUrl = `http://127.0.0.1:${config.tts.aivis.port}`;
    const ext = (config.tts.externalUrl ?? "").trim().replace(/\/$/, "").replace("://localhost:", "://127.0.0.1:");
    return Boolean(config.tts.aivis.engineDir?.trim()) || ext === aivisUrl || config.onboarding.selectedProfile === "heavy";
  }, [config]);

  const defaultOpen = useMemo<Record<ResourceRouteKey, boolean>>(() => {
    const fp32 = byId.get("reazonspeech-ja-fp32");
    const cuda = byId.get("aivis-cuda128-pack");
    return {
      network: false,
      "asr-reazon": config?.asr.providerMode === "reazonSpeechLocal",
      "asr-reazon-fp32": config?.asr.reazonVariant === "fp32" || fp32?.status === "installed",
      "asr-whisper": config?.asr.providerMode === "localWhisper",
      "asr-wake": Boolean(config?.wakeWord.enabled),
      "tts-voicevox": config?.tts.mode === "voicevoxBuiltin",
      "tts-aivis": isAivisConfigured,
      "tts-cuda": cuda?.status === "installed" || Boolean(resources.downloads["aivis-cuda128-pack"]?.running),
    };
  }, [config, byId, isAivisConfigured, resources.downloads]);

  const isOpen = (key: ResourceRouteKey) => openOverrides[key] ?? defaultOpen[key];
  const toggleRoute = (key: ResourceRouteKey) =>
    setOpenOverrides((prev) => ({ ...prev, [key]: !(prev[key] ?? defaultOpen[key]) }));

  const expandAncestorsFor = useCallback((targetId: string) => {
    const ancestors = ANCHOR_ANCESTORS[targetId];
    if (!ancestors?.length) return;
    setOpenOverrides((prev) => {
      const next = { ...prev };
      for (const key of ancestors) next[key] = true;
      return next;
    });
  }, []);

  // Listen for cross-page SettingsPage navigate() requests so collapsed routes open before revealTarget()
  useEffect(() => {
    const handler = (event: Event) => {
      const targetId = (event as CustomEvent<string>).detail;
      if (typeof targetId === "string") expandAncestorsFor(targetId);
    };
    window.addEventListener("nihonco-reveal-resource", handler);
    return () => window.removeEventListener("nihonco-reveal-resource", handler);
  }, [expandAncestorsFor]);

  const revealAnchor = useCallback((targetId: string) => {
    expandAncestorsFor(targetId);
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        const el = document.getElementById(targetId);
        if (el) revealTarget(el);
      });
    });
  }, [expandAncestorsFor]);

  const handleNetworkError = useCallback(() => {
    setNetworkAttention(true);
    if (!autoExpandedNetworkRef.current) {
      autoExpandedNetworkRef.current = true;
      setOpenOverrides((prev) => ({ ...prev, network: true }));
    }
  }, []);

  async function rescan() {
    if (scanning) return;
    setScanning(true);
    setScanFeedback("");
    const started = Date.now();
    const before = resources.assets.map((a) => `${a.id}:${a.status}`).join(",");
    try {
      await Promise.all([resources.refresh(), loadPaths()]);
      const elapsed = Date.now() - started;
      if (elapsed < 400) await new Promise((r) => window.setTimeout(r, 400 - elapsed));
      const latest = await commands.listAssetManifest();
      const after = latest.map((a) => `${a.id}:${a.status}`).join(",");
      setScanFeedback(before === after ? "已刷新 · 无变化" : "已刷新 · 状态已更新");
      window.setTimeout(() => setScanFeedback(""), 3000);
    } finally {
      setScanning(false);
    }
  }

  async function openDirectory(subdir: string | null) {
    setOpenError("");
    try {
      await commands.openModelsDir(subdir);
    } catch (failure) {
      setOpenError(errorMessage(failure));
    }
  }

  async function copyRootPath() {
    if (!paths?.modelsDir) return;
    try {
      await navigator.clipboard.writeText(paths.modelsDir);
      setCopyRootDone(true);
      window.setTimeout(() => setCopyRootDone(false), 1500);
    } catch (failure) {
      setOpenError(`复制失败 · ${errorMessage(failure)}`);
    }
  }

  async function pickImportFiles() {
    if (dropBusy) return;
    try {
      const selected = await openFileDialog({
        title: "选择要导入的模型或资源文件",
        multiple: true,
        filters: [{ name: "模型与压缩包", extensions: ["bin", "vvm", "zip", "gz"] }],
      });
      if (!selected) return;
      const list = Array.isArray(selected) ? selected : [selected];
      if (list.length > 0) await onImportPaths(list, true);
    } catch (failure) {
      setOpenError(errorMessage(failure));
    }
  }

  const validateOptionalUrl = (raw: string) => {
    const trimmed = raw.trim();
    if (!trimmed) return true;
    try {
      const url = new URL(trimmed);
      return url.protocol === "http:" || url.protocol === "https:" || url.protocol === "socks5:" || url.protocol === "socks5h:";
    } catch {
      return false;
    }
  };
  const proxyValid = validateOptionalUrl(httpProxy);
  const mirrorValid = validateOptionalUrl(githubProxyPrefix);
  const networkDirty = Boolean(savedNetwork) && (
    (httpProxy.trim() || null) !== (savedNetwork?.httpProxy ?? null)
    || (githubProxyPrefix.trim() || null) !== (savedNetwork?.githubProxyPrefix ?? null)
    || useBuiltinMirrors !== (savedNetwork?.useBuiltinGithubMirrors ?? true)
  );

  async function saveNetwork(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (networkSaving || !proxyValid || !mirrorValid) return;
    setNetworkSaving(true);
    setNetworkError("");
    setNetworkNotice("");
    try {
      const updated = await commands.saveNetworkSettings(
        httpProxy.trim() || null,
        githubProxyPrefix.trim() || null,
        useBuiltinMirrors,
      );
      onNetworkSaved(updated);
      setNetworkAttention(false);
      setNetworkNotice("已保存");
      window.setTimeout(() => setNetworkNotice(""), 2000);
    } catch (failure) {
      setNetworkError(errorMessage(failure));
    } finally {
      setNetworkSaving(false);
    }
  }

  async function selectDictionary(engine: JpDictionaryEngine) {
    if (switchingDictionary || engine === dictEngine) return;
    setSwitchingDictionary(true);
    setDictionaryStatus("");
    try {
      const updated = await commands.setJpDictionaryEngine(engine);
      onAssetDeleted(updated);
      await resources.refresh();
      const target = byId.get(engine === "sudachiCore" ? "sudachidict-core" : "lindera-ipadic");
      if (target?.status === "installed") {
        setDictionaryStatus(engine === "sudachiCore" ? "已启用 SudachiDict Core。" : "已启用轻量 IPADIC。");
        window.setTimeout(() => setDictionaryStatus(""), 3000);
      }
    } catch (failure) {
      setDictionaryStatus(`切换词典失败 · ${errorMessage(failure)}`);
    } finally {
      setSwitchingDictionary(false);
    }
  }

  // Sequential download helper: if a sherpa-dependent asset is started while sherpa is missing, pull sherpa first.
  const downloadWithSherpaCheck = useCallback(async (item: AssetManifestItem, termsAccepted: boolean) => {
    const needsSherpa = item.kind === "reazonSpeechModel" || item.kind === "reazonPunctModel" || item.kind === "kwsModel";
    const sherpa = byId.get("sherpa-onnx-win-x64");
    if (needsSherpa && sherpa && sherpa.status !== "installed" && !resources.downloads[sherpa.id]?.running) {
      await resources.download(sherpa, false);
    }
    await resources.download(item, termsAccepted);
  }, [byId, resources]);

  const checklist = useMemo(
    () => computeReadinessChecklist(config ?? undefined, resources.assets),
    [config, resources.assets],
  );

  async function fillMissingAuto() {
    if (batchRunning || checklist.missingAuto.length === 0) return;
    setBatchRunning(true);
    batchCancelRef.current = false;
    try {
      for (const entry of checklist.missingAuto) {
        if (batchCancelRef.current) break;
        const asset = byId.get(entry.id);
        if (!asset || asset.status === "installed") continue;
        setBatchLabel(entry.label);
        await resources.download(asset, false);
      }
    } finally {
      setBatchRunning(false);
      setBatchLabel("");
      batchCancelRef.current = false;
    }
  }

  async function cancelBatch() {
    batchCancelRef.current = true;
    for (const entry of checklist.missingAuto) {
      if (resources.downloads[entry.id]?.running) {
        await commands.cancelAssetDownload(entry.id).catch(() => undefined);
      }
    }
  }

  // Group asset slices
  const installedTotalBytes = useMemo(
    () => resources.assets.filter((a) => a.status === "installed").reduce((sum, a) => sum + (a.sizeBytes ?? 0), 0),
    [resources.assets],
  );

  const sherpaItem = byId.get("sherpa-onnx-win-x64");
  const reazonPrimary = ["sherpa-onnx-win-x64", "reazonspeech-ja-int8", "silero-vad", "reazon-punct-ja"]
    .map((id) => byId.get(id)).filter((x): x is AssetManifestItem => Boolean(x));
  const reazonFp32 = byId.get("reazonspeech-ja-fp32");
  const reazonAll = reazonFp32 ? [...reazonPrimary, reazonFp32] : reazonPrimary;
  const whisperItems = ["whisper-ggml-small-q5_1", "whisper-ggml-large-v3-turbo-q5_0"]
    .map((id) => byId.get(id)).filter((x): x is AssetManifestItem => Boolean(x));
  const wakeItems = ["kws-ja-phoneme", "kws-zh-pinyin"]
    .map((id) => byId.get(id)).filter((x): x is AssetManifestItem => Boolean(x));
  const openJtalkItem = byId.get("open-jtalk-dict");
  const vvmItems = resources.assets.filter((a) => a.kind === "voicevoxVvm");
  const voicevoxAll = openJtalkItem ? [openJtalkItem, ...vvmItems] : vvmItems;
  const cudaItem = byId.get("aivis-cuda128-pack");
  const ipadicItem = byId.get("lindera-ipadic");
  const sudachiItem = byId.get("sudachidict-core");

  const activeWhisperId = config?.asr.providerMode === "localWhisper" ? resolveWhisperAssetId(config.asr.modelId) : null;
  const activeVvmId = config?.tts.mode === "voicevoxBuiltin" ? resolveVoicevoxAssetId(config.tts.vvmFile) : null;

  const isInUse = (id: string): boolean => {
    if (!config) return false;
    if (id === "sherpa-onnx-win-x64") return config.asr.providerMode === "reazonSpeechLocal" || config.wakeWord.enabled;
    if (id === "reazonspeech-ja-int8") return config.asr.providerMode === "reazonSpeechLocal" && config.asr.reazonVariant === "int8";
    if (id === "reazonspeech-ja-fp32") return config.asr.providerMode === "reazonSpeechLocal" && config.asr.reazonVariant === "fp32";
    if (id === "reazon-punct-ja") return config.asr.providerMode === "reazonSpeechLocal" && config.asr.reazonPauseComma;
    if (id === "silero-vad") return config.asr.providerMode === "reazonSpeechLocal" && config.asr.reazonVadEnabled;
    if (id === "kws-ja-phoneme") return config.wakeWord.enabled && config.wakeWord.jaEnabled;
    if (id === "kws-zh-pinyin") return config.wakeWord.enabled && config.wakeWord.zhEnabled;
    if (id === activeWhisperId) return true;
    if (id === "open-jtalk-dict") return config.tts.mode === "voicevoxBuiltin";
    if (id === activeVvmId) return true;
    if (id === "aivis-cuda128-pack") return isAivisConfigured && config.tts.aivis.preferCuda;
    return false;
  };

  const networkSummary = [
    savedNetwork?.httpProxy ? `代理 ${savedNetwork.httpProxy.replace(/^https?:\/\//, "")}` : "直连",
    savedNetwork?.githubProxyPrefix
      ? (savedNetwork.useBuiltinGithubMirrors ? "GitHub 加速：自定义前缀 → 内置镜像" : "GitHub 加速：自定义前缀")
      : (savedNetwork?.useBuiltinGithubMirrors ?? true)
        ? "GitHub 加速：内置镜像"
        : "未启用加速",
  ].join(" · ");

  const asrCurrentLabel = !config
    ? ""
    : config.asr.providerMode === "cloudAi"
      ? "当前：云端识别"
      : config.asr.providerMode === "localWhisper"
        ? "当前：本地 Whisper"
        : `当前：本地 ReazonSpeech ${config.asr.reazonVariant === "fp32" ? "全量" : "轻量"}`;

  const ttsCurrentLabel = !config
    ? ""
    : config.tts.mode === "cloudAi"
      ? "当前：云端配音"
      : config.tts.mode === "voicevoxBuiltin"
        ? "当前：VOICEVOX"
        : isAivisConfigured
          ? "当前：AivisSpeech"
          : "当前：外部 HTTP";

  const reazonSummary = summarizeRoute(reazonAll, resources, config?.asr.providerMode === "reazonSpeechLocal");
  const whisperSummary = summarizeRoute(whisperItems, resources, config?.asr.providerMode === "localWhisper");
  const wakeSummary = summarizeRoute(wakeItems, resources, Boolean(config?.wakeWord.enabled), config?.wakeWord.enabled ? "未安装" : "未启用");
  const voicevoxSummary = summarizeRoute(voicevoxAll, resources, config?.tts.mode === "voicevoxBuiltin");
  const aivisSummaryText = config?.tts.aivis.engineDir?.trim()
    ? (isAivisConfigured ? "已关联 · 使用中" : "已关联 · 未在使用")
    : "未安装";

  const missingAutoBytes = checklist.missingAuto.reduce((sum, item) => sum + item.sizeBytes, 0);
  const selectedProfile = config?.onboarding.selectedProfile;

  return (
    <div id="resources" tabIndex={-1} data-install-cubism-core className="relative scroll-mt-6 space-y-5 text-sm outline-none">
      {/* 整页拖拽覆盖层 */}
      {dragging && (
        <div
          data-install-cubism-core
          className="pointer-events-none fixed inset-0 z-40 flex items-center justify-center bg-teal-50/90 p-6 backdrop-blur-[2px]"
        >
          <div className="max-w-md rounded-2xl border-2 border-dashed border-teal-600 bg-white/90 px-8 py-6 text-center shadow-lg">
            <p className="text-base font-semibold text-teal-950">松开即可导入资源</p>
            <p className="mt-1.5 text-xs text-slate-600">
              支持 Whisper 模型 · VOICEVOX 语音包（.vvm）· Live2D 模型 · Cubism Core 压缩包
            </p>
          </div>
        </div>
      )}

      {/* 页头：占用统计 + 拖入/点击导入胶囊 */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-slate-600">
          <span className="tabular-nums">
            已托管模型占用 {installedTotalBytes > 0 ? formatApproxSize(installedTotalBytes) : "0 MB"}
          </span>
          {selectedProfile && (
            <span className="rounded-full bg-slate-100 px-2 py-0.5 text-slate-700">
              引导方案：{profileLabels[selectedProfile]}
            </span>
          )}
        </div>
        <button
          type="button"
          disabled={dropBusy}
          onClick={() => void pickImportFiles()}
          className="inline-flex w-fit cursor-pointer items-center gap-1.5 rounded-full border border-dashed border-slate-300 bg-white px-3 py-1 text-xs font-medium text-slate-600 transition-colors hover:border-teal-600 hover:bg-teal-50/50 hover:text-teal-800 disabled:opacity-50"
        >
          <span aria-hidden="true">⇣</span>
          <span>{dropBusy ? "正在导入文件…" : "拖入或点击导入本地文件"}</span>
        </button>
      </div>

      {/* 工具卡：存放位置 + 下载网络 */}
      <div className="divide-y divide-slate-100 rounded-xl border border-slate-200 bg-white px-4">
        <div className="flex flex-wrap items-center justify-between gap-2 py-2.5">
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <span className="shrink-0 font-medium text-slate-800">存放位置</span>
            <span
              className="min-w-0 truncate font-mono text-xs text-slate-500"
              title={paths?.modelsDir ?? undefined}
            >
              {paths?.modelsDir ? formatMiddleEllipsis(paths.modelsDir) : pathsError ? "路径读取失败" : "读取中…"}
            </span>
            {copyRootDone && <span role="status" className="text-xs text-teal-800">已复制</span>}
            {scanFeedback && <span role="status" className="text-xs text-teal-800">{scanFeedback}</span>}
          </div>
          <div className="flex shrink-0 flex-wrap items-center gap-1.5">
            <button type="button" className={ghostButton} onClick={() => void openDirectory(null)}>打开</button>
            <button type="button" className={ghostButton} disabled={!paths?.modelsDir} onClick={() => void copyRootPath()}>复制路径</button>
            <button type="button" className={ghostButton} disabled={scanning} onClick={() => void rescan()}>
              <span aria-hidden="true" className={scanning ? "inline-block animate-spin" : ""}>↻</span>
              <span>重新扫描</span>
            </button>
          </div>
        </div>

        <div id="network" tabIndex={-1} className="scroll-mt-6 py-2.5 outline-none">
          <div className="grid grid-cols-[auto_1fr_auto] items-center gap-2">
            <button
              type="button"
              aria-expanded={isOpen("network")}
              onClick={() => toggleRoute("network")}
              className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-1.5 rounded py-0.5 font-medium text-slate-800 hover:text-teal-800"
            >
              <Chevron open={isOpen("network")} />
              <span>下载网络</span>
            </button>
            <span className="truncate text-xs text-slate-500">{savedNetwork ? networkSummary : "读取中…"}</span>
            {networkAttention && (
              <span className="h-2 w-2 rounded-full bg-amber-500" title="近期出现网络下载失败，建议检查" />
            )}
          </div>

          <form
            hidden={!isOpen("network")}
            className="mt-3 space-y-3 border-t border-slate-100 pt-3"
            onSubmit={(event) => void saveNetwork(event)}
          >
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="grid gap-1 text-xs font-medium text-slate-700">
                网络代理（可选）
                <input
                  className={fieldStyle}
                  type="url"
                  autoComplete="off"
                  spellCheck={false}
                  value={httpProxy}
                  disabled={networkSaving}
                  onChange={(event) => setHttpProxy(event.target.value)}
                  placeholder="http://127.0.0.1:7890"
                />
                {!proxyValid && <span className="text-red-800">请输入合法的 http / https / socks5 地址</span>}
              </label>
              <label className="grid gap-1 text-xs font-medium text-slate-700">
                自定义 GitHub 加速前缀（可选）
                <input
                  className={fieldStyle}
                  type="url"
                  spellCheck={false}
                  value={githubProxyPrefix}
                  disabled={networkSaving}
                  onChange={(event) => setGithubProxyPrefix(event.target.value)}
                  placeholder="https://mirror.example/"
                />
                {!mirrorValid && <span className="text-red-800">请输入合法的代理前缀 URL</span>}
              </label>
            </div>
            <div className="space-y-1">
              <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2 text-xs font-medium text-slate-800">
                <input
                  type="checkbox"
                  checked={useBuiltinMirrors}
                  disabled={networkSaving}
                  onChange={(event) => setUseBuiltinMirrors(event.target.checked)}
                />
                启用内置国内 GitHub 下载加速
              </label>
              <p className="pl-5 text-xs text-slate-500">
                下载顺序：自定义前缀 → 3 个已验证国内镜像 → 官方源，全程 SHA-256 校验。
              </p>
            </div>
            <div className="flex flex-wrap items-center justify-end gap-2">
              {networkDirty && <span className="text-xs text-slate-500">未保存的更改</span>}
              {networkNotice && <span role="status" className="text-xs text-teal-800">{networkNotice}</span>}
              {networkError && <span role="alert" className="text-xs text-red-800">{networkError}</span>}
              <button type="submit" className={primaryButton} disabled={networkSaving || !proxyValid || !mirrorValid}>
                {networkSaving ? "保存中…" : "保存"}
              </button>
            </div>
          </form>
        </div>
      </div>

      {(pathsError || openError || resources.scanStatus) && (
        <p role="status" className="text-xs text-red-800">{pathsError || openError || resources.scanStatus}</p>
      )}

      {/* 拖拽导入结果报告卡 */}
      {dropReport && (
        <div className="rounded-xl border border-teal-200 bg-teal-50/50 px-4 py-3 text-xs">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="font-semibold text-teal-950">
              导入完成：成功 {dropReport.importedCount} · 跳过 {dropReport.skippedCount} · 失败 {dropReport.failedCount}
            </p>
            <div className="flex items-center gap-2">
              <button type="button" className="cursor-pointer text-teal-800 hover:underline"
                onClick={() => setReportCollapsed((c) => !c)}>
                {reportCollapsed ? "展开" : "收起"}
              </button>
              <button type="button" aria-label="关闭导入报告" className="cursor-pointer text-slate-500 hover:text-slate-900"
                onClick={onClearDropReport}>×</button>
            </div>
          </div>
          {!reportCollapsed && (
            <ul className="mt-2 space-y-1.5 border-t border-teal-200/70 pt-2">
              {dropReport.items.map((item, idx) => {
                const targetId = item.kind === "live2dModel" || item.kind === "live2dCore"
                  ? "avatar"
                  : item.kind === "whisperModel"
                    ? "resources-asr"
                    : item.kind === "voicevoxVvm"
                      ? "resources-tts"
                      : null;
                return (
                  <li key={`${item.sourcePath}-${idx}`} className="flex flex-wrap items-center justify-between gap-2 rounded bg-white/80 px-2.5 py-1.5">
                    <div className="min-w-0 flex-1">
                      <span className={item.ok ? "font-medium text-teal-800" : item.skipped ? "font-medium text-slate-600" : "font-medium text-red-800"}>
                        {item.ok ? "✓" : item.skipped ? "–" : "✕"} {item.label}
                      </span>
                      <span className="ml-2 text-slate-600">{item.message}</span>
                    </div>
                    {targetId && item.ok && (
                      <button type="button" className="shrink-0 cursor-pointer font-medium text-teal-800 hover:underline"
                        onClick={() => targetId === "avatar" ? navigate("avatar") : revealAnchor(targetId)}>
                        查看
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}

      {/* 就绪清单（与新手引导联动） */}
      {config && resources.assetsScanned && (
        checklist.totalMissingCount === 0 && !checklistExpanded ? (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-teal-200/80 bg-teal-50/40 px-4 py-2.5 text-xs">
            <div className="flex flex-wrap items-center gap-2 text-teal-950">
              <span className="font-semibold text-teal-800">✓</span>
              <span>
                {checklist.allCloudVoice
                  ? "当前使用云端识别和云端配音，所需本地资源已就绪。"
                  : "当前设置需要的本地资源已全部就绪。"}
              </span>
            </div>
            <div className="flex items-center gap-3">
              <button type="button" className="cursor-pointer font-medium text-teal-800 hover:underline"
                onClick={onOpenOnboarding}>切换方案 / 新手引导</button>
              <button type="button" className="cursor-pointer text-slate-600 hover:text-slate-900"
                onClick={() => setChecklistExpanded(true)}>展开</button>
            </div>
          </div>
        ) : (
          <section className="rounded-xl border border-slate-200 bg-white p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="space-y-0.5">
                <h3 className="font-semibold text-slate-900">
                  {checklist.totalMissingCount > 0
                    ? `按你当前的设置，还缺 ${checklist.totalMissingCount} 项`
                    : "当前设置需要的资源已就绪"}
                </h3>
                {checklist.missingManual.length > 0 && checklist.missingAuto.length > 0 && (
                  <p className="text-xs text-slate-500">
                    另需手动确认条款或安装 {checklist.missingManual.length} 项（点下方条目直达）
                  </p>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {batchRunning ? (
                  <button type="button" className={ghostButton} onClick={() => void cancelBatch()}>
                    取消补齐{batchLabel ? `（${batchLabel}）` : ""}
                  </button>
                ) : checklist.missingAuto.length > 0 ? (
                  <button
                    type="button"
                    className={primaryButton}
                    disabled={!resources.listenerReady}
                    onClick={() => void fillMissingAuto()}
                  >
                    补齐缺失项 · {formatApproxSize(missingAutoBytes).replace(/^约\s*/, "")}
                  </button>
                ) : null}
                <button type="button" className={ghostButton} onClick={onOpenOnboarding}>
                  新手引导
                </button>
                {checklist.totalMissingCount === 0 && (
                  <button type="button" className="cursor-pointer text-xs text-slate-500 hover:text-slate-800"
                    onClick={() => setChecklistExpanded(false)}>收起</button>
                )}
              </div>
            </div>

            <div className="mt-3 space-y-2 border-t border-slate-100 pt-2.5 text-xs">
              {checklist.groups.map((group) => (
                <div key={group.key} className="flex flex-wrap items-center gap-x-3 gap-y-1">
                  <span className="font-medium text-slate-700">{group.title}</span>
                  {group.cloudNote ? (
                    <span className="text-slate-500">✓ {group.cloudNote}</span>
                  ) : (
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                      {group.items.map((entry) => {
                        const running = resources.downloads[entry.id]?.running;
                        return (
                          <button
                            key={entry.id}
                            type="button"
                            onClick={() => revealAnchor(entry.anchorId)}
                            className="inline-flex cursor-pointer items-center gap-1 text-left hover:underline"
                          >
                            <span className={entry.installed ? "text-teal-800" : running ? "text-teal-700" : "text-slate-400"}>
                              {entry.installed ? "✓" : running ? "◐" : "○"}
                            </span>
                            <span className={entry.installed ? "text-slate-600" : "font-medium text-slate-900"}>
                              {entry.label}
                            </span>
                            {entry.recommended && !entry.installed && (
                              <span className="rounded bg-teal-50 px-1 text-[10px] text-teal-800">推荐</span>
                            )}
                            {entry.note && <span className="text-amber-700">（{entry.note}）</span>}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              ))}
            </div>
          </section>
        )
      )}

      {/* 分区一：语音识别 */}
      <section id="resources-asr" tabIndex={-1} aria-labelledby="resources-asr-heading" className="scroll-mt-6 space-y-2.5 outline-none">
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <h3 id="resources-asr-heading" className="text-base font-semibold text-slate-900">语音识别</h3>
          {asrCurrentLabel && <span className="text-xs text-slate-500">{asrCurrentLabel}</span>}
        </div>
        {config?.asr.providerMode === "cloudAi" && (
          <p className="rounded-lg bg-slate-50 px-3 py-2 text-xs text-slate-600">
            你正在使用云端语音识别，下面的离线资源都不用装。想离线识别可在
            <button type="button" className="mx-1 cursor-pointer font-medium text-teal-800 underline"
              onClick={() => navigate("voice-asr")}>语音与配音</button>
            切换。
          </p>
        )}

        <RouteGroup
          title="ReazonSpeech 路线"
          badge={config?.asr.providerMode === "reazonSpeechLocal" ? "当前路线" : undefined}
          subtitle="日语识别准、占内存少"
          summary={reazonSummary.text}
          summaryTone={reazonSummary.tone}
          open={isOpen("asr-reazon")}
          onToggle={() => toggleRoute("asr-reazon")}
        >
          <ul className="list-none">
            {reazonPrimary.map((item) => (
              <ResourceAssetRow
                key={item.id}
                item={item}
                resources={resources}
                inUse={isInUse(item.id)}
                onDeleted={onAssetDeleted}
                onOpenDirectory={openDirectory}
                onRevealAnchor={revealAnchor}
                onNetworkError={handleNetworkError}
                onDownloadWithDeps={downloadWithSherpaCheck}
              />
            ))}
          </ul>
          {reazonFp32 && (
            <RouteGroup
              nested
              title="其他精度"
              subtitle={`全量 FP32 · ${formatApproxSize(reazonFp32.sizeBytes).replace(/^约\s*/, "")}`}
              summary={reazonFp32.status === "installed" ? "已安装" : undefined}
              open={isOpen("asr-reazon-fp32")}
              onToggle={() => toggleRoute("asr-reazon-fp32")}
            >
              <ul className="list-none">
                <ResourceAssetRow
                  item={reazonFp32}
                  resources={resources}
                  inUse={isInUse(reazonFp32.id)}
                  onDeleted={onAssetDeleted}
                  onOpenDirectory={openDirectory}
                  onRevealAnchor={revealAnchor}
                  onNetworkError={handleNetworkError}
                  onDownloadWithDeps={downloadWithSherpaCheck}
                />
              </ul>
            </RouteGroup>
          )}
        </RouteGroup>

        <RouteGroup
          title="Whisper 路线"
          badge={config?.asr.providerMode === "localWhisper" ? "当前路线" : undefined}
          subtitle="支持中日混说 · 2 个模型"
          summary={whisperSummary.text}
          summaryTone={whisperSummary.tone}
          open={isOpen("asr-whisper")}
          onToggle={() => toggleRoute("asr-whisper")}
        >
          <ul className="list-none">
            {whisperItems.map((item) => (
              <ResourceAssetRow
                key={item.id}
                item={item}
                resources={resources}
                inUse={isInUse(item.id)}
                v1WhisperCandidate={item.id === "whisper-ggml-small-q5_1" ? paths?.v1WhisperCandidate : undefined}
                onDeleted={onAssetDeleted}
                onOpenDirectory={openDirectory}
                onRevealAnchor={revealAnchor}
                onNetworkError={handleNetworkError}
              />
            ))}
          </ul>
        </RouteGroup>

        <RouteGroup
          title="语音唤醒（可选）"
          badge={config?.wakeWord.enabled ? "已启用" : undefined}
          subtitle="喊名字唤醒桌宠 · 2 个模型"
          summary={wakeSummary.text}
          summaryTone={wakeSummary.tone}
          open={isOpen("asr-wake")}
          onToggle={() => toggleRoute("asr-wake")}
        >
          {sherpaItem && (
            <div className="mb-1 flex flex-wrap items-center justify-between gap-2 rounded-lg bg-slate-50 px-2.5 py-1.5 text-xs">
              <span className={sherpaItem.status === "installed" ? "text-slate-600" : "text-slate-800"}>
                {sherpaItem.status === "installed"
                  ? "✓ 需要 sherpa-onnx 运行库 · 已安装"
                  : `○ 需要 sherpa-onnx 运行库（${formatApproxSize(sherpaItem.sizeBytes).replace(/^约\s*/, "")}）`}
              </span>
              {sherpaItem.status !== "installed" && (
                <div className="flex items-center gap-2">
                  <button type="button" className="cursor-pointer font-medium text-teal-800 hover:underline"
                    disabled={resources.downloads[sherpaItem.id]?.running}
                    onClick={() => void resources.download(sherpaItem, false)}>
                    下载底座
                  </button>
                  <button type="button" className="cursor-pointer text-slate-600 hover:underline"
                    onClick={() => revealAnchor("sherpa-onnx-win-x64")}>
                    查看
                  </button>
                </div>
              )}
            </div>
          )}
          <ul className="list-none">
            {wakeItems.map((item) => (
              <ResourceAssetRow
                key={item.id}
                item={item}
                resources={resources}
                inUse={isInUse(item.id)}
                onDeleted={onAssetDeleted}
                onOpenDirectory={openDirectory}
                onRevealAnchor={revealAnchor}
                onNetworkError={handleNetworkError}
                onDownloadWithDeps={downloadWithSherpaCheck}
              />
            ))}
          </ul>
        </RouteGroup>
      </section>

      {/* 分区二：本地配音 */}
      <section id="resources-tts" tabIndex={-1} aria-labelledby="resources-tts-heading" className="scroll-mt-6 space-y-2.5 outline-none">
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <h3 id="resources-tts-heading" className="text-base font-semibold text-slate-900">本地配音</h3>
          {ttsCurrentLabel && <span className="text-xs text-slate-500">{ttsCurrentLabel}</span>}
        </div>
        {config?.tts.mode === "cloudAi" && (
          <p className="rounded-lg bg-slate-50 px-3 py-2 text-xs text-slate-600">
            你正在使用云端配音，下面的本地配音资源都不用装。
          </p>
        )}

        <RouteGroup
          title="VOICEVOX 路线"
          badge={config?.tts.mode === "voicevoxBuiltin" ? "当前路线" : undefined}
          subtitle="轻量、启动快"
          summary={voicevoxSummary.text}
          summaryTone={voicevoxSummary.tone}
          open={isOpen("tts-voicevox")}
          onToggle={() => toggleRoute("tts-voicevox")}
        >
          {openJtalkItem && (
            <ul className="list-none">
              <ResourceAssetRow
                item={openJtalkItem}
                resources={resources}
                inUse={isInUse(openJtalkItem.id)}
                onDeleted={onAssetDeleted}
                onOpenDirectory={openDirectory}
                onRevealAnchor={revealAnchor}
                onNetworkError={handleNetworkError}
              />
            </ul>
          )}
          <div className="mt-2 flex flex-wrap items-center justify-between gap-2 border-t border-slate-100 pt-2.5 text-xs">
            <span className="font-medium text-slate-700">
              角色语音包 · 已装 {vvmItems.filter((v) => v.status === "installed").length}/{vvmItems.length} · 至少选 1 个
            </span>
            <button type="button" className={ghostButton} onClick={() => void openDirectory("vvms")}>
              打开语音包目录
            </button>
          </div>
          <ul className="mt-1 list-none">
            {vvmItems.map((item) => (
              <ResourceAssetRow
                key={item.id}
                item={item}
                resources={resources}
                inUse={isInUse(item.id)}
                compact
                onDeleted={onAssetDeleted}
                onOpenDirectory={openDirectory}
                onRevealAnchor={revealAnchor}
                onNetworkError={handleNetworkError}
              />
            ))}
          </ul>
        </RouteGroup>

        <RouteGroup
          title="AivisSpeech 路线"
          badge={isAivisConfigured ? "当前路线" : undefined}
          subtitle="情感表现力强 · 需约 3 GB 磁盘"
          summary={aivisSummaryText}
          headerRight={
            <a
              href="https://hub.aivis-project.com/"
              className="text-teal-800 hover:underline"
              onClick={(event) => {
                event.preventDefault();
                setAivisLinkError("");
                void openUrl("https://hub.aivis-project.com/").catch((failure) => setAivisLinkError(errorMessage(failure)));
              }}
            >
              AivisHub 声线库 ↗
            </a>
          }
          open={isOpen("tts-aivis")}
          onToggle={() => toggleRoute("tts-aivis")}
        >
          <div className="space-y-2.5 pt-1">
            {/* 中性 3 格规格条 */}
            <div className="grid divide-y divide-slate-200/80 rounded-lg bg-slate-50 text-xs sm:grid-cols-3 sm:divide-x sm:divide-y-0">
              <div className="p-2.5">
                <p className="text-slate-500">安装包</p>
                <p className="mt-0.5 font-medium tabular-nums text-slate-800">约 220 MB → 解压 1.7 GB</p>
              </div>
              <div className="p-2.5">
                <p className="text-slate-500">首次启动自动下载</p>
                <p className="mt-0.5 font-medium tabular-nums text-slate-800">默认声线与 BERT 约 1.2 GB</p>
              </div>
              <div className="p-2.5">
                <p className="text-slate-500">运行内存</p>
                <p className="mt-0.5 font-medium tabular-nums text-slate-800">约 2.2–2.6 GB</p>
              </div>
            </div>
            <p className="text-xs text-slate-500">
              合计约 3 GB 磁盘空间；内存不足 8 GB 时，建议先使用轻量 VOICEVOX 路线。
            </p>
            {aivisLinkError && <p role="status" className="text-xs text-red-800">{aivisLinkError}</p>}
            {aivis}
            {cudaItem && (
              <RouteGroup
                nested
                title="GPU 加速（可选）"
                subtitle="仅限 NVIDIA 显卡 · 下载 1.73 GB · 需预留 4.34 GB"
                summary={cudaItem.status === "installed" ? "已安装" : undefined}
                open={isOpen("tts-cuda")}
                onToggle={() => toggleRoute("tts-cuda")}
              >
                <ul className="list-none">
                  <ResourceAssetRow
                    item={cudaItem}
                    resources={resources}
                    inUse={isInUse(cudaItem.id)}
                    onDeleted={onAssetDeleted}
                    onOpenDirectory={openDirectory}
                    onRevealAnchor={revealAnchor}
                    onNetworkError={handleNetworkError}
                  />
                </ul>
              </RouteGroup>
            )}
          </div>
        </RouteGroup>
      </section>

      {/* 分区三：注音词典（单选 + 资产二合一引擎卡） */}
      <section id="resources-dictionary" tabIndex={-1} aria-labelledby="resources-dictionary-heading" className="scroll-mt-6 space-y-2.5 outline-none">
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <h3 id="resources-dictionary-heading" className="text-base font-semibold text-slate-900">注音词典</h3>
          <span className="text-xs text-slate-500">当前：{dictEngine === "sudachiCore" ? "SudachiDict Core" : "IPADIC"}</span>
        </div>
        <p className="text-xs text-slate-600">
          用于对话气泡、查词与句型卡的离线分词与振假名标注。词典从外置磁盘按需 mmap 加载，切换后立即生效。
        </p>
        <div className="grid gap-3 md:grid-cols-2">
          <DictionaryEngineCard
            item={ipadicItem}
            engine="ipadic"
            selected={dictEngine === "ipadic"}
            switching={switchingDictionary}
            fallbackNote={dictEngine === "ipadic" && ipadicItem && ipadicItem.status !== "installed"
              ? "尚未安装，请点击下方下载或本地导入。"
              : undefined}
            metrics={["口语读音准确率 97.1% · 对齐 97.1%", "冷启动约 16 ms · 内存极低"]}
            resources={resources}
            onSelect={() => void selectDictionary("ipadic")}
            onDeleted={onAssetDeleted}
            onOpenDirectory={openDirectory}
            onRevealAnchor={revealAnchor}
            onNetworkError={handleNetworkError}
          />
          <DictionaryEngineCard
            item={sudachiItem}
            engine="sudachiCore"
            selected={dictEngine === "sudachiCore"}
            switching={switchingDictionary}
            fallbackNote={dictEngine === "sudachiCore" && sudachiItem && sudachiItem.status !== "installed"
              ? (ipadicItem?.status === "installed" ? "尚未安装，当前暂时回退使用 IPADIC。" : "尚未安装，请下载后启用。")
              : undefined}
            metrics={["现代新词、复合词覆盖更全 · 对齐 92.4%", "冷启动约 800 ms · 多占约 76 MB 内存"]}
            resources={resources}
            onSelect={() => void selectDictionary("sudachiCore")}
            onDeleted={onAssetDeleted}
            onOpenDirectory={openDirectory}
            onRevealAnchor={revealAnchor}
            onNetworkError={handleNetworkError}
          />
        </div>
        {dictionaryStatus && <p role="status" className="text-xs text-teal-800">{dictionaryStatus}</p>}
      </section>

      {/* 分区四：视觉素材（背景库 + Live2D 并排） */}
      <section aria-labelledby="resources-visual-heading" className="space-y-2.5">
        <h3 id="resources-visual-heading" className="text-base font-semibold text-slate-900">视觉素材</h3>
        <div className="grid gap-3 md:grid-cols-2">
          <BackgroundLibraryCard
            config={config}
            onDeleted={onAssetDeleted}
            onAddBackground={() => navigate("pet-ui")}
          />
          <section
            id="resources-live2d"
            tabIndex={-1}
            aria-labelledby="resources-live2d-heading"
            className="flex scroll-mt-6 flex-col justify-between rounded-xl border border-slate-200 bg-white p-4 text-sm outline-none"
          >
            <div className="space-y-1.5">
              <h4 id="resources-live2d-heading" className="font-semibold text-slate-900">桌宠立绘（Live2D）</h4>
              <p className="text-xs text-slate-600">
                Live2D 模型约 5–50 MB，Cubism Core 播放引擎约 0.2 MB。
              </p>
              <p className="text-xs text-slate-600">
                模型导入、角色切换与帧率设置均在「角色与形象」页集中管理。
              </p>
            </div>
            <div className="mt-4 flex justify-end">
              <button
                type="button"
                className={ghostButton}
                onClick={() => navigate("avatar")}
              >
                去角色与形象 →
              </button>
            </div>
          </section>
        </div>
      </section>
    </div>
  );
}
