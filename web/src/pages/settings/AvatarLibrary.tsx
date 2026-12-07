import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type DroppedImportReport_Serialize, type Live2dModelDto } from "../../bindings";
import { errorMessage } from "../../errors";
import { BrowseButton, PathField, fieldStyle, primaryButton } from "./PathPicker";
import { ResourceDropZone } from "./ResourceDropZone";

const sdkUrl = "https://www.live2d.com/zh-CHS/sdk/download/web/";
const sampleUrl = "https://www.live2d.com/zh-CHS/learn/sample/";
const coreFilter = [{ name: "Cubism SDK 和 Core", extensions: ["zip", "js"] }];
const modelFilter = [{ name: "Live2D 模型", extensions: ["zip", "json"] }];
const dangerButton = "rounded-lg border border-red-300 bg-red-600 px-3 py-1 text-white hover:bg-red-700 disabled:cursor-not-allowed disabled:bg-red-200 disabled:text-red-800";

function importLocation(path: string) {
  const action = /\.zip$/i.test(path) ? "已解压并保存" : "已保存";
  return `${action}到 Nihonco 本地目录，请保留原包及工程原件。`;
}

export function AvatarLibrary({ config, busy, onBusy, onConfig, dragging, dropReport, refreshToken }: {
  config: AppConfig_Serialize | null;
  busy: boolean;
  onBusy: (busy: boolean) => void;
  onConfig: (config: AppConfig_Serialize) => void;
  dragging?: boolean;
  dropReport?: DroppedImportReport_Serialize | null;
  refreshToken?: number;
}) {
  const [models, setModels] = useState<Live2dModelDto[]>([]);
  const [modelRevision, setModelRevision] = useState(0);
  const [corePath, setCorePath] = useState("");
  const [modelPath, setModelPath] = useState("");
  const [status, setStatus] = useState<{ text: string; failed?: boolean }>({ text: "" });
  const [draftModelId, setDraftModelId] = useState<string | null>(null);
  const [deleteId, setDeleteId] = useState("");
  const [confirmDelete, setConfirmDelete] = useState(false);
  const savedCorePath = config?.avatar.cubismCorePath;
  const savedModelPath = config?.avatar.live2dModelPath;
  const imported = models.find((model) => model.path === savedModelPath);
  const activeModel = config?.avatar.mode === "live2d"
    ? imported?.id ?? ":manual"
    : !savedCorePath ? imported?.id ?? "" : "";
  const selectedModelId = draftModelId !== null && (draftModelId === "" || models.some((model) => model.id === draftModelId))
    ? draftModelId : activeModel;
  const modelChanged = selectedModelId !== activeModel;
  const needsCore = Boolean(selectedModelId && !savedCorePath);
  const deleteModel = models.find((model) => model.id === deleteId);
  const disabled = !config || busy;

  function reportError(text: string) {
    setStatus({ text, failed: true });
  }

  useEffect(() => setCorePath(savedCorePath ?? ""), [savedCorePath]);
  useEffect(() => setModelPath(savedModelPath ?? ""), [savedModelPath]);
  useEffect(() => setDraftModelId(null), [activeModel, savedModelPath]);
  useEffect(() => {
    let active = true;
    void commands.listLive2dModels().then((list) => {
      if (active) setModels(list);
    }).catch((failure) => {
      if (active) reportError(errorMessage(failure));
    });
    return () => { active = false; };
  }, [refreshToken, savedModelPath, modelRevision]);

  async function update(task: () => Promise<AppConfig_Serialize>, message: string, refresh = false) {
    if (!config || busy) return;
    onBusy(true);
    setStatus({ text: "" });
    try {
      const saved = await task();
      onConfig(saved);
      setCorePath(saved.avatar.cubismCorePath ?? "");
      setModelPath(saved.avatar.live2dModelPath ?? "");
      if (refresh) setModelRevision((revision) => revision + 1);
      setStatus({ text: message });
    } catch (failure) {
      reportError(errorMessage(failure));
    } finally {
      onBusy(false);
    }
  }

  function importCore(path: string) {
    return update(() => commands.importLive2dCore(path),
      `已导入 Cubism Core。${importLocation(path)}${savedCorePath ? "若本次会话已加载过 Core，请重新启动 Nihonco。" : ""}`);
  }

  function importModel(path: string) {
    return update(() => commands.importLive2dModel(path),
      `${savedCorePath ? "模型已导入并启用。" : "模型已导入。"}${importLocation(path)}${savedCorePath ? "" : "导入 Cubism Core 后即可显示。"}`,
      true);
  }

  function saveManual(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || busy) return;
    const core = corePath.trim();
    const model = modelPath.trim();
    const absolute = /^(?:[a-z]:[\\/]|\\\\|\/)/i;
    if (!absolute.test(core) || !/\.js$/i.test(core) || !absolute.test(model) || !/\.model3\.json$/i.test(model)) {
      reportError("请选择 Cubism Core .js 和模型 .model3.json 的完整路径。");
      return;
    }
    void update(() => commands.updateConfig({
      ...config,
      avatar: { ...config.avatar, mode: "live2d", cubismCorePath: core, live2dModelPath: model },
    }, "avatar"), "已应用手动路径。若本次会话已加载其他 Core，请重新启动 Nihonco。");
  }

  function openDownload(url: string) {
    void openUrl(url).catch((failure) => reportError(errorMessage(failure)));
  }

  function modelLabel(model: Live2dModelDto) {
    return models.some((other) => other.id !== model.id && other.name === model.name)
      ? `${model.name}（${model.id}）` : model.name;
  }

  function removeModel(model: Live2dModelDto) {
    void update(async () => {
      const saved = await commands.deleteLive2dModel(model.id);
      setModels((list) => list.filter(({ id }) => id !== model.id));
      setDeleteId("");
      setConfirmDelete(false);
      setDraftModelId((id) => id === model.id ? null : id);
      return saved;
    }, "已删除模型。", true);
  }

  return (
    <div className="space-y-3 text-sm">
      <div className="flex flex-wrap items-end gap-2">
        <label className="grid gap-1">
          当前形象
          <select className={fieldStyle} value={selectedModelId} disabled={disabled}
            onChange={(event) => setDraftModelId(event.target.value)}>
            <option value="">内置立绘</option>
            {activeModel === ":manual" && <option value=":manual" disabled>手动路径</option>}
            {models.map((model) => <option key={model.id} value={model.id}>{modelLabel(model)}</option>)}
          </select>
        </label>
        <button type="button" className={modelChanged ? primaryButton : "rounded-lg bg-slate-200 px-3 py-1.5 text-slate-500"}
          disabled={disabled || !modelChanged} onClick={() => {
            void update(() => commands.selectLive2dModel(selectedModelId || null), needsCore
              ? "已选择模型。导入 Cubism Core 后即可显示。"
              : "已切换形象。");
          }}>应用形象</button>
        {needsCore && <p className="rounded bg-amber-100 px-2 py-1 font-medium text-amber-900">
          尚未导入 Cubism Core，请先导入第一步的 SDK 才能显示 Live2D。
        </p>}
      </div>
      <details className="group rounded-lg border border-slate-200 p-3">
        <summary className="inline-flex w-fit justify-self-start cursor-pointer list-none items-center gap-2 font-medium text-slate-800 [&::-webkit-details-marker]:hidden">
          <span className="text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
          <span>导入 Live2D 模型与 Cubism Core（点击展开导入说明与工具）</span>
          <span className="rounded bg-slate-100 px-2 py-0.5 text-xs font-normal text-slate-700">
            {savedCorePath ? "Cubism Core 已就绪" : "尚未导入 Cubism Core"}
          </span>
        </summary>
        <div className="mt-3 space-y-3">
          <div className="rounded-lg bg-slate-50 p-2.5 text-xs text-slate-700 space-y-1">
            <p><strong>Live2D</strong>：支持眨眼、口型同步和眼神跟随的动态 2D 桌宠模型格式（<code>.model3.json</code>）。</p>
            <p><strong>Cubism Core</strong>：Live2D 官方提供的网页播放内核脚本（<code>live2dcubismcore.min.js</code>）；因官方授权限制未内置，需在官网免费下载后本地导入一次。</p>
          </div>
          <ol className="space-y-2 rounded-lg bg-slate-50 p-2.5 text-slate-800">
            <li>
              <p><strong>第一步（必需 · 播放引擎）</strong>{" "}
                <a className="text-teal-800 underline" href={sdkUrl} onClick={(event) => {
                  event.preventDefault();
                  openDownload(sdkUrl);
                }}>下载 Live2D Cubism SDK for Web</a>
              </p>
              <p className="text-xs text-slate-700">
                SDK 内含 <code>live2dcubismcore.min.js</code>，将官方 SDK 拖到下方导入框即可安装，也可使用「安装 Cubism Core」按钮。
              </p>
            </li>
            <li>
              <p><strong>第二步（模型素材）</strong>{" "}
                <a className="text-teal-800 underline" href={sampleUrl} onClick={(event) => {
                  event.preventDefault();
                  openDownload(sampleUrl);
                }}>下载官方示例模型</a>
              </p>
              <p className="text-xs text-slate-700">
                多模型包（如 <code>hiyori_zh-Hans.zip</code>）可直接导入，会自动跳过 <code>.cmo3</code> / <code>.can3</code> 工程文件并优先启用 Pro 模型。
              </p>
            </li>
          </ol>
          <ResourceDropZone title="拖入导入 Live2D 资源" dragging={dragging} busy={busy} report={dropReport}
            supportedHint="支持 Cubism SDK ZIP、live2dcubismcore.min.js，以及 Live2D 模型 ZIP、文件夹和 .model3.json。导入的模型副本会保存到 Nihonco 本地模型库。" />
          <div className="flex flex-wrap gap-2">
            <BrowseButton disabled={disabled} options={{ title: "选择 Cubism SDK ZIP 或 Core 脚本", filters: coreFilter }}
              onSelect={importCore} onError={reportError}>安装 Cubism Core（ZIP / .js）</BrowseButton>
            <BrowseButton disabled={disabled} options={{ title: "选择模型 ZIP 或 .model3.json", filters: modelFilter }}
              onSelect={importModel} onError={reportError}>导入 Live2D 模型（ZIP / JSON）</BrowseButton>
            <BrowseButton disabled={disabled} options={{ title: "选择 Live2D 模型文件夹", directory: true }}
              onSelect={importModel} onError={reportError}>导入 Live2D 模型文件夹</BrowseButton>
          </div>
        </div>
      </details>
      <div className="flex flex-wrap items-end gap-2">
        <label className="grid gap-1">
          删除已导入模型
          <select className={fieldStyle} value={deleteModel?.id ?? ""} disabled={disabled || !models.length}
            onChange={(event) => {
              setDeleteId(event.target.value);
              setConfirmDelete(false);
            }}>
            <option value="">选择模型</option>
            {models.map((model) => <option key={model.id} value={model.id}>{modelLabel(model)}</option>)}
          </select>
        </label>
        <button type="button" className={dangerButton} disabled={disabled || !deleteModel || confirmDelete}
          onClick={() => setConfirmDelete(true)}>删除</button>
      </div>
      {confirmDelete && deleteModel && (
        <div className="space-y-2 rounded-lg border border-red-300 bg-red-50 p-3 text-red-950">
          <p role="alert">
            确定要删除已导入的模型「{modelLabel(deleteModel)}」吗？此操作将<strong>永久删除 Nihonco 本地模型库中的导入副本</strong>
            以释放空间，<strong>不会删除</strong>你电脑上原本下载的 ZIP 压缩包或源文件夹。
          </p>
          <div className="flex flex-wrap gap-2">
            <button type="button" className={fieldStyle} disabled={busy} onClick={() => setConfirmDelete(false)}>取消</button>
            <button type="button" className={dangerButton} disabled={disabled} onClick={() => removeModel(deleteModel)}>
              确认删除
            </button>
          </div>
        </div>
      )}
      <details className="group">
        <summary className="inline-flex w-fit justify-self-start cursor-pointer list-none items-center gap-1.5 text-slate-700 [&::-webkit-details-marker]:hidden">
          <span className="text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
          <span>高级：手动路径</span>
        </summary>
        <form className="mt-2 space-y-3" onSubmit={saveManual}>
          <PathField label="Cubism Core 脚本" value={corePath} disabled={disabled} onChange={setCorePath}
            options={{ filters: [{ name: "Cubism Core", extensions: ["js"] }] }} onError={reportError} />
          <PathField label="Live2D .model3.json" value={modelPath} disabled={disabled} onChange={setModelPath}
            options={{ filters: [{ name: "Live2D 模型", extensions: ["json"] }] }} onError={reportError} />
          <button type="submit" className={primaryButton} disabled={disabled}>应用手动路径</button>
        </form>
      </details>
      <p role={status.failed ? "alert" : "status"} className={status.failed ? "text-red-800" : "text-slate-700"}>{status.text}</p>
    </div>
  );
}
