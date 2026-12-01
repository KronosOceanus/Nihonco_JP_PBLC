import { useEffect, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type AssetManifestItem } from "../../bindings";
import { errorMessage } from "../../errors";

export function SettingsPage() {
  const [config, setConfig] = useState<AppConfig_Serialize | null>(null);
  const [assets, setAssets] = useState<AssetManifestItem[]>([]);
  const [mode, setMode] = useState<"sprite" | "live2d">("sprite");
  const [corePath, setCorePath] = useState("");
  const [modelPath, setModelPath] = useState("");
  const [status, setStatus] = useState("");
  const [assetError, setAssetError] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let active = true;
    commands.getConfig().then((result) => {
      if (!active) return;
      setConfig(result);
      setMode(result.avatar.mode);
      setCorePath(result.avatar.cubismCorePath ?? "");
      setModelPath(result.avatar.live2dModelPath ?? "");
    }).catch((failure) => {
      if (active) setStatus(errorMessage(failure));
    });

    commands.listAssetManifest().then((result) => {
      if (active) setAssets(result);
    }).catch((failure) => {
      if (active) setAssetError(errorMessage(failure));
    });
    return () => { active = false; };
  }, []);

  async function saveAvatar(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || saving) return;
    const core = corePath.trim();
    const model = modelPath.trim();
    if (mode === "live2d") {
      const absoluteWindowsPath = /^(?:[a-z]:[\\/]|\\\\)/i;
      if (!absoluteWindowsPath.test(core) || !/\.js$/i.test(core) ||
          !absoluteWindowsPath.test(model) || !/\.model3\.json$/i.test(model)) {
        setStatus("请填写 Cubism Core .js 和模型 .model3.json 的完整 Windows 路径");
        return;
      }
    }
    setSaving(true);
    setStatus("");
    try {
      const updated = await commands.updateConfig({
        ...config,
        avatar: {
          ...config.avatar,
          mode,
          cubismCorePath: core || null,
          live2dModelPath: model || null,
        },
      });
      setConfig(updated);
      const channel = new BroadcastChannel("nihonco-config");
      channel.postMessage("updated");
      channel.close();
      setStatus("已应用到当前会话");
    } catch (failure) {
      setStatus(errorMessage(failure));
    } finally {
      setSaving(false);
    }
  }

  return (
    <main className="w-full h-full bg-[#f7f5f1] text-slate-900 p-6 overflow-auto select-text">
      <header className="mb-6 flex items-center justify-between gap-4">
        <h1 className="text-xl font-bold">Nihonco 设置</h1>
        <button
          type="button"
          className="px-3 py-1.5 rounded-lg border border-slate-300 bg-white cursor-pointer"
          onClick={() => void commands.hideSettingsWindow().catch((failure) => setStatus(errorMessage(failure)))}
        >
          隐藏设置
        </button>
      </header>

      <section className="mb-6 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">桌宠形象</h2>
        <form className="space-y-3" onSubmit={(event) => void saveAvatar(event)}>
          <label className="flex items-center gap-3 text-sm">
            渲染器
            <select
              className="rounded border border-slate-300 px-2 py-1"
              value={mode}
              onChange={(event) => setMode(event.target.value === "live2d" ? "live2d" : "sprite")}
            >
              <option value="sprite">内置立绘</option>
              <option value="live2d">本地 Live2D</option>
            </select>
          </label>
          {mode === "live2d" && (
            <>
              <label className="grid gap-1 text-sm">
                官方 Cubism Core 脚本
                <input
                  className="rounded border border-slate-300 px-2 py-1"
                  value={corePath}
                  onChange={(event) => setCorePath(event.target.value)}
                  placeholder="C:\\Live2D\\Core\\live2dcubismcore.min.js"
                  spellCheck={false}
                  required
                />
              </label>
              <label className="grid gap-1 text-sm">
                本地模型文件
                <input
                  className="rounded border border-slate-300 px-2 py-1"
                  value={modelPath}
                  onChange={(event) => setModelPath(event.target.value)}
                  placeholder="C:\\Live2D\\Hiyori\\Hiyori.model3.json"
                  spellCheck={false}
                  required
                />
              </label>
            </>
          )}
          <button
            type="submit"
            className="rounded-lg bg-teal-800 px-3 py-1.5 text-white disabled:opacity-40 cursor-pointer"
            disabled={!config || saving}
          >
            应用形象
          </button>
          <p role="status" className="text-sm text-slate-700">{status}</p>
        </form>
      </section>

      <section className="rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-2">资源清单</h2>
        {assetError && <p role="status" className="text-sm text-red-800">{assetError}</p>}
        <ul className="space-y-2 text-sm">
          {assets.map((item) => (
            <li
              key={item.id}
              className="flex items-center justify-between rounded-lg border border-slate-100 p-2"
            >
              <span>{item.name}</span>
              <span className="text-xs text-slate-500">{item.status}</span>
            </li>
          ))}
        </ul>
      </section>
    </main>
  );
}
