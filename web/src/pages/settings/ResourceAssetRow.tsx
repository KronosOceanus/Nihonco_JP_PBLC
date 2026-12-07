import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useRef, useState } from "react";
import { commands, type AppConfig_Serialize, type AssetManifestItem } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle } from "./PathPicker";
import {
  ASSET_META,
  formatApproxSize,
  formatMiddleEllipsis,
  isNetworkErrorMessage,
  summarizeDownloadError,
} from "./resourceCatalog";
import { formatSize, type VoiceAssets } from "./VoiceAssets";

const ghostButton = "inline-flex items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 py-1 text-xs font-medium text-slate-700 hover:bg-slate-50 disabled:opacity-40 cursor-pointer";
const primaryOutline = "inline-flex items-center gap-1 rounded-md border border-teal-700/50 bg-white px-2.5 py-1 text-xs font-medium text-teal-800 hover:bg-teal-50 disabled:opacity-40 cursor-pointer";
const primarySolid = "inline-flex items-center gap-1 rounded-md border border-teal-800 bg-teal-800 px-2.5 py-1 text-xs font-medium text-white hover:bg-teal-900 disabled:opacity-40 cursor-pointer";

function StatusDot({ state }: { state: "notInstalled" | "installed" | "downloading" | "error" | "failed" }) {
  if (state === "installed") {
    return <span className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-teal-800 text-white" aria-label="已安装">
      <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M2.5 6.3 5 8.8 9.5 3.5" />
      </svg>
    </span>;
  }
  if (state === "downloading") {
    return <span className="inline-flex h-4 w-4 shrink-0 items-center justify-center text-teal-700" aria-label="下载中">
      <svg className="animate-spin" width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
        <circle cx="8" cy="8" r="6" stroke="currentColor" strokeWidth="2" strokeOpacity="0.25" />
        <path d="M14 8a6 6 0 0 0-6-6" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
      </svg>
    </span>;
  }
  if (state === "error") {
    return <span className="inline-flex h-4 w-4 shrink-0 items-center justify-center text-amber-600" aria-label="需重新安装">
      <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
        <path d="M8 2 14.5 13.5h-13L8 2Zm-.75 4.2v3.6h1.5V6.2h-1.5Zm0 4.6v1.5h1.5v-1.5h-1.5Z" />
      </svg>
    </span>;
  }
  if (state === "failed") {
    return <span className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-red-800 text-white" aria-label="失败">
      <svg width="9" height="9" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
        <path d="M3 3l6 6M9 3 3 9" />
      </svg>
    </span>;
  }
  return <span className="inline-block h-3.5 w-3.5 shrink-0 rounded-full border-2 border-slate-300" aria-label="未安装" />;
}

export function ResourceAssetRow({
  item,
  resources,
  inUse,
  compact,
  v1WhisperCandidate,
  onDeleted,
  onOpenDirectory,
  onRevealAnchor,
  onNetworkError,
  onDownloadWithDeps,
}: {
  item: AssetManifestItem;
  resources: VoiceAssets;
  inUse?: boolean;
  compact?: boolean;
  v1WhisperCandidate?: string | null;
  onDeleted: (config: AppConfig_Serialize) => void;
  onOpenDirectory: (subdir: string | null) => Promise<void>;
  onRevealAnchor: (targetId: string) => void;
  onNetworkError?: () => void;
  onDownloadWithDeps?: (item: AssetManifestItem, termsAccepted: boolean) => Promise<void>;
}) {
  const meta = ASSET_META[item.id];
  const [menuOpen, setMenuOpen] = useState(false);
  const [showDetails, setShowDetails] = useState(false);
  const [terms, setTerms] = useState(false);
  const [importing, setImporting] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [copiedNotice, setCopiedNotice] = useState(false);
  const [transientNotice, setTransientNotice] = useState<string>();
  const [localError, setLocalError] = useState("");
  const menuRef = useRef<HTMLDivElement>(null);

  const download = resources.downloads[item.id];
  const downloading = download?.running ?? false;
  const progress = download?.progress;
  const installed = item.status === "installed";
  const needsReinstall = item.status === "error";
  const failed = Boolean(localError || (download?.failed && !downloading));
  const errorText = localError || (download?.failed ? download.message ?? "" : "");
  const removable = installed || (item.kind === "cudaPack" && needsReinstall);
  const downloadable = Boolean(item.sha256 || item.kind === "cudaPack");
  const supportsImport = meta?.supportsLocalImport ?? false;

  const totalBytes = progress?.totalBytes ?? item.sizeBytes ?? 0;
  const downloadedBytes = progress?.downloadedBytes ?? 0;
  const pct = totalBytes > 0 ? Math.min(100, Math.round((downloadedBytes / totalBytes) * 100)) : 0;
  const stage = progress?.stage;
  const indeterminate = stage === "verifying" || stage === "extracting" || stage === "complete" || totalBytes === 0;

  useEffect(() => { if (!downloading) setCancelling(false); }, [downloading]);

  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (event: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) setMenuOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setMenuOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [menuOpen]);

  useEffect(() => {
    if (!confirmDelete) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setConfirmDelete(false);
    };
    const timer = window.setTimeout(() => setConfirmDelete(false), 5000);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [confirmDelete]);

  useEffect(() => {
    if (failed && isNetworkErrorMessage(errorText)) onNetworkError?.();
  }, [failed, errorText, onNetworkError]);

  async function startDownload() {
    if (downloading || importing || deleting) return;
    setLocalError("");
    setTransientNotice(undefined);
    if (onDownloadWithDeps) {
      await onDownloadWithDeps(item, terms);
    } else {
      await resources.download(item, terms);
    }
  }

  async function cancelDownload() {
    setCancelling(true);
    setLocalError("");
    try {
      if (!await commands.cancelAssetDownload(item.id)) setCancelling(false);
    } catch (failure) {
      setLocalError(errorMessage(failure));
      setCancelling(false);
    }
  }

  async function browseAndImport() {
    setMenuOpen(false);
    try {
      const selected = await openFileDialog({
        title: `选择 ${meta?.shortName ?? item.name} 的本地文件`,
        multiple: false,
        filters: meta?.importExtensions
          ? [{ name: meta.importFilterName ?? "资源文件", extensions: meta.importExtensions }]
          : undefined,
      });
      if (typeof selected === "string" && selected) {
        await importFile(selected);
      }
    } catch (failure) {
      setLocalError(errorMessage(failure));
    }
  }

  async function importFile(path: string) {
    if (importing || downloading || deleting) return;
    setImporting(true);
    setLocalError("");
    setTransientNotice(undefined);
    try {
      const result = await commands.importLocalAssetReport(item.id, path);
      if (result.reloadError) {
        setLocalError(`已导入，但引擎重载失败：${result.reloadError}`);
      } else {
        setTransientNotice("已导入并就绪");
        window.setTimeout(() => setTransientNotice(undefined), 3000);
      }
    } catch (failure) {
      setLocalError(errorMessage(failure));
    } finally {
      await resources.refresh();
      setImporting(false);
    }
  }

  async function removeAsset() {
    if (importing || downloading || deleting || !removable) return;
    setDeleting(true);
    setLocalError("");
    try {
      const config = await commands.deleteAsset(item.id);
      onDeleted(config);
      setConfirmDelete(false);
      setTransientNotice(`已删除，释放 ${formatApproxSize(item.sizeBytes).replace(/^约\s*/, "")}`);
      window.setTimeout(() => setTransientNotice(undefined), 3000);
    } catch (failure) {
      setLocalError(errorMessage(failure));
    } finally {
      await resources.refresh();
      setDeleting(false);
    }
  }

  async function copyPath() {
    setMenuOpen(false);
    if (!item.localPath) return;
    try {
      await navigator.clipboard.writeText(item.localPath);
      setCopiedNotice(true);
      window.setTimeout(() => setCopiedNotice(false), 1500);
    } catch (failure) {
      setLocalError(`复制失败：${errorMessage(failure)}`);
    }
  }

  const dotState = downloading
    ? "downloading"
    : failed
      ? "failed"
      : needsReinstall
        ? "error"
        : installed
          ? "installed"
          : "notInstalled";

  const speedText = progress?.speedBps && progress.speedBps > 0
    ? `${(progress.speedBps / (1024 * 1024)).toFixed(1)} MB/s`
    : null;
  const etaSecs = progress?.speedBps && progress.speedBps > 0 && totalBytes > downloadedBytes
    ? Math.ceil((totalBytes - downloadedBytes) / progress.speedBps)
    : null;

  const sizeLabel = item.kind === "cudaPack"
    ? "1.73 GB · 解压 2.60 GB"
    : formatApproxSize(item.sizeBytes);

  const hasSecondLine =
    downloading
    || importing
    || failed
    || needsReinstall
    || confirmDelete
    || Boolean(transientNotice)
    || (!installed && (Boolean(v1WhisperCandidate) || Boolean(meta?.summary)))
    || (!installed && item.requiresTermsAccept)
    || showDetails;

  const hasMenuItems =
    (installed && Boolean(item.localPath))
    || (!installed && supportsImport)
    || (!installed && Boolean(v1WhisperCandidate) && downloadable)
    || (installed && downloadable)
    || removable
    || Boolean(errorText);

  return (
    <li
      id={item.id}
      tabIndex={-1}
      className={`relative scroll-mt-6 border-t border-slate-100 first:border-t-0 outline-none ${compact ? "py-2.5" : installed && !hasSecondLine ? "py-2.5" : "py-3"}`}
    >
      <div className="flex items-center gap-2.5">
        <StatusDot state={dotState} />
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-0.5">
          <span className="font-medium text-slate-900">{meta?.shortName ?? item.name}</span>
          {meta?.badge && (
            <span className={`rounded px-1.5 py-0.5 text-[11px] font-medium ${
              meta.badge.tone === "primary"
                ? "bg-teal-50 text-teal-800"
                : "bg-slate-100 text-slate-600"
            }`}>{meta.badge.label}</span>
          )}
          {copiedNotice && <span role="status" className="text-xs text-teal-800">已复制</span>}
        </div>
        <span className="shrink-0 text-xs tabular-nums text-slate-500">{sizeLabel}</span>

        <div className="flex shrink-0 items-center gap-1.5">
          {confirmDelete ? (
            <div className="flex items-center gap-1.5 text-xs">
              <span className="text-slate-700">确定删除？</span>
              <button type="button" className="cursor-pointer font-medium text-red-800 hover:underline disabled:opacity-40"
                disabled={deleting} onClick={() => void removeAsset()}>{deleting ? "删除中…" : "删除"}</button>
              <button type="button" className="cursor-pointer text-slate-600 hover:underline disabled:opacity-40"
                disabled={deleting} onClick={() => setConfirmDelete(false)}>取消</button>
            </div>
          ) : downloading ? (
            <button type="button" className="cursor-pointer px-1.5 py-0.5 text-xs font-medium text-slate-600 hover:text-slate-900 disabled:opacity-40"
              disabled={cancelling || stage === "complete"} onClick={() => void cancelDownload()}>
              {cancelling ? "取消中…" : "取消"}
            </button>
          ) : installed ? (
            inUse ? (
              <span className="rounded-full bg-teal-50 px-2 py-0.5 text-xs font-medium text-teal-800"
                title={item.localPath ? formatMiddleEllipsis(item.localPath) : undefined}>
                使用中
              </span>
            ) : (
              <span className="px-1 text-xs text-slate-500"
                title={item.localPath ? formatMiddleEllipsis(item.localPath) : undefined}>
                已安装
              </span>
            )
          ) : v1WhisperCandidate ? (
            <button type="button" className={primarySolid} disabled={importing || deleting}
              onClick={() => void importFile(v1WhisperCandidate)}>
              {importing ? "复用中…" : "复用 V1 模型"}
            </button>
          ) : needsReinstall && downloadable ? (
            <button type="button" className={primaryOutline}
              disabled={importing || deleting || !resources.listenerReady || (item.requiresTermsAccept && !terms)}
              onClick={() => void startDownload()}>
              重新安装
            </button>
          ) : failed && downloadable ? (
            <button type="button" className={primaryOutline}
              disabled={importing || deleting || !resources.listenerReady || (item.requiresTermsAccept && !terms)}
              onClick={() => void startDownload()}>
              重试
            </button>
          ) : downloadable ? (
            <button type="button" className={primaryOutline}
              disabled={importing || deleting || !resources.listenerReady || (item.requiresTermsAccept && !terms)}
              onClick={() => void startDownload()}>
              下载
            </button>
          ) : null}

          {!confirmDelete && hasMenuItems && (
            <div ref={menuRef} className="relative">
              <button
                type="button"
                aria-label={`${meta?.shortName ?? item.name} 更多操作`}
                aria-expanded={menuOpen}
                aria-haspopup="menu"
                disabled={downloading || importing || deleting}
                onClick={() => setMenuOpen((open) => !open)}
                className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-slate-500 hover:bg-slate-100 hover:text-slate-800 disabled:opacity-35"
              >
                ⋯
              </button>
              {menuOpen && (
                <div role="menu" className="absolute right-0 top-8 z-20 min-w-36 rounded-lg border border-slate-200 bg-white py-1 text-xs shadow-lg">
                  {!installed && v1WhisperCandidate && downloadable && (
                    <button type="button" role="menuitem" className="block w-full cursor-pointer px-3 py-1.5 text-left text-slate-700 hover:bg-slate-50"
                      onClick={() => { setMenuOpen(false); void startDownload(); }}>
                      直接下载
                    </button>
                  )}
                  {supportsImport && (
                    <button type="button" role="menuitem" className="block w-full cursor-pointer px-3 py-1.5 text-left text-slate-700 hover:bg-slate-50"
                      onClick={() => void browseAndImport()}>
                      从本地导入{meta?.importExtensions ? `（.${meta.importExtensions.join(" / .")}）` : "…"}
                    </button>
                  )}
                  {installed && item.localPath && (
                    <button type="button" role="menuitem" className="block w-full cursor-pointer px-3 py-1.5 text-left text-slate-700 hover:bg-slate-50"
                      onClick={() => void copyPath()}>
                      复制路径
                    </button>
                  )}
                  {installed && (
                    <button type="button" role="menuitem" className="block w-full cursor-pointer px-3 py-1.5 text-left text-slate-700 hover:bg-slate-50"
                      onClick={() => { setMenuOpen(false); void onOpenDirectory(meta?.openDirSubdir ?? null); }}>
                      打开所在目录
                    </button>
                  )}
                  {installed && downloadable && (
                    <button type="button" role="menuitem" className="block w-full cursor-pointer px-3 py-1.5 text-left text-slate-700 hover:bg-slate-50"
                      onClick={() => { setMenuOpen(false); void startDownload(); }}>
                      重新下载
                    </button>
                  )}
                  <button type="button" role="menuitem" className="block w-full cursor-pointer px-3 py-1.5 text-left text-slate-700 hover:bg-slate-50"
                    onClick={() => { setMenuOpen(false); setShowDetails((v) => !v); }}>
                    {showDetails ? "隐藏详情" : "详情"}
                  </button>
                  {removable && (
                    <button type="button" role="menuitem" className="block w-full cursor-pointer px-3 py-1.5 text-left text-red-800 hover:bg-red-50"
                      onClick={() => { setMenuOpen(false); setConfirmDelete(true); }}>
                      删除…
                    </button>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {hasSecondLine && (
        <div className="mt-1 space-y-1.5 pl-6.5 text-xs">
          {downloading ? (
            <p className="tabular-nums text-slate-600" role="status">
              {stage === "verifying"
                ? "正在校验…"
                : stage === "extracting"
                  ? "正在解压…"
                  : stage === "complete"
                    ? "正在应用…"
                    : progress
                      ? `${pct}% · ${formatSize(downloadedBytes)} / ${formatSize(totalBytes)}${speedText ? ` · ${speedText}` : ""}${etaSecs ? ` · 约剩 ${etaSecs} 秒` : ""}`
                      : "正在连接…"}
            </p>
          ) : importing ? (
            <p className="text-slate-600" role="status">正在校验并导入本地文件…</p>
          ) : confirmDelete && (inUse || meta?.deleteWarning) ? (
            <p className="text-amber-700" role="status">
              {meta?.deleteWarning ?? "该资源当前正在使用，删除后对应功能将暂时不可用。"}
            </p>
          ) : failed ? (
            <p className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-red-800" role="status">
              <span>{summarizeDownloadError(errorText)}</span>
              {isNetworkErrorMessage(errorText) && (
                <button type="button" className="cursor-pointer font-medium text-teal-800 underline"
                  onClick={() => onRevealAnchor("network")}>检查下载网络</button>
              )}
            </p>
          ) : needsReinstall ? (
            <p className="text-amber-700" role="status">文件不完整或版本不匹配，请重新安装。</p>
          ) : transientNotice ? (
            <p className="text-teal-800" role="status">{transientNotice}</p>
          ) : !installed && v1WhisperCandidate ? (
            <p className="text-teal-800">发现 V1 中的同款模型，可直接复用，无需重新下载。</p>
          ) : !installed && meta?.summary ? (
            <p className="text-slate-500">{meta.summary}</p>
          ) : null}

          {!installed && !downloading && item.requiresTermsAccept && (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 pt-0.5">
              {item.termsUrl && (
                <a href={item.termsUrl} title={item.termsUrl} className="text-teal-800 underline"
                  onClick={(event) => {
                    event.preventDefault();
                    void openUrl(item.termsUrl!).catch((failure) => setLocalError(errorMessage(failure)));
                  }}>
                  {item.kind === "cudaPack" ? "NVIDIA CUDA 许可条款 ↗" : "角色使用条款 ↗"}
                </a>
              )}
              <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-1.5 text-slate-700">
                <input type="checkbox" checked={terms} onChange={(event) => setTerms(event.target.checked)} />
                我已阅读并同意使用条款
              </label>
            </div>
          )}

          {showDetails && (
            <div className="rounded-md bg-slate-50 p-2 font-mono text-[11px] text-slate-600 space-y-1">
              <p>ID: {item.id}</p>
              {item.localPath && <p className="break-all">路径: {item.localPath}</p>}
              {errorText && <p className="break-all text-red-800">错误详情: {errorText}</p>}
            </div>
          )}
        </div>
      )}

      {downloading && (
        <div className="pointer-events-none absolute inset-x-0 bottom-0 h-0.5 overflow-hidden bg-slate-100">
          <div
            className={`h-full bg-teal-700 transition-[width] duration-300 ease-linear ${indeterminate ? "w-1/3 animate-pulse" : ""}`}
            style={indeterminate ? undefined : { width: `${pct}%` }}
          />
        </div>
      )}
    </li>
  );
}

export { ghostButton, fieldStyle };
