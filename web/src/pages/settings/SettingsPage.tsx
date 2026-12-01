import { useEffect, useState } from "react";
import { commands, type AppConfig, type AssetManifestItem } from "../../bindings";

export function SettingsPage() {
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [assets, setAssets] = useState<AssetManifestItem[]>([]);

  useEffect(() => {
    commands
      .getConfig()
      .then((res) => {
        setConfig(res);
      })
      .catch(() => {});

    commands
      .listAssetManifest()
      .then((res) => {
        setAssets(res);
      })
      .catch(() => {});
  }, []);

  return (
    <main className="w-full h-full bg-slate-50 text-slate-900 p-6 overflow-auto select-text">
      <h1 className="text-xl font-bold mb-2">Nihonco V2 设置与资源中心 (M0 Scaffold)</h1>
      <p className="text-sm text-slate-600 mb-6">
        当前为 M0 强类型契约验证页面，Track C 将在 M1/M2 完善完整设置与下载界面。
      </p>

      <section className="mb-6 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-2">当前配置摘要</h2>
        <pre className="text-xs bg-slate-100 p-3 rounded overflow-auto">
          {config ? JSON.stringify(config, null, 2) : "未连接到 Tauri 后端"}
        </pre>
      </section>

      <section className="rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-2">资源清单 ({assets.length})</h2>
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
