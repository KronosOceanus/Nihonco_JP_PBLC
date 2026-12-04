import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type AivisDownloadProgress, type AivisStatus, type TtsConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle } from "./PathPicker";
import { formatSize } from "./VoiceAssets";

const buttonStyle = fieldStyle + " bg-white disabled:opacity-40";
export const aivisDefaultUrl = "http://127.0.0.1:10101";
export const aivisModelDropId = "aivis-model-drop";
export const isAivmxPath = (path: string) => /\.aivmx$/i.test(path);

const phaseLabel = {
  stopped: "已停止",
  starting: "正在启动…",
  running: "运行中",
  failed: "启动或运行失败",
};

export function AivisSpeechPanel({ config, externalUrl, onChange, refreshSpeakers }: {
  config: TtsConfig_Serialize["aivis"];
  externalUrl: string;
  onChange: (patch: Partial<TtsConfig_Serialize>) => void;
  refreshSpeakers: (url: string, builtin: boolean) => Promise<void>;
}) {
  const [status, setStatus] = useState<AivisStatus>();
  const [operation, setOperation] = useState<"start" | "stop">();
  const [engineError, setEngineError] = useState("");
  const [modelStatus, setModelStatus] = useState("");
  const [importing, setImporting] = useState(false);
  const [dragging, setDragging] = useState(false);
  const importBusy = useRef(false);
  const engineOperation = useRef(0);
  const logOutput = useRef<HTMLPreElement>(null);
  const externalUrlRef = useRef(externalUrl);
  externalUrlRef.current = externalUrl;
  const port = config.port;
  const managedUrl = `http://127.0.0.1:${port}`;
  const validPort = Number.isInteger(port) && port >= 1 && port <= 65535;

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
    if (runningEndpoint && externalUrl &&
      externalUrl.replace(/\/$/, "").replace("://localhost:", "://127.0.0.1:") === runningEndpoint) {
      void refreshSpeakers(externalUrl, false);
    }
  }, [runningEndpoint, externalUrl, refreshSpeakers]);

  async function toggleEngine(action: "start" | "stop") {
    const revision = ++engineOperation.current;
    setOperation(action);
    setEngineError("");
    try {
      if (action === "start") {
        const next = await commands.startAivisEngine(config);
        if (revision !== engineOperation.current) return;
        setStatus(next);
        if (next.phase === "running" && next.endpoint === managedUrl) onChange({ externalUrl: managedUrl });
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
        {engineError || status?.message || (status ? phaseLabel[status.phase] : "正在读取状态…")}
        {status?.phase === "running" && ` · ${status.endpoint} · v${status.version}`}
      </span>
      {status?.phase === "starting" || status?.phase === "running" || operation === "start"
        ? <button type="button" className={buttonStyle} disabled={operation === "stop"}
            onClick={() => void toggleEngine("stop")}>停止引擎</button>
        : <button type="button" className={buttonStyle} disabled={operation === "stop" || importing || !config.engineDir || !validPort}
            onClick={() => void toggleEngine("start")}>启动引擎</button>}
      <button type="button" className={buttonStyle}
        onClick={() => document.getElementById("aivis-resources")?.scrollIntoView({ behavior: "smooth" })}>
        前往资源中心
      </button>
    </div>
    {(status?.phase === "starting" || status?.phase === "failed") && logs && (
      <pre ref={logOutput} aria-label="AivisSpeech 引擎日志" tabIndex={0}
        className="max-h-48 min-w-0 overflow-auto whitespace-pre-wrap break-all rounded bg-slate-100 p-2 text-xs">{logs}</pre>
    )}
    <div className="flex flex-wrap items-center gap-3">
      <label className="flex items-center gap-2">端口
        <input className={`${fieldStyle} w-24`} type="number" min={1} max={65535} step={1} required
          value={port || ""} onChange={(event) => {
            const nextPort = event.target.valueAsNumber || 0;
            onChange({
              aivis: { ...config, port: nextPort },
              ...(config.autoStart && nextPort >= 1 && nextPort <= 65535
                ? { externalUrl: `http://127.0.0.1:${nextPort}` } : {}),
            });
          }} />
      </label>
      <label className="inline-flex items-center gap-2">
        <input type="checkbox" checked={config.useGpu}
          onChange={(event) => onChange({ aivis: { ...config, useGpu: event.target.checked } })} />
        使用 GPU
      </label>
      <label className="inline-flex items-center gap-2">
        <input type="checkbox" checked={config.autoStart} disabled={!validPort}
          onChange={(event) => onChange({
            aivis: { ...config, autoStart: event.target.checked },
            ...(event.target.checked ? { externalUrl: managedUrl } : {}),
          })} />
        使用此地址时自动启动
      </label>
    </div>
    <p className="break-all text-slate-600">{config.engineDir || "请在资源中心下载便携版或选择已解压的引擎目录。"}</p>
    <div id={aivisModelDropId}
      className={`grid justify-items-start gap-2 rounded-lg border-2 border-dashed p-4 ${dragging
        ? "border-teal-600 bg-teal-100" : "border-slate-300 bg-slate-50"}`}>
      <p className="font-medium">拖入 .aivmx 声线模型</p>
      <p className="text-slate-600">可在启动前预置声线。连接本机 AivisSpeech 后，导入会立即安装并刷新声线列表。</p>
      <button type="button" className={buttonStyle} disabled={importing}
        onClick={() => void importModels([null])}>{importing ? "正在安装…" : "选择 .aivmx 文件"}</button>
      {modelStatus && <p role="status">{modelStatus}</p>}
    </div>
  </fieldset>;
}

const downloadLabel = {
  resolving: "正在查找官方便携包…",
  downloading: "正在下载…",
  extracting: "正在解压…",
};

export function AivisSpeechResources({ directory, onDirectory }: {
  directory: string | null;
  onDirectory: (directory: string) => void;
}) {
  const [action, setAction] = useState<"pick" | "download">();
  const [progress, setProgress] = useState<AivisDownloadProgress>();
  const [status, setStatus] = useState("");
  const [cancelling, setCancelling] = useState(false);

  useEffect(() => {
    const listener = listen<AivisDownloadProgress>("aivis-download-progress", ({ payload }) => setProgress(payload));
    void listener.catch((failure) => setStatus(errorMessage(failure)));
    return () => { void listener.then((unlisten) => unlisten(), () => undefined); };
  }, []);

  async function select(source: "pick" | "download") {
    setAction(source);
    setProgress(undefined);
    setStatus("");
    try {
      const directory = source === "pick" ? await commands.pickAivisEngineDirectory() : await commands.downloadAivisEngine();
      if (directory) {
        onDirectory(directory);
        setStatus("引擎目录已选定，请应用语音设置以保存。");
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

  const downloading = action === "download";
  const total = progress?.totalBytes ?? 0;
  const downloaded = progress?.downloadedBytes ?? 0;

  return <section id="aivis-resources" aria-labelledby="aivis-resources-heading"
    className="mt-3 grid scroll-mt-16 gap-2 rounded-xl border border-slate-200 bg-white p-4 text-sm">
    <h3 id="aivis-resources-heading" className="font-semibold">AivisSpeech Engine</h3>
    <p className="text-slate-600">Windows x64 日语配音引擎。下载后可在「语音设置」的外部配音模式中启动。</p>
    {directory && <p className="break-all text-slate-700">{directory}</p>}
    <div className="flex flex-wrap gap-2">
      <button type="button" className={buttonStyle} disabled={!!action} onClick={() => void select("download")}>下载官方便携版</button>
      <button type="button" className={buttonStyle} disabled={!!action} onClick={() => void select("pick")}>选择本地引擎目录</button>
      {downloading && <button type="button" className={buttonStyle} disabled={cancelling}
        onClick={() => void cancel()}>{cancelling ? "正在取消…" : "取消下载"}</button>}
      <button type="button" className={buttonStyle}
        onClick={() => void commands.openAivisWebsite(false).catch((failure) => setStatus(errorMessage(failure)))}>官网</button>
      <button type="button" className={buttonStyle}
        onClick={() => void commands.openAivisWebsite(true).catch((failure) => setStatus(errorMessage(failure)))}>发布页</button>
    </div>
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
