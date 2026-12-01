import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { commands, type AssetManifestItem, type DownloadProgressEvent_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";

const assetStatuses = {
  installed: "已安装",
  notInstalled: "未安装",
  error: "校验异常",
  downloading: "下载中",
} satisfies Record<AssetManifestItem["status"], string>;

const fieldStyle = "min-w-0 rounded border border-slate-300 px-2 py-1";
const actionStyle = fieldStyle + " cursor-pointer disabled:cursor-default disabled:opacity-40";

function formatSize(bytes: number) {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function AssetRow({ item, progress, canDownload, onDownloadStart, onChange }: {
  item: AssetManifestItem;
  progress?: DownloadProgressEvent_Serialize;
  canDownload: boolean;
  onDownloadStart: (id: string) => void;
  onChange: () => Promise<void>;
}) {
  const [termsAccepted, setTermsAccepted] = useState(false);
  const [sourcePath, setSourcePath] = useState("");
  const [operation, setOperation] = useState<"download" | "import" | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [message, setMessage] = useState("");
  const [failed, setFailed] = useState(false);
  const busy = useRef(false);
  const downloading = operation === "download";
  const published = downloading && progress?.stage === "complete";
  const downloadLabel = progress && progress.stage !== "complete" && (progress.downloadedBytes ?? 0) > 0
    ? "续传"
    : "下载 / 续传";

  async function run(kind: "download" | "import") {
    if (busy.current || (kind === "download" && item.requiresTermsAccept && !termsAccepted)) return;
    busy.current = true;
    setOperation(kind);
    setFailed(false);
    setMessage("");
    if (kind === "download") onDownloadStart(item.id);
    try {
      const warning = kind === "download"
        ? await commands.downloadAsset(item.id, termsAccepted)
        : await commands.importLocalAsset(item.id, sourcePath.trim());
      setFailed(Boolean(warning));
      setMessage(warning
        ? `资源已保存，引擎加载失败 · ${warning}`
        : kind === "download" ? "下载并校验完成" : "本地导入完成");
    } catch (failure) {
      const error = errorMessage(failure);
      const cancelled = error.includes("download cancelled");
      setFailed(!cancelled);
      setMessage(cancelled ? "已取消，可以继续下载" : error);
    } finally {
      await onChange();
      busy.current = false;
      setOperation(null);
      setCancelling(false);
    }
  }

  async function cancel() {
    setCancelling(true);
    try {
      if (!await commands.cancelAssetDownload(item.id)) setCancelling(false);
    } catch (failure) {
      setCancelling(false);
      setFailed(true);
      setMessage(errorMessage(failure));
    }
  }

  function importFile(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (sourcePath.trim()) void run("import");
  }

  const total = progress?.totalBytes ?? item.sizeBytes;
  const downloaded = progress?.downloadedBytes ?? 0;
  return (
    <li className="space-y-2 rounded-lg border border-slate-200 p-3">
      <div className="flex flex-wrap items-baseline justify-between gap-x-3">
        <h3 className="font-medium">{item.name}</h3>
        <span className={item.status === "error" ? "text-red-800" : "text-slate-600"}>
          {item.sizeBytes ? formatSize(item.sizeBytes) : "体积以本地文件为准"} · {downloading ? "下载中" : assetStatuses[item.status]}
        </span>
      </div>
      {item.localPath && <p className="break-all text-xs text-slate-600">{item.localPath}</p>}
      {item.requiresTermsAccept && (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          {item.termsUrl && <a className="text-teal-800 underline" href={item.termsUrl} target="_blank" rel="noreferrer">角色使用条款</a>}
          {item.status !== "installed" && (
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={termsAccepted} disabled={downloading}
                onChange={(event) => setTermsAccepted(event.target.checked)} />
              我已阅读并同意使用条款
            </label>
          )}
        </div>
      )}
      {downloading ? (
        <div className="flex flex-wrap items-center gap-2">
          <progress className="min-w-24 flex-1 accent-teal-800" max={total || 1}
            value={total ? downloaded : undefined} aria-label={`${item.name} 下载进度`} />
          <span className="tabular-nums text-slate-700">
            {cancelling ? "正在取消…" : published ? "正在应用…" : progress?.stage === "verifying" ? "正在校验…" :
              total ? `${formatSize(downloaded)} / ${formatSize(total)}` : "正在连接…"}
          </span>
          <button type="button" className={actionStyle} disabled={cancelling || published}
            onClick={() => void cancel()}>取消</button>
        </div>
      ) : item.sha256 && item.status !== "installed" && (
        <button type="button" className={actionStyle}
          disabled={operation !== null || !canDownload || (item.requiresTermsAccept && !termsAccepted)}
          onClick={() => void run("download")}>{downloadLabel}</button>
      )}
      <form className="flex flex-wrap items-end gap-2" onSubmit={importFile}>
        <label className="grid min-w-48 flex-1 gap-1">
          本地文件路径
          <input className={fieldStyle} spellCheck={false} value={sourcePath} disabled={operation !== null}
            onChange={(event) => setSourcePath(event.target.value)} placeholder={"C:\\路径\\文件"} />
        </label>
        <button type="submit" className={actionStyle} disabled={operation !== null || !sourcePath.trim()}>
          {operation === "import" ? "正在导入…" : "导入本地文件"}
        </button>
      </form>
      {message && <p role="status" className={failed ? "text-red-800" : "text-slate-700"}>{message}</p>}
    </li>
  );
}

export function ResourceCenter({ refreshHealth }: { refreshHealth: () => Promise<void> }) {
  const [assets, setAssets] = useState<AssetManifestItem[]>([]);
  const [scanStatus, setScanStatus] = useState("正在扫描本地资源…");
  const [listenerError, setListenerError] = useState("");
  const [listenerReady, setListenerReady] = useState(false);
  const [progress, setProgress] = useState<Record<string, DownloadProgressEvent_Serialize | undefined>>({});
  const scanRevision = useRef(0);

  const scan = useCallback(async () => {
    const revision = ++scanRevision.current;
    try {
      const result = await commands.listAssetManifest();
      if (scanRevision.current !== revision) return;
      setAssets(result);
      setScanStatus("");
    } catch (failure) {
      if (scanRevision.current === revision) setScanStatus(errorMessage(failure));
    }
  }, []);

  useEffect(() => {
    let active = true;
    const subscription = listen<DownloadProgressEvent_Serialize>("asset-download-progress", ({ payload }) => {
      if (active) setProgress((current) => ({ ...current, [payload.assetId]: payload }));
    });
    subscription.then(() => {
      if (active) setListenerReady(true);
    }).catch((failure) => {
      if (active) setListenerError(`无法订阅下载进度 · ${errorMessage(failure)}`);
    });
    void scan();
    return () => {
      active = false;
      scanRevision.current++;
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, [scan]);

  async function refreshResources() {
    await Promise.all([scan(), refreshHealth()]);
  }

  return (
    <section id="resources" aria-labelledby="resources-heading" className="rounded-xl bg-white p-4 border border-slate-200">
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <h2 id="resources-heading" className="font-semibold">资源中心</h2>
        <button type="button" className={actionStyle} onClick={() => void refreshResources()}>重新扫描</button>
      </div>
      {scanStatus && <p role="status" className="mb-2 text-sm">{scanStatus}</p>}
      {listenerError && <p role="status" className="mb-2 text-sm text-red-800">{listenerError}</p>}
      <ul className="space-y-3 text-sm">
        {assets.map((item) => (
          <AssetRow key={item.id} item={item} progress={progress[item.id]}
            canDownload={listenerReady} onChange={refreshResources}
            onDownloadStart={(id) => setProgress((current) => ({ ...current, [id]: undefined }))} />
        ))}
      </ul>
    </section>
  );
}
