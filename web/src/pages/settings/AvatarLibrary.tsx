import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type Live2dModelDto } from "../../bindings";
import { errorMessage } from "../../errors";
import { BrowseButton, PathField, fieldStyle, primaryButton } from "./PathPicker";

const sdkUrl = "https://www.live2d.com/en/sdk/download/web/";
const coreFilter = [{ name: "Cubism SDK 和 Core", extensions: ["zip", "js"] }];
const modelFilter = [{ name: "Live2D 模型", extensions: ["zip", "json"] }];

export function AvatarLibrary({ config, busy, onBusy, onConfig }: {
  config: AppConfig_Serialize | null;
  busy: boolean;
  onBusy: (busy: boolean) => void;
  onConfig: (config: AppConfig_Serialize) => void;
}) {
  const [models, setModels] = useState<Live2dModelDto[]>([]);
  const [corePath, setCorePath] = useState("");
  const [modelPath, setModelPath] = useState("");
  const [status, setStatus] = useState<{ text: string; failed?: boolean }>({ text: "" });
  const [deleteId, setDeleteId] = useState("");
  const savedCorePath = config?.avatar.cubismCorePath;
  const savedModelPath = config?.avatar.live2dModelPath;

  function reportError(text: string) {
    setStatus({ text, failed: true });
  }

  useEffect(() => setCorePath(savedCorePath ?? ""), [savedCorePath]);
  useEffect(() => setModelPath(savedModelPath ?? ""), [savedModelPath]);
  useEffect(() => {
    let active = true;
    void commands.listLive2dModels().then((list) => {
      if (active) setModels(list);
    }).catch((failure) => {
      if (active) reportError(errorMessage(failure));
    });
    return () => { active = false; };
  }, []);

  async function update(task: () => Promise<AppConfig_Serialize>, message: string, refresh = false) {
    if (!config || busy) return;
    onBusy(true);
    setStatus({ text: "" });
    try {
      const saved = await task();
      onConfig(saved);
      setCorePath(saved.avatar.cubismCorePath ?? "");
      setModelPath(saved.avatar.live2dModelPath ?? "");
      if (refresh) setModels(await commands.listLive2dModels());
      setStatus({ text: message });
    } catch (failure) {
      reportError(errorMessage(failure));
    } finally {
      onBusy(false);
    }
  }

  function importCore(path: string) {
    return update(() => commands.importLive2dCore(path), savedCorePath
      ? "已导入 Cubism Core。若本次会话已加载过 Core，请重新启动 Nihonco。"
      : "已导入 Cubism Core。");
  }

  function importModel(path: string) {
    return update(() => commands.importLive2dModel(path), savedCorePath
      ? "模型已导入并启用。"
      : "模型已导入。导入 Cubism Core 后即可显示。", true);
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

  const imported = models.find((model) => model.path === savedModelPath);
  const activeModel = config?.avatar.mode === "live2d"
    ? imported?.id ?? ":manual"
    : !savedCorePath ? imported?.id ?? "" : "";
  const disabled = !config || busy;

  return (
    <div className="space-y-3 text-sm">
      <div className="rounded-lg bg-slate-50 p-2.5 text-xs text-slate-700 space-y-1">
        <p><strong>Live2D</strong>：支持眨眼、口型同步和眼神跟随的动态 2D 桌宠模型格式（<code>.model3.json</code>）。</p>
        <p><strong>Cubism Core</strong>：Live2D 官方提供的网页播放内核脚本（<code>live2dcubismcore.min.js</code>）；因官方授权限制未内置，需在官网免费下载后本地导入一次。</p>
      </div>
      <p className="text-slate-700">
        从 <a className="text-teal-800 underline" href={sdkUrl} onClick={(event) => {
          event.preventDefault();
          void openUrl(sdkUrl).catch((failure) => reportError(errorMessage(failure)));
        }}>Live2D 官方下载页</a> 获取 Cubism SDK for Web，再导入 SDK ZIP 和你有权使用的模型。
      </p>
      <div className="flex flex-wrap gap-2">
        <BrowseButton disabled={disabled} options={{ title: "选择 Cubism SDK ZIP 或 Core 脚本", filters: coreFilter }}
          onSelect={importCore} onError={reportError}>导入 Cubism Core（ZIP / .js）</BrowseButton>
        <BrowseButton disabled={disabled} options={{ title: "选择模型 ZIP 或 .model3.json", filters: modelFilter }}
          onSelect={importModel} onError={reportError}>导入 Live2D 模型（ZIP / JSON）</BrowseButton>
        <BrowseButton disabled={disabled} options={{ title: "选择 Live2D 模型文件夹", directory: true }}
          onSelect={importModel} onError={reportError}>导入 Live2D 模型文件夹</BrowseButton>
      </div>
      <p className="text-slate-600">{savedCorePath ? "已配置 Cubism Core" : "尚未配置 Cubism Core"}</p>
      <div className="flex flex-wrap items-end gap-2">
        <label className="grid gap-1">
          当前形象
          <select className={fieldStyle} value={activeModel} disabled={disabled} onChange={(event) => {
            const id = event.target.value;
            setDeleteId("");
            void update(() => commands.selectLive2dModel(id || null), id && !savedCorePath
              ? "已选择模型。导入 Cubism Core 后即可显示。"
              : "已切换形象。");
          }}>
            <option value="">内置立绘</option>
            {activeModel === ":manual" && <option value=":manual" disabled>手动路径</option>}
            {models.map((model) => <option key={model.id} value={model.id}>
              {models.some((other) => other.id !== model.id && other.name === model.name)
                ? `${model.name}（${model.id}）` : model.name}
            </option>)}
          </select>
        </label>
        <label className="grid gap-1">
          删除已导入模型
          <select className={fieldStyle} value={deleteId} disabled={disabled || !models.length}
            onChange={(event) => setDeleteId(event.target.value)}>
            <option value="">选择模型</option>
            {models.map((model) => <option key={model.id} value={model.id}>{model.id}</option>)}
          </select>
        </label>
        <button type="button" className={fieldStyle} disabled={disabled || !deleteId} onClick={() => {
          if (!window.confirm(`删除已导入模型「${deleteId}」？`)) return;
          void update(async () => {
            const saved = await commands.deleteLive2dModel(deleteId);
            setDeleteId("");
            return saved;
          }, "已删除模型。", true);
        }}>删除</button>
      </div>
      <details>
        <summary className="cursor-pointer text-slate-700">高级：手动路径</summary>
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
