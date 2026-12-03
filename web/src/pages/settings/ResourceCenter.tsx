import { useCallback, useEffect, useState } from "react";
import { commands, type AssetManifestItem, type AssetPathsDto_Serialize, type DroppedImportReport_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { BrowseButton, fieldStyle } from "./PathPicker";
import { ResourceDropZone } from "./ResourceDropZone";
import { AssetDownloadControls, formatSize, type VoiceAssets } from "./VoiceAssets";

const assetStatuses = {
  notInstalled: "未安装", downloading: "下载中", installed: "已安装", error: "需要重新安装",
};
const actionStyle = fieldStyle + " bg-white disabled:opacity-40";

function CopyPathButton({ path }: { path: string }) {
  const [status, setStatus] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(path);
      setStatus("路径已复制");
    } catch (failure) {
      setStatus(`复制失败 · ${errorMessage(failure)}`);
    }
  }
  return <>
    <button type="button" className={`${actionStyle} shrink-0 text-xs`} onClick={() => void copy()}>复制路径</button>
    {status && <span role="status" className="text-xs text-slate-600">{status}</span>}
  </>;
}

function AssetRow({ item, resources, v1WhisperCandidate }: {
  item: AssetManifestItem;
  resources: VoiceAssets;
  v1WhisperCandidate?: string | null;
}) {
  const [importing, setImporting] = useState(false);
  const [status, setStatus] = useState<{ text: string; failed?: boolean }>();
  const downloading = resources.downloads[item.id]?.running ?? false;
  const installed = item.status === "installed";
  const statusLabel = installed && item.kind === "voicevoxVvm" ? "已下载" : assetStatuses[item.status];

  async function importFile(path: string) {
    if (importing || downloading) return;
    setImporting(true);
    setStatus(undefined);
    try {
      const warning = await commands.importLocalAsset(item.id, path);
      const copied = "已复制到 Nihonco 本地资源目录，可安心删除原文件。";
      setStatus(warning ? { text: `${copied}引擎加载失败 · ${warning}`, failed: true } : { text: copied });
    } catch (failure) {
      setStatus({ text: errorMessage(failure), failed: true });
    } finally {
      await resources.refresh();
      setImporting(false);
    }
  }

  return <li className="space-y-2 rounded-lg border border-slate-200 p-3">
    <div className="flex flex-wrap items-baseline justify-between gap-x-3">
      <h3 className="font-medium">{item.name}</h3>
      <span className={item.status === "error" ? "text-red-800" : "text-slate-600"}>
        {item.sizeBytes ? `${formatSize(item.sizeBytes)} · ` : ""}{downloading ? "下载中" : statusLabel}
      </span>
    </div>
    {installed && item.localPath && <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-600">
      <span className="break-all">{item.localPath}</span>
      <CopyPathButton key={item.localPath} path={item.localPath} />
    </div>}
    {!installed && v1WhisperCandidate && <button type="button"
      className="rounded-md border border-teal-200 bg-teal-50 px-2 py-1 font-medium text-teal-950 disabled:opacity-40"
      disabled={importing || downloading} onClick={() => void importFile(v1WhisperCandidate)}>
      检测到 V1 已有 Whisper 模型，一键复用
    </button>}
    <AssetDownloadControls item={item} resources={resources} disabled={importing} />
    <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
      <BrowseButton options={{ title: `选择 ${item.name} 的本地文件` }} disabled={importing || downloading}
        onSelect={importFile} onError={(text) => setStatus({ text, failed: true })}>
        {importing ? "正在导入…" : "本地已有？浏览导入…"}
      </BrowseButton>
      <span className="text-xs text-slate-600">仅在本地已有资源文件时点击浏览导入</span>
    </div>
    {status && <p role="status" className={status.failed ? "text-red-800" : "text-slate-700"}>{status.text}</p>}
  </li>;
}

export function ResourceCenter({ resources, dragging, dropBusy, dropReport }: {
  resources: VoiceAssets;
  dragging?: boolean;
  dropBusy?: boolean;
  dropReport?: DroppedImportReport_Serialize | null;
}) {
  const [paths, setPaths] = useState<AssetPathsDto_Serialize>();
  const [pathsError, setPathsError] = useState("");
  const [openError, setOpenError] = useState("");
  const loadPaths = useCallback(async () => {
    try {
      setPaths(await commands.getAssetPaths());
      setPathsError("");
    } catch (failure) {
      setPathsError(errorMessage(failure));
    }
  }, []);
  useEffect(() => { void loadPaths(); }, [loadPaths]);

  async function openDirectory(subdir: string | null) {
    setOpenError("");
    try {
      await commands.openModelsDir(subdir);
    } catch (failure) {
      setOpenError(errorMessage(failure));
    }
  }

  const rows = (kind: AssetManifestItem["kind"]) => resources.assets.filter((item) => item.kind === kind)
    .map((item) => <AssetRow key={item.id} item={item} resources={resources}
      v1WhisperCandidate={item.id === "whisper-ggml-small-q5_1" ? paths?.v1WhisperCandidate : undefined} />);
  return <section id="resources" aria-labelledby="resources-heading" className="rounded-xl bg-white p-4 border border-slate-200">
    <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
      <h2 id="resources-heading" className="font-semibold">资源中心</h2>
      <button type="button" className={actionStyle} onClick={() => void Promise.all([resources.refresh(), loadPaths()])}>重新扫描</button>
    </div>
    <div className="mb-3 flex flex-wrap items-center gap-x-2 gap-y-1 rounded-lg bg-slate-50 p-2 text-sm">
      <span className="font-medium">默认资源存放位置</span>
      <span className="min-w-0 flex-1 break-all text-slate-600">{paths?.modelsDir ?? (pathsError ? "路径读取失败" : "读取中…")}</span>
      <button type="button" className={`${actionStyle} shrink-0 text-xs`} onClick={() => void openDirectory(null)}>一键打开存放位置</button>
      {paths && <CopyPathButton key={paths.modelsDir} path={paths.modelsDir} />}
    </div>
    <div className="mb-3 text-sm">
      <ResourceDropZone title="拖拽一键导入语音与模型资源"
        supportedHint="支持拖入：Whisper 模型（ggml-*.bin / .zip）、VOICEVOX 语音包（*.vvm / .zip），也可直接拖入 Live2D 模型或 Cubism SDK 压缩包。"
        dragging={dragging} busy={dropBusy} report={dropReport} />
    </div>
    {(pathsError || openError) && <p role="status" className="mb-2 text-sm text-red-800">{pathsError || openError}</p>}
    {resources.scanStatus && <p role="status" className="mb-2 text-sm">{resources.scanStatus}</p>}
    <ul className="space-y-2 text-sm">{rows("reazonSpeechModel")}{rows("sherpaOnnxRuntime")}{rows("whisperModel")}</ul>
    <details className="mt-3 rounded-lg border border-slate-200 p-3 text-sm">
      <summary className="cursor-pointer font-medium">角色语音包（VOICEVOX）</summary>
      <button type="button" className={`${actionStyle} my-2`} onClick={() => void openDirectory("vvms")}>一键打开语音包目录</button>
      <ul className="space-y-2">{rows("voicevoxVvm")}</ul>
    </details>
    <details className="mt-3 rounded-lg border border-slate-200 p-3 text-sm">
      <summary className="cursor-pointer font-medium">进阶 / 手动维护</summary>
      <ul className="mt-2 space-y-2">{rows("linderaDict")}{rows("cudaPack")}</ul>
    </details>
  </section>;
}
