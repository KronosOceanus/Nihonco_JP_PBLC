import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type AppConfig_Serialize, type AivisDownloadMode, type AivisDownloadProgress, type AivisStatus, type CudaStatus, type SpeakerInfo, type TtsConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle } from "./PathPicker";
import { useSettingsNav } from "./settingsNav";
import { formatSize } from "./VoiceAssets";

const buttonStyle = fieldStyle + " bg-white disabled:opacity-40";
const defaultPort = 10101;
export const aivisDefaultUrl = `http://127.0.0.1:${defaultPort}`;
export const aivisModelDropId = "aivis-model-drop";
export const isAivmxPath = (path: string) => /\.aivmx$/i.test(path);

const phaseLabel = {
  stopped: "已停止",
  starting: "正在启动…",
  running: "运行中",
  failed: "启动或运行失败",
};

const backendLabel = { cuda: "NVIDIA CUDA", directml: "DirectML", cpu: "CPU" };

function CudaSettings({ config, status, packStatus, disabled, onChange }: {
  config: TtsConfig_Serialize["aivis"];
  status?: AivisStatus;
  packStatus?: string;
  disabled: boolean;
  onChange: (patch: Partial<TtsConfig_Serialize>) => void;
}) {
  const navigate = useSettingsNav();
  const [open, setOpen] = useState(config.preferCuda);
  const [probe, setProbe] = useState(0);
  const [diagnostic, setDiagnostic] = useState<CudaStatus>();
  const [checking, setChecking] = useState(false);
  const [picking, setPicking] = useState(false);
  const [inspectError, setInspectError] = useState("");
  const [pickerError, setPickerError] = useState("");

  useEffect(() => {
    if (!open) return;
    let active = true;
    setChecking(true);
    setInspectError("");
    void commands.inspectAivisCudaStatus(config).then(
      (result) => { if (active) setDiagnostic(result); },
      (failure) => { if (active) { setDiagnostic(undefined); setInspectError(errorMessage(failure)); } },
    ).finally(() => { if (active) setChecking(false); });
    return () => { active = false; };
  }, [config, open, packStatus, probe]);

  async function pick() {
    setPicking(true);
    setPickerError("");
    try {
      const directory = await commands.pickAivisCudaEngineDirectory(config);
      if (directory) onChange({ aivis: { ...config, cudaEngineDir: directory } });
    } catch (failure) {
      setPickerError(errorMessage(failure));
    } finally {
      setPicking(false);
    }
  }

  const backend = status ? status.activeBackend : diagnostic?.activeBackend;
  return <details className="rounded-lg border border-slate-200 p-3" open={open}
    onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary className="inline-flex w-fit justify-self-start list-none cursor-pointer items-center gap-1.5 font-medium [&::-webkit-details-marker]:hidden">
      <span aria-hidden="true">▸</span> 可选 NVIDIA CUDA 12.8 加速
    </summary>
    <div className="mt-2 grid gap-2">
      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
        <input type="checkbox" checked={config.preferCuda} disabled={disabled}
          onChange={(event) => onChange({ aivis: { ...config, preferCuda: event.target.checked } })} />
        优先使用 NVIDIA CUDA 加速（失败自动回退官方 DirectML）
      </label>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={buttonStyle} onClick={() => void pick()} disabled={disabled || picking}>
          选择独立 CUDA 引擎目录
        </button>
        {config.cudaEngineDir && <button type="button" className={buttonStyle} disabled={disabled || picking}
          onClick={() => onChange({ aivis: { ...config, cudaEngineDir: null } })}>清除目录</button>}
      </div>
      <p className="break-all text-slate-600">{config.cudaEngineDir ||
        "选择 CUDA 兼容的 run.exe 目录，或带 Python 3.13 虚拟环境的 run.py 源码目录。"}</p>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={buttonStyle} disabled={checking}
          onClick={() => setProbe((revision) => revision + 1)}>{checking ? "正在自检…" : "重新自检"}</button>
        {!diagnostic?.packInstalled && <button type="button" className={buttonStyle}
          onClick={() => navigate(document.getElementById("aivis-cuda128-pack") ? "aivis-cuda128-pack" : "resources")}>
          前往资源中心安装加速包
        </button>}
      </div>
      <div role="status" className="break-all text-slate-700">
        <p>当前后端 · {backend ? backendLabel[backend] : "尚未识别"}</p>
        {diagnostic && <>
          <p>{diagnostic.driverMessage}{diagnostic.driverSupported && " · CUDA API " + diagnostic.driverVersion}</p>
          <p>加速包{diagnostic.packInstalled ? "已就绪" : "未就绪"} · NVRTC {diagnostic.nvrtcReady ? "已就绪" : "未就绪"}</p>
          <p>{diagnostic.engineMessage}</p>
          {diagnostic.missingFiles.length > 0 && <details>
            <summary className="inline-flex w-fit justify-self-start list-none cursor-pointer items-center gap-1 [&::-webkit-details-marker]:hidden">
              <span aria-hidden="true">▸</span> 查看缺少的运行库
            </summary>
            <p>{diagnostic.missingFiles.join("、")}</p>
          </details>}
        </>}
        {(inspectError || pickerError) && <p className="text-red-800">{pickerError || inspectError}</p>}
      </div>
    </div>
  </details>;
}

export function AivisSpeechPanel({ config, externalUrl, speakerId, cudaPackStatus, onChange, refreshSpeakers, onApplyVoice }: {
  config: TtsConfig_Serialize["aivis"];
  externalUrl: string;
  speakerId: number;
  cudaPackStatus?: string;
  onChange: (patch: Partial<TtsConfig_Serialize>) => void;
  refreshSpeakers: (url: string, builtin: boolean) => Promise<void>;
  onApplyVoice: (patch: Pick<TtsConfig_Serialize, "mode" | "externalUrl" | "speakerId">, speakers: SpeakerInfo[]) => Promise<void>;
}) {
  const [status, setStatus] = useState<AivisStatus>();
  const [operation, setOperation] = useState<"start" | "stop">();
  const [engineError, setEngineError] = useState("");
  const [appliedEndpoint, setAppliedEndpoint] = useState<string>();
  const [logCopyStatus, setLogCopyStatus] = useState("");
  const [modelStatus, setModelStatus] = useState("");
  const [importing, setImporting] = useState(false);
  const [dragging, setDragging] = useState(false);
  const importBusy = useRef(false);
  const engineOperation = useRef(0);
  const logOutput = useRef<HTMLPreElement>(null);
  const externalUrlRef = useRef(externalUrl);
  externalUrlRef.current = externalUrl;
  const speakerIdRef = useRef(speakerId);
  speakerIdRef.current = speakerId;
  const port = config.port;
  const [advancedOpen, setAdvancedOpen] = useState(port !== defaultPort);
  const managedUrl = `http://127.0.0.1:${port}`;
  const validPort = Number.isInteger(port) && port >= 1 && port <= 65535;
  const navigate = useSettingsNav();

  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      const revision = engineOperation.current;
      try {
        const next = await commands.getAivisStatus();
        if (active && revision === engineOperation.current) setStatus(next);
      } catch (failure) {
        if (active) setEngineError(errorMessage(failure));
      } finally {
        if (active) timer = setTimeout(poll, 1000);
      }
    }
    void poll();
    return () => {
      active = false;
      engineOperation.current++;
      clearTimeout(timer);
    };
  }, []);

  const logs = status?.recentLogs.join("\n");
  useEffect(() => {
    const output = logOutput.current;
    if (output) output.scrollTop = output.scrollHeight;
  }, [logs]);

  const runningEndpoint = status?.phase === "running" ? status.endpoint : null;
  useEffect(() => {
    if (!operation && runningEndpoint && runningEndpoint !== appliedEndpoint && externalUrl &&
      externalUrl.replace(/\/$/, "").replace("://localhost:", "://127.0.0.1:") === runningEndpoint) {
      void refreshSpeakers(externalUrl, false);
    }
  }, [operation, runningEndpoint, appliedEndpoint, externalUrl, refreshSpeakers]);

  async function toggleEngine(action: "start" | "stop") {
    const revision = ++engineOperation.current;
    setOperation(action);
    setEngineError("");
    setAppliedEndpoint(undefined);
    setLogCopyStatus("");
    try {
      if (action === "start") {
        const next = await commands.startAivisEngine(config, speakerId);
        if (revision !== engineOperation.current) return;
        setStatus(next);
        if (next.message) {setEngineError(next.message); return;}
        if (next.phase !== "running" || next.endpoint !== managedUrl) return;
        const speakers = await commands.listTtsSpeakers(managedUrl, false);
        if (revision !== engineOperation.current) return;
        const styles = speakers.flatMap(({ styles }) => styles);
        const selected = styles.find(({ id }) => id === speakerIdRef.current) ?? styles[0];
        if (!selected) throw new Error("AivisSpeech 暂无可用声线，无法应用配音");
        await onApplyVoice({
          mode: "externalHttp", externalUrl: managedUrl, speakerId: selected.id,
        }, speakers);
        if (revision === engineOperation.current) setAppliedEndpoint(managedUrl);
      } else {
        const next = await commands.stopAivisEngine();
        if (revision === engineOperation.current) setStatus(next);
      }
    } catch (failure) {
      if (revision === engineOperation.current) setEngineError(errorMessage(failure));
    } finally {
      if (revision === engineOperation.current) {
        engineOperation.current++;
        setOperation(undefined);
      }
    }
  }

  const importModels = useCallback(async (paths: (string | null)[]) => {
    if (importBusy.current) return;
    importBusy.current = true;
    setImporting(true);
    setModelStatus("");
    const external = externalUrlRef.current;
    const url = external.trim() || managedUrl;
    let installed = 0;
    let preinstalled = 0;
    const errors: string[] = [];
    try {
      for (const path of paths) {
        try {
          const outcome = await commands.importAivmx(url, path);
          if (outcome === "installed") installed++;
          if (outcome === "preinstalled") preinstalled++;
        } catch (failure) {
          errors.push(errorMessage(failure));
        }
      }
      if (installed && external === externalUrlRef.current) {
        await refreshSpeakers(url, false).catch((failure) => errors.push(errorMessage(failure)));
      }
      setModelStatus([
        installed ? `已安装 ${installed} 个声线模型` : "",
        preinstalled ? `已预置 ${preinstalled} 个声线文件，下次启动时将加载。已预置且版本符合要求的默认声线可跳过下载。` : "",
        ...errors,
      ].filter(Boolean).join(" · "));
    } finally {
      setImporting(false);
      importBusy.current = false;
    }
  }, [managedUrl, refreshSpeakers]);

  useEffect(() => {
    const listener = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === "enter") {
        setDragging(payload.paths.some(isAivmxPath));
      } else if (payload.type === "leave" || payload.type === "drop") {
        setDragging(false);
        if (payload.type === "drop") {
          const paths = payload.paths.filter(isAivmxPath);
          if (paths.length) void importModels(paths);
        }
      }
    });
    void listener.catch((failure) => setModelStatus(errorMessage(failure)));
    return () => { void listener.then((unlisten) => unlisten(), () => undefined); };
  }, [importModels]);

  return <fieldset className="grid gap-3 rounded-lg border border-slate-200 p-3">
    <legend className="px-1 font-medium">AivisSpeech 便携版托管</legend>
    <div className="flex flex-wrap items-center gap-2">
      <span role="status" className={status?.phase === "failed" ? "text-red-800" : "text-slate-700"}>
        {engineError || (appliedEndpoint && runningEndpoint === appliedEndpoint ? "引擎已启动并已自动应用为当前配音"
          : status?.message || (status ? phaseLabel[status.phase] : "正在读取状态…"))}
        {status?.phase === "running" && ` · ${status.endpoint} · v${status.version}`}
        {status?.fallbackNotice && " · " + status.fallbackNotice}
      </span>
      {status?.phase === "starting" || status?.phase === "running" || operation === "start"
        ? <button type="button" className={buttonStyle} disabled={operation === "stop"}
            onClick={() => void toggleEngine("stop")}>停止引擎</button>
        : <button type="button" className={buttonStyle} disabled={operation === "stop" || importing || !validPort ||
            (!config.engineDir && !(config.preferCuda && config.cudaEngineDir))}
            onClick={() => void toggleEngine("start")}>启动引擎</button>}
      <button type="button" className={buttonStyle}
        onClick={() => navigate("aivis-resources")}>
        前往资源中心
      </button>
    </div>
    {logs && <div className="min-w-0 rounded bg-slate-100 p-2">
      <div className="mb-1 flex items-center justify-end gap-2">
        {logCopyStatus && <span role="status" className="text-xs text-slate-700">{logCopyStatus}</span>}
        <button type="button" className={buttonStyle} onClick={async () => {
          try {
            await navigator.clipboard.writeText(logs);
            setLogCopyStatus("已复制");
          } catch (failure) {
            setLogCopyStatus(errorMessage(failure));
          }
        }}>复制日志</button>
      </div>
      <pre ref={logOutput} aria-label="AivisSpeech 引擎日志" tabIndex={0}
        className="max-h-48 min-w-0 cursor-text select-text overflow-auto whitespace-pre-wrap break-all text-xs">{logs}</pre>
    </div>}
    <div className="grid gap-2">
      <div className="grid gap-1">
        <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2">
          <input type="checkbox" checked={config.useGpu} disabled={!!operation}
            onChange={(event) => onChange({ aivis: { ...config, useGpu: event.target.checked } })} />
          <span>启用 GPU 加速（DirectML）</span>
        </label>
        <p className="pl-5 text-slate-600">勾选后将自动为引擎请求独显高性能模式；若无独立显卡或发声异常卡顿，请取消勾选改用 CPU。</p>
      </div>
      <div className="grid gap-1">
        <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2">
          <input type="checkbox" checked={config.autoStart} disabled={!!operation || !validPort}
            onChange={(event) => onChange({
              aivis: { ...config, autoStart: event.target.checked },
              ...(event.target.checked ? { externalUrl: managedUrl } : {}),
            })} />
          <span>使用此外部地址时随桌宠自动启动引擎</span>
        </label>
        <p className="pl-5 text-slate-600">开启后打开桌宠会自动启动引擎，关闭桌宠或切回其他配音时自动停止。</p>
      </div>
    </div>
    <div className="flex flex-wrap items-center gap-2 text-slate-600">
      <span className="break-all">{config.engineDir || "请在资源中心下载便携版或选择已解压的引擎目录。"}</span>
      {!config.engineDir && (
        <button type="button" className="w-fit font-medium text-teal-800 underline"
          onClick={() => navigate("aivis-resources")}>前往资源中心</button>
      )}
    </div>
    <CudaSettings config={config} status={status} packStatus={cudaPackStatus} disabled={!!operation} onChange={onChange} />
    <div id={aivisModelDropId}
      className={`grid justify-items-start gap-2 rounded-lg border-2 border-dashed p-4 ${dragging
        ? "border-teal-600 bg-teal-100" : "border-slate-300 bg-slate-50"}`}>
      <p className="font-medium">拖入 .aivmx 声线模型</p>
      <p className="text-slate-600">可在启动前预置声线。连接本机 AivisSpeech 后，导入会立即安装并刷新声线列表。</p>
      <button type="button" className={buttonStyle} disabled={importing}
        onClick={() => void importModels([null])}>{importing ? "正在安装…" : "选择 .aivmx 文件"}</button>
      {modelStatus && <p role="status">{modelStatus}</p>}
    </div>
    <details className="text-sm" open={advancedOpen} onToggle={(event) => setAdvancedOpen(event.currentTarget.open)}>
      <summary className="inline-flex w-fit justify-self-start list-none cursor-pointer items-center gap-1.5 text-slate-700 [&::-webkit-details-marker]:hidden">
        <span aria-hidden="true">▸</span> 高级设置（自定义端口，默认 10101）
      </summary>
      <label className="mt-2 inline-flex w-fit justify-self-start items-center gap-2">端口
        <input className={`${fieldStyle} w-24`} type="number" min={1} max={65535} step={1} required disabled={!!operation}
          value={port || ""} onChange={(event) => {
            const nextPort = event.target.valueAsNumber || 0;
            onChange({
              aivis: { ...config, port: nextPort },
              ...(config.autoStart && nextPort >= 1 && nextPort <= 65535
                ? { externalUrl: `http://127.0.0.1:${nextPort}` } : {}),
            });
          }} />
      </label>
    </details>
  </fieldset>;
}

const downloadLabel = {
  resolving: "正在查找官方便携包…",
  downloading: "正在下载…",
  extracting: "正在解压…",
};

export function AivisSpeechResources({ directory, onDirectory, onDeleted }: {
  directory: string | null;
  onDirectory: (directory: string) => Promise<void>;
  onDeleted: (config: AppConfig_Serialize) => void;
}) {
  const [action, setAction] = useState<"pick" | AivisDownloadMode | "delete">();
  const [installation, setInstallation] = useState<{ directory: string; text: string }>();
  const [selectionRevision, setSelectionRevision] = useState(0);
  const [managed, setManaged] = useState<{ directory: string; value: boolean }>();
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [clearCache, setClearCache] = useState(false);
  const [progress, setProgress] = useState<AivisDownloadProgress>();
  const [status, setStatus] = useState("");
  const [cancelling, setCancelling] = useState(false);

  useEffect(() => {
    const listener = listen<AivisDownloadProgress>("aivis-download-progress", ({ payload }) => setProgress(payload));
    void listener.catch((failure) => setStatus(errorMessage(failure)));
    return () => { void listener.then((unlisten) => unlisten(), () => undefined); };
  }, []);

  useEffect(() => {
    if (!directory) return;
    let active = true;
    void commands.getAivisInstallation(directory).then(
      ({ mode, version }) => {
        const label = mode === "official" ? "已证实官方来源" : version ? "兼容下载" : "兼容使用";
        if (active) setInstallation({ directory, text: version ? `${label} · ${version}` : label });
      },
      failure => { if (active) setInstallation({ directory, text: errorMessage(failure) }); },
    );
    void commands.isAivisEngineManaged(directory).then(
      (value) => { if (active) setManaged({ directory, value }); },
      (failure) => { if (active) setStatus(errorMessage(failure)); },
    );
    return () => { active = false; };
  }, [directory, selectionRevision]);

  async function select(source: "pick" | AivisDownloadMode) {
    setConfirmDelete(false);
    setClearCache(false);
    setAction(source);
    setProgress(undefined);
    setStatus("");
    try {
      const directory = source === "pick"
        ? await commands.pickAivisEngineDirectory()
        : await commands.downloadAivisEngine(source);
      if (directory) {
        await onDirectory(directory);
        setInstallation(undefined);
        setSelectionRevision(revision => revision + 1);
        setStatus("已保存引擎目录。");
      }
    } catch (failure) {
      setStatus(errorMessage(failure));
    } finally {
      setAction(undefined);
      setCancelling(false);
    }
  }

  async function cancel() {
    setCancelling(true);
    try {
      await commands.cancelAivisDownload();
    } catch (failure) {
      setStatus(errorMessage(failure));
      setCancelling(false);
    }
  }

  async function remove() {
    setAction("delete");
    setStatus("");
    try {
      const config = await commands.deleteAivisEngine(clearCache);
      onDeleted(config);
      setConfirmDelete(false);
      setClearCache(false);
      setStatus(external ? "已解除引擎关联。" : "引擎已卸载。");
    } catch (failure) {
      setStatus(errorMessage(failure));
    } finally {
      setAction(undefined);
    }
  }

  const downloading = action === "official" || action === "compatible";
  const external = managed?.directory === directory && managed.value === false;
  const total = progress?.totalBytes ?? 0;
  const downloaded = progress?.downloadedBytes ?? 0;

  return <section id="aivis-resources" aria-labelledby="aivis-resources-heading"
    tabIndex={-1} className="mt-3 grid scroll-mt-6 gap-2 outline-none rounded-xl border border-slate-200 bg-white p-4 text-sm">
    <h3 id="aivis-resources-heading" className="font-semibold">AivisSpeech Engine</h3>
    <p className="text-slate-600">Windows x64 日语配音引擎。下载后可在「语音与配音」的外部配音模式中启动。</p>
    {directory && <p className="break-all text-slate-700">{directory}
      {installation?.directory === directory && ` · ${installation.text}`}</p>}
    <div className="flex flex-wrap gap-2">
      <button type="button" className={buttonStyle} disabled={!!action} onClick={() => void select("official")}>官方下载（约 220 MB）</button>
      <button type="button" className={buttonStyle} disabled={!!action}
        onClick={() => void select("compatible")}>兼容下载（国内镜像 · 220 MB）</button>
      <button type="button" className={buttonStyle} disabled={!!action} onClick={() => void select("pick")}>选择本地引擎目录</button>
      {downloading && <button type="button" className={buttonStyle} disabled={cancelling}
        onClick={() => void cancel()}>{cancelling ? "正在取消…" : "取消下载"}</button>}
      {directory && !downloading && <button type="button" className={`${buttonStyle} text-red-800`}
        disabled={!!action || confirmDelete} onClick={() => {
          setClearCache(false);
          setConfirmDelete(true);
        }}>卸载引擎</button>}
      <button type="button" className={buttonStyle}
        onClick={() => void commands.openAivisWebsite(false).catch((failure) => setStatus(errorMessage(failure)))}>官网</button>
      <button type="button" className={buttonStyle}
        onClick={() => void commands.openAivisWebsite(true).catch((failure) => setStatus(errorMessage(failure)))}>发布页</button>
    </div>
    {directory && external && <p className="text-slate-600">仅取消关联，不会删除原目录文件。</p>}
    {directory && confirmDelete && <div className="grid gap-2">
      <p>确认卸载 AivisSpeech 引擎？</p>
      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
        <input type="checkbox" checked={clearCache} disabled={!!action}
          onChange={(event) => setClearCache(event.target.checked)} />
        同时清理 AivisSpeech 默认声线与 BERT 模型缓存（约 1.2 GB）
      </label>
      {clearCache && <p className="text-slate-600">缓存目录内已导入的声线也会一并清理。</p>}
      <div className="flex gap-2">
        <button type="button" className={`${buttonStyle} text-red-800`} disabled={!!action}
          onClick={() => void remove()}>{action === "delete" ? "正在卸载…" : "确认卸载"}</button>
        <button type="button" className={buttonStyle} disabled={!!action}
          onClick={() => setConfirmDelete(false)}>取消</button>
      </div>
    </div>}
    {downloading && <div className="grid gap-1">
      <span role="status">{downloadLabel[progress?.phase ?? "resolving"]}
        {progress?.phase === "downloading" && ` ${formatSize(downloaded)}${total ? ` / ${formatSize(total)}` : ""}`}
      </span>
      <progress aria-label="AivisSpeech 便携包下载进度" className="w-full accent-teal-800"
        max={total || 1} value={progress?.phase === "downloading" && total ? downloaded : undefined} />
    </div>}
    {status && <p role="status" className="text-slate-700">{status}</p>}
  </section>;
}
