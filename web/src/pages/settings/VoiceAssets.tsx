import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type AssetManifestItem, type DownloadProgressEvent_Serialize, type VoicePersonaInfo } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle } from "./PathPicker";

type Download = { running: boolean; progress?: DownloadProgressEvent_Serialize; message?: string; failed?: boolean };

export function useVoiceAssets(refreshHealth: () => Promise<void>) {
  const [assets, setAssets] = useState<AssetManifestItem[]>([]);
  const [personas, setPersonas] = useState<VoicePersonaInfo[]>([]);
  const [scanStatus, setScanStatus] = useState("正在扫描本地资源…");
  const [assetsScanned, setAssetsScanned] = useState(false);
  const [listenerReady, setListenerReady] = useState(false);
  const [downloads, setDownloads] = useState<Record<string, Download | undefined>>({});
  const running = useRef(new Set<string>());
  const scanRevision = useRef(0);

  const scan = useCallback(async () => {
    const revision = ++scanRevision.current;
    try {
      const result = await commands.listAssetManifest();
      if (scanRevision.current !== revision) return;
      setAssets(result);
      setAssetsScanned(true);
      setScanStatus("");
    } catch (failure) {
      if (scanRevision.current === revision) setScanStatus(errorMessage(failure));
    }
  }, []);

  useEffect(() => {
    let active = true;
    const subscription = listen<DownloadProgressEvent_Serialize>("asset-download-progress", ({ payload }) => {
      if (active && running.current.has(payload.assetId)) setDownloads((current) => ({
        ...current, [payload.assetId]: { running: true, progress: payload },
      }));
    });
    void subscription.then(() => { if (active) setListenerReady(true); }, (failure) => {
      if (active) setScanStatus(`无法读取下载进度 · ${errorMessage(failure)}`);
    });
    void commands.listVoicePersonas().then((result) => {
      if (active) setPersonas(result);
    }, (failure) => { if (active) setScanStatus(errorMessage(failure)); });
    void scan();
    return () => {
      active = false;
      scanRevision.current++;
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, [scan]);

  async function refresh() {
    await Promise.all([scan(), refreshHealth()]);
  }

  async function download(item: AssetManifestItem, termsAccepted: boolean) {
    if (running.current.has(item.id) || (item.requiresTermsAccept && !termsAccepted)) return;
    running.current.add(item.id);
    setDownloads((current) => ({ ...current, [item.id]: { running: true } }));
    let outcome: Download;
    try {
      const warning = await commands.downloadAsset(item.id, termsAccepted);
      outcome = { running: false, failed: Boolean(warning), message: warning
        ? `资源已保存，引擎加载失败 · ${warning}` : "下载并校验完成" };
    } catch (failure) {
      const error = errorMessage(failure);
      const cancelled = error.includes("download cancelled");
      outcome = { running: false, failed: !cancelled, message: cancelled ? "已取消，可以继续下载" : error };
    }
    await refresh();
    running.current.delete(item.id);
    setDownloads((current) => ({ ...current, [item.id]: outcome }));
  }

  return { assets, assetsScanned, personas, scanStatus, listenerReady, downloads, scan, refresh, download };
}

export type VoiceAssets = ReturnType<typeof useVoiceAssets>;

export function formatSize(bytes: number) {
  return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
}

export function AssetDownloadControls({ item, resources, disabled, label = "下载 / 续传" }: {
  item: AssetManifestItem;
  resources: VoiceAssets;
  disabled?: boolean;
  label?: string;
}) {
  const [terms, setTerms] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [error, setError] = useState("");
  const download = resources.downloads[item.id];
  const downloading = download?.running ?? false;
  const progress = download?.progress;
  const total = progress?.totalBytes ?? item.sizeBytes;
  const downloaded = progress?.downloadedBytes ?? 0;
  const applying = progress?.stage === "complete";
  const button = `${fieldStyle} bg-white disabled:opacity-40`;

  useEffect(() => { if (!downloading) setCancelling(false); }, [downloading]);

  async function cancel() {
    setCancelling(true);
    setError("");
    try {
      if (!await commands.cancelAssetDownload(item.id)) setCancelling(false);
    } catch (failure) {
      setError(errorMessage(failure));
      setCancelling(false);
    }
  }

  return <div className="space-y-2">
    {item.requiresTermsAccept && (
      <div className="flex flex-wrap items-center gap-2">
        {item.termsUrl && <a className="text-teal-800 underline" href={item.termsUrl} title={item.termsUrl} onClick={(event) => {
          event.preventDefault();
          setError("");
          void openUrl(item.termsUrl!).catch((failure) => {
            void navigator.clipboard?.writeText(item.termsUrl!).catch(() => undefined);
            setError(`无法打开浏览器（已尝试复制链接 ${item.termsUrl}）：${errorMessage(failure)}`);
          });
        }}>{item.kind === "cudaPack" ? "NVIDIA CUDA 许可条款" : "角色使用条款"}</a>}
        {item.status !== "installed" && !downloading && <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
          <input type="checkbox" checked={terms} onChange={(event) => setTerms(event.target.checked)} />
          我已阅读并同意使用条款
        </label>}
      </div>
    )}
    {downloading ? <div className="flex flex-wrap items-center gap-2">
      <progress className="min-w-24 flex-1 accent-teal-800" max={total || 1} value={total ? downloaded : undefined}
        aria-label={`${item.name} 下载进度`} />
      <span className="tabular-nums text-slate-700">{cancelling ? "正在取消…" : applying ? "正在应用…" :
        progress?.stage === "extracting" ? "正在解压…" : progress?.stage === "verifying" ? "正在校验…" :
        progress && total ? `${formatSize(downloaded)} / ${formatSize(total)}` : "正在连接…"}</span>
      <button type="button" className={button} disabled={cancelling || applying} onClick={() => void cancel()}>取消</button>
    </div> : (item.sha256 || item.kind === "cudaPack") && item.status !== "installed" && (
      <button type="button" className={button}
        disabled={disabled || !resources.listenerReady || (item.requiresTermsAccept && !terms)}
        onClick={() => { setError(""); void resources.download(item, terms); }}>{label}</button>
    )}
    {(error || download?.message) && <p role="status" className={error || download?.failed ? "text-red-800" : "text-slate-700"}>
      {error || download?.message}
    </p>}
  </div>;
}
