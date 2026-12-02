import { useState, type FormEvent } from "react";
import { commands, type AssetManifestItem } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, PathField } from "./PathPicker";
import { AssetDownloadControls, formatSize, useVoiceAssets } from "./VoiceAssets";

const assetStatuses = {
  notInstalled: "未安装", downloading: "下载中", installed: "已安装", error: "需要重新安装",
};
const maintenance = {
  linderaDict: { title: "离线分词词典（Lindera IPADIC）", description: "仅用于离线手动替换日语分词词典，帮助点词查词识别单词边界。" },
  cudaPack: { title: "语音识别显卡加速插件（Whisper CUDA）", description: "仅供 NVIDIA 显卡手动切换 CUDA 加速。默认的 Vulkan 加速已可用。" },
};
const actionStyle = fieldStyle + " bg-white disabled:opacity-40";

function AssetRow({ item, resources, refreshHealth }: {
  item: AssetManifestItem;
  resources: ReturnType<typeof useVoiceAssets>;
  refreshHealth: () => Promise<void>;
}) {
  const [sourcePath, setSourcePath] = useState("");
  const [importing, setImporting] = useState(false);
  const [status, setStatus] = useState<{ text: string; failed?: boolean }>();
  const downloading = resources.downloads[item.id]?.running ?? false;
  const advanced = item.kind === "cudaPack" || item.kind === "linderaDict" ? maintenance[item.kind] : undefined;
  const personas = resources.personas.filter((persona) => persona.assetId === item.id);

  async function importFile(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!sourcePath.trim() || importing || downloading) return;
    setImporting(true);
    setStatus(undefined);
    try {
      const warning = await commands.importLocalAsset(item.id, sourcePath.trim());
      setStatus(warning ? { text: `资源已保存，引擎加载失败 · ${warning}`, failed: true } : { text: "本地导入完成" });
    } catch (failure) {
      setStatus({ text: errorMessage(failure), failed: true });
    } finally {
      await Promise.all([resources.scan(), refreshHealth()]);
      setImporting(false);
    }
  }

  return <li className="space-y-2 rounded-lg border border-slate-200 p-3">
    <div className="flex flex-wrap items-baseline justify-between gap-x-3">
      <h3 className="font-medium">{advanced?.title ?? (item.kind === "whisperModel" ? `本地语音识别 · ${item.name}` : item.name)}</h3>
      <span className={item.status === "error" ? "text-red-800" : "text-slate-600"}>
        {item.sizeBytes ? formatSize(item.sizeBytes) : "体积以本地文件为准"} · {downloading ? "下载中" : assetStatuses[item.status]}
      </span>
    </div>
    {advanced && <p className="text-slate-600">{advanced.description}</p>}
    {item.kind === "whisperModel" && <p className="text-slate-600">Whisper 在本机把麦克风录音转成文字。</p>}
    {personas.length > 0 && <ul className="space-y-1 text-slate-700">
      {personas.map((persona) => <li key={persona.speakerName}>
        <strong>{persona.speakerName} · {persona.personaZh}</strong>。{persona.descriptionZh}。
      </li>)}
    </ul>}
    {item.localPath && <p className="break-all text-xs text-slate-600">{item.localPath}</p>}
    <AssetDownloadControls item={item} resources={resources} disabled={importing} />
    <form className="space-y-2" onSubmit={(event) => void importFile(event)}>
      <PathField label="本地文件路径" value={sourcePath} disabled={importing || downloading}
        options={{ title: `选择 ${item.name} 的本地文件` }} onChange={setSourcePath}
        onError={(text) => setStatus({ text, failed: true })} />
      <button type="submit" className={actionStyle} disabled={importing || downloading || !sourcePath.trim()}>
        {importing ? "正在导入…" : "导入本地文件"}
      </button>
    </form>
    {status && <p role="status" className={status.failed ? "text-red-800" : "text-slate-700"}>{status.text}</p>}
  </li>;
}

export function ResourceCenter({ resources, refreshHealth }: {
  resources: ReturnType<typeof useVoiceAssets>;
  refreshHealth: () => Promise<void>;
}) {
  const rows = (advanced: boolean) => resources.assets
    .filter(({ kind }) => (kind === "cudaPack" || kind === "linderaDict") === advanced)
    .map((item) => <AssetRow key={item.id} item={item} resources={resources} refreshHealth={refreshHealth} />);
  return <section id="resources" aria-labelledby="resources-heading" className="rounded-xl bg-white p-4 border border-slate-200">
    <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
      <h2 id="resources-heading" className="font-semibold">资源中心</h2>
      <button type="button" className={actionStyle} onClick={() => void Promise.all([resources.scan(), refreshHealth()])}>重新扫描</button>
    </div>
    <p className="mb-3 text-sm text-slate-600">在这里安装本地语音识别模型和离线配音（VOICEVOX）角色语音包。</p>
    {resources.scanStatus && <p role="status" className="mb-2 text-sm">{resources.scanStatus}</p>}
    <ul className="space-y-3 text-sm">{rows(false)}</ul>
    <details className="mt-4 rounded-lg border border-slate-200 p-3 text-sm">
      <summary className="cursor-pointer font-medium">进阶 / 手动维护（一般无需操作）</summary>
      <ul className="mt-3 space-y-3">{rows(true)}</ul>
    </details>
  </section>;
}
