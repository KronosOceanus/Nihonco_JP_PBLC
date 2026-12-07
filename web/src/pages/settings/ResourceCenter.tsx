import { convertFileSrc } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { commands, type AppConfig_Serialize, type AssetManifestItem, type AssetPathsDto_Serialize, type DroppedImportReport_Serialize, type JpDictionaryEngine } from "../../bindings";
import { errorMessage } from "../../errors";
import { useBubbleBackgroundLibrary } from "../../theme/bubbleTheme";
import { BrowseButton, fieldStyle } from "./PathPicker";
import { ResourceDropZone } from "./ResourceDropZone";
import { useSettingsNav } from "./settingsNav";
import { AssetDownloadControls, type VoiceAssets } from "./VoiceAssets";

const assetStatuses = {
  notInstalled: "未安装", downloading: "下载中", installed: "已安装", error: "需要重新安装",
};
const actionStyle = fieldStyle + " bg-white disabled:opacity-40";
const assetPurposes: Partial<Record<AssetManifestItem["kind"], string>> = {
  kwsModel: "离线识别唤醒词，需要 sherpa-onnx 运行库。",
  reazonSpeechModel: "把日语录音离线转成文字，安装后搭配 sherpa-onnx 运行库使用。",
  sileroVadModel: "为 ReazonSpeech 提供抗噪人声切段，防止说话停顿时吞掉前半句并减少背景键盘/风扇干扰。",
  sherpaOnnxRuntime: "在 Windows x64 上运行 ReazonSpeech 所需的组件，安装后才能用已下载的日语模型识别录音。",
  whisperModel: "离线识别日语、中文等多种语言。安装后可在语音设置中切换到 Whisper。",
  voicevoxVvm: "给桌宠增加对应角色的本地日语配音和语气，下载后可在语音设置中选用。",
  openJtalkDict: "为 VOICEVOX 生成日语读音，新装应用使用内置配音前需要安装。",
  cudaPack: "解压后约 2.60 GB。需另选 CUDA 兼容 AivisSpeech 引擎。下载并解压期间请预留约 4.34 GB 空间。",
  linderaDict: "把日语句子拆成单词并补上汉字读音，装好后可离线分词和标注假名。",
  sudachiDict: "现代日语词典，提供更细致的新词与复合词切分；词典保存在外置磁盘并按需 mmap。",
};
const modelPurposes: Record<string, string> = {
  "reazonspeech-ja-int8": "占用空间和内存更少，适合日常离线日语转写。",
  "reazonspeech-ja-fp32": "保留完整精度，适合希望使用原始模型精度的日语转写。",
  "whisper-ggml-small-q5_1": "占用空间和显存更少，适合轻量级中日离线转写。",
  "whisper-ggml-large-v3-turbo-q5_0": "中日混合与学习者口音识别精度更高，适合高精度离线转写。",
};
const modelDownloadLabels: Record<string, string | undefined> = {
  "reazonspeech-ja-int8": "下载轻量版 / 续传",
  "reazonspeech-ja-fp32": "下载全量版 / 续传",
  "whisper-ggml-small-q5_1": "下载轻量版 / 续传",
  "whisper-ggml-large-v3-turbo-q5_0": "下载全量版 / 续传",
};

function ResourceGroup({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return <section aria-labelledby={id} className="mt-4 space-y-2 border-t border-slate-200 pt-3 text-sm">
    <h3 id={id} className="text-base font-semibold text-slate-900">{title}</h3>
    {children}
  </section>;
}

function BackgroundLibraryGroup({ onDeleted }: { onDeleted: (config: AppConfig_Serialize) => void }) {
  const { assets, failure, refresh } = useBubbleBackgroundLibrary();
  const [deleting, setDeleting] = useState<string>();
  const [status, setStatus] = useState("");
  async function remove(id: string) {
    setDeleting(id);
    setStatus("");
    try {
      onDeleted(await commands.deleteBubbleBackground(id));
      await refresh();
      setStatus("已删除背景图并解除槽位绑定。");
    } catch (error) {
      setStatus(errorMessage(error));
    } finally {
      setDeleting(undefined);
    }
  }
  return <ResourceGroup id="resources-bubble-backgrounds" title="气泡与学习卡背景库">
    {failure ? <p role="alert" className="text-red-800">{errorMessage(failure)}</p>
      : !assets.length && <p className="text-slate-600">还没有背景图。</p>}
    <ul className="grid grid-cols-[repeat(auto-fill,minmax(8rem,1fr))] gap-3">
      {assets.map((asset, index) => <li key={asset.id} className="space-y-2 rounded-lg border border-slate-200 p-2">
        <img alt={`背景 ${index + 1}`} loading="lazy" className="aspect-video w-full rounded object-cover" src={convertFileSrc(asset.path)} />
        <div className="flex flex-wrap items-center justify-between gap-1">
          <span className="text-xs text-slate-600">{(asset.sizeBytes / 1024).toLocaleString("zh-CN", { maximumFractionDigits: 1 })} KB</span>
          <button type="button" className={actionStyle} disabled={deleting !== undefined}
            aria-label={`删除背景 ${index + 1}`} onClick={() => void remove(asset.id)}>
            {deleting === asset.id ? "删除中…" : "删除"}
          </button>
        </div>
      </li>)}
    </ul>
    {status && <p role="status">{status}</p>}
  </ResourceGroup>;
}

function AivisVoiceLibrary({ children }: { children: ReactNode }) {
  const [error, setError] = useState("");
  const url = "https://hub.aivis-project.com/";
  return <div className="rounded-lg border border-slate-200 p-3">
    <div className="flex flex-wrap items-baseline justify-between gap-x-3">
      <h4 className="font-medium">AivisSpeech 本地高表现力引擎</h4>
      <span className="text-slate-600">便携包约 220 MB（解压约 1.7 GB）</span>
    </div>
    <p className="mt-1 text-slate-600">基于 Style-BERT-VITS2 的本地日语配音引擎，可让桌宠读出更丰富的情绪，也支持导入社区 .aivmx 声线。</p>
    <p className="mt-2 rounded-md border border-amber-200 bg-amber-50 px-2 py-1 font-medium text-amber-950">
      首次启动会自动联网下载默认声线及日语 BERT/读音模型（合计约 1.2 GB，加上解压后的引擎总占用约 3 GB，首次启动需 2–5 分钟；缓存完成后后续启动约十余秒，运行期间常驻内存约 2.2–2.6 GB）。
    </p>
    <a href={url} className="mt-2 inline-block text-teal-800 underline" onClick={(event) => {
      event.preventDefault();
      setError("");
      void openUrl(url).catch((failure) => setError(errorMessage(failure)));
    }}>AivisHub 官方声线库</a>
    {error && <p role="status" className="text-red-800">{error}</p>}
    {children}
  </div>;
}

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

function AssetRow({ item, resources, v1WhisperCandidate, onDeleted }: {
  item: AssetManifestItem;
  resources: VoiceAssets;
  v1WhisperCandidate?: string | null;
  onDeleted: (config: AppConfig_Serialize) => void;
}) {
  const [importing, setImporting] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [status, setStatus] = useState<{ text: string; failed?: boolean }>();
  const downloading = resources.downloads[item.id]?.running ?? false;
  const installed = item.status === "installed";
  const cuda = item.kind === "cudaPack";
  const removable = installed || (cuda && item.status === "error");
  const statusLabel = installed && item.kind === "voicevoxVvm" ? "已下载" : assetStatuses[item.status];

  async function importFile(path: string) {
    if (importing || downloading || deleting) return;
    setImporting(true);
    setStatus(undefined);
    try {
      const result = await commands.importLocalAssetReport(item.id, path);
      const copied = item.kind === "linderaDict" || item.kind === "sudachiDict"
        ? "词典已解压并加载，日语注音可立即使用。"
        : "已复制到 Nihonco 本地资源目录。";
      const reload = result.reloaded ? "引擎重载完成。" : "当前引擎无需重载。";
      setStatus(result.reloadError ? { text: `${copied}引擎重载失败 · ${result.reloadError}`, failed: true } : { text: copied + reload });
    } catch (failure) {
      setStatus({ text: errorMessage(failure), failed: true });
    } finally {
      await resources.refresh();
      setImporting(false);
    }
  }

  async function remove() {
    if (importing || downloading || deleting || !removable) return;
    setDeleting(true);
    setStatus(undefined);
    try {
      const config = await commands.deleteAsset(item.id);
      onDeleted(config);
      setConfirmDelete(false);
      setStatus({ text: "资源已删除" });
    } catch (failure) {
      setStatus({ text: errorMessage(failure), failed: true });
    } finally {
      await resources.refresh();
      setDeleting(false);
    }
  }

  return <li id={item.id} tabIndex={-1} className="scroll-mt-6 space-y-2 rounded-lg border border-slate-200 p-3">

    <div className="flex flex-wrap items-baseline justify-between gap-x-3">
      <h4 className="font-medium">{item.name}</h4>
      <span className={item.status === "error" ? "text-red-800" : "text-slate-600"}>
        {item.sizeBytes != null && <span title={`${item.sizeBytes.toLocaleString()} 字节`}>
          {cuda ? "约 1.73 GB 下载" : "约 " + (item.sizeBytes / 1_000_000).toFixed(2) + " MB"} · </span>}
        {downloading ? "下载中" : statusLabel}
      </span>
    </div>
    <p className="text-slate-600">{assetPurposes[item.kind]} {modelPurposes[item.id]}</p>
    {installed && item.localPath && <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-600">
      <span className="break-all">{item.localPath}</span>
      <CopyPathButton key={item.localPath} path={item.localPath} />
    </div>}
    {!installed && v1WhisperCandidate && <button type="button"
      className="rounded-md border border-teal-200 bg-teal-50 px-2 py-1 font-medium text-teal-950 disabled:opacity-40"
      disabled={importing || downloading} onClick={() => void importFile(v1WhisperCandidate)}>
      检测到 V1 已有 Whisper 模型，一键复用
    </button>}
    <AssetDownloadControls item={item} resources={resources} disabled={importing || deleting}
      label={modelDownloadLabels[item.id]} />
    {!cuda && item.kind !== "reazonSpeechModel" && item.id !== "kws-ja-phoneme" && <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
      <BrowseButton options={{ title: `选择 ${item.name} 的本地文件`, filters: item.kind === "linderaDict" || item.kind === "sudachiDict"
        ? [{ name: "外置词典压缩包", extensions: ["zip", "gz"] }] : undefined }}
        disabled={importing || downloading || deleting} onSelect={importFile} onError={(text) => setStatus({ text, failed: true })}>
        {importing ? "正在导入…" : item.kind === "linderaDict" || item.kind === "sudachiDict" ? "导入本地词典压缩包" : "本地已有？浏览导入…"}
      </BrowseButton>
    </div>}
    {removable && !downloading && !importing && (confirmDelete
      ? <div className="flex flex-wrap items-center gap-2">
        <span>确认删除「{item.name}」？删除后可随时重新下载。</span>
        <button type="button" className={`${actionStyle} text-red-800`} disabled={deleting}
          onClick={() => void remove()}>{deleting ? "正在删除…" : "确认删除"}</button>
        <button type="button" className={actionStyle} disabled={deleting}
          onClick={() => setConfirmDelete(false)}>取消</button>
      </div>
      : <button type="button" className={`${actionStyle} text-red-800`} disabled={deleting}
        onClick={() => setConfirmDelete(true)}>删除</button>)}
    {status && <p role="status" className={status.failed ? "text-red-800" : "text-slate-700"}>{status.text}</p>}
  </li>;
}

export function ResourceCenter({ resources, dragging, dropBusy, dropReport, aivis, onAssetDeleted }: {
  resources: VoiceAssets;
  dragging?: boolean;
  dropBusy?: boolean;
  dropReport?: DroppedImportReport_Serialize | null;
  aivis?: ReactNode;
  onAssetDeleted: (config: AppConfig_Serialize) => void;
}) {
  const [paths, setPaths] = useState<AssetPathsDto_Serialize>();
  const [pathsError, setPathsError] = useState("");
  const [openError, setOpenError] = useState("");
  const [dictionaryEngine, setDictionaryEngine] = useState<JpDictionaryEngine>("ipadic");
  const [dictionaryStatus, setDictionaryStatus] = useState("");
  const [switchingDictionary, setSwitchingDictionary] = useState(false);
  const navigate = useSettingsNav();
  const loadPaths = useCallback(async () => {
    try {
      setPaths(await commands.getAssetPaths());
      setPathsError("");
    } catch (failure) {
      setPathsError(errorMessage(failure));
    }
  }, []);
  useEffect(() => { void loadPaths(); }, [loadPaths]);
  useEffect(() => {
    void commands.getConfig().then((config) => setDictionaryEngine(config.petUi.jpDictionaryEngine ?? "ipadic"))
      .catch((failure) => setDictionaryStatus(`读取词典设置失败 · ${errorMessage(failure)}`));
  }, []);

  async function selectDictionary(engine: JpDictionaryEngine) {
    if (switchingDictionary || engine === dictionaryEngine) return;
    setSwitchingDictionary(true);
    setDictionaryStatus("");
    try {
      const config = await commands.setJpDictionaryEngine(engine);
      setDictionaryEngine(config.petUi.jpDictionaryEngine);
      onAssetDeleted(config);
      const item = resources.assets.find((asset) => asset.id === (engine === "sudachiCore" ? "sudachidict-core" : "lindera-ipadic"));
      if (item?.status !== "installed") {
        setDictionaryStatus(engine === "sudachiCore"
          ? "已保存选择；SudachiDict 尚未安装，当前会优雅回退到 IPADIC（若已安装）。请先下载下方词典。"
          : "已保存选择；IPADIC 尚未安装，请先下载下方词典。未安装时不会加载内嵌词典。");
      } else {
        setDictionaryStatus(engine === "sudachiCore" ? "已切换至 SudachiDict Core。" : "已切换至轻量 IPADIC。");
      }
      await resources.refresh();
    } catch (failure) {
      setDictionaryStatus(`切换词典失败 · ${errorMessage(failure)}`);
    } finally {
      setSwitchingDictionary(false);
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

  const rows = (kind: AssetManifestItem["kind"]) => resources.assets.filter((item) => item.kind === kind)
    .map((item) => <AssetRow key={item.id} item={item} resources={resources} onDeleted={onAssetDeleted}
      v1WhisperCandidate={item.id === "whisper-ggml-small-q5_1" ? paths?.v1WhisperCandidate : undefined} />);
  return <section id="resources" tabIndex={-1} aria-labelledby="resources-heading" className="scroll-mt-6 rounded-xl bg-white p-4 border border-slate-200 outline-none">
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
    <ResourceGroup id="resources-asr" title="日语语音识别">
      <ul className="space-y-2">{rows("reazonSpeechModel")}{rows("sherpaOnnxRuntime")}{rows("sileroVadModel")}{rows("kwsModel")}{rows("whisperModel")}</ul>
    </ResourceGroup>
    <ResourceGroup id="resources-tts" title="本地配音（TTS）">
      <details className="rounded-lg border border-slate-200 p-3">
        <summary className="cursor-pointer font-medium">VOICEVOX 角色语音包</summary>
        <p className="mt-1 text-slate-600">让桌宠用不同角色和语气在本地说日语，每包约 58–66 MB。</p>
        <button type="button" className={`${actionStyle} my-2`} onClick={() => void openDirectory("vvms")}>打开语音包目录</button>
        <ul className="space-y-2">{rows("voicevoxVvm")}</ul>
      </details>
      <ul className="space-y-2">{rows("openJtalkDict")}</ul>
      <AivisVoiceLibrary>{aivis}</AivisVoiceLibrary>
      <ul className="space-y-2">{rows("cudaPack")}</ul>
    </ResourceGroup>
    <ResourceGroup id="resources-dictionary" title="日语注音词典">
      <fieldset disabled={switchingDictionary} className="space-y-2 rounded-lg border border-slate-200 p-3">
        <legend className="font-medium">注音分词引擎</legend>
        <div className="grid gap-2">
          <label className="inline-flex w-fit justify-self-start items-center gap-2">
            <input type="radio" name="jp-dictionary-engine" value="ipadic" checked={dictionaryEngine === "ipadic"}
              onChange={() => void selectDictionary("ipadic")} />
            轻量 IPADIC（默认 · 口语读音稳、约 10 MB）
          </label>
          <label className="inline-flex w-fit justify-self-start items-center gap-2">
            <input type="radio" name="jp-dictionary-engine" value="sudachiCore" checked={dictionaryEngine === "sudachiCore"}
              onChange={() => void selectDictionary("sudachiCore")} />
            现代 SudachiDict Core（现代新词更全 · 约 77 MB）
          </label>
        </div>
        <p className="text-slate-600">词典从外置磁盘 mmap 加载，不会编入程序。未安装所选词典时会回退至已安装的 IPADIC。</p>
        {dictionaryStatus && <p role="status" className="text-slate-700">{dictionaryStatus}</p>}
      </fieldset>
      <ul className="space-y-2">{rows("linderaDict")}{rows("sudachiDict")}</ul>
    </ResourceGroup>
    <ResourceGroup id="resources-live2d" title="桌宠立绘（Live2D）">
      <div className="space-y-2 rounded-lg border border-slate-200 p-3">
        <div>
          <div className="flex flex-wrap items-baseline justify-between gap-x-3">
            <h4 className="font-medium">Live2D 动态模型</h4>
            <span className="text-slate-600">模型约 5–50 MB，随角色变化</span>
          </div>
          <p className="text-slate-600">给桌宠换上能眨眼、对口型和跟随光标的动态立绘。</p>
        </div>
        <div>
          <div className="flex flex-wrap items-baseline justify-between gap-x-3">
            <h4 className="font-medium">Live2D Cubism Core</h4>
            <span className="text-slate-600">Core 脚本约 0.2 MB</span>
          </div>
          <p className="text-slate-600">负责播放 Live2D 模型，导入一次后即可显示动态立绘。</p>
        </div>
        <a href="#avatar" className="inline-block text-teal-800 underline" onClick={(event) => {
          event.preventDefault();
          navigate("avatar");
        }}>下载与导入 Live2D</a>
      </div>
    </ResourceGroup>
    <BackgroundLibraryGroup onDeleted={onAssetDeleted} />
  </section>;
}
