import type { DroppedImportReport_Serialize } from "../../bindings";

export function ResourceDropZone({ title, supportedHint, dragging, busy, report }: {
  title: string;
  supportedHint: string;
  dragging?: boolean;
  busy?: boolean;
  report?: DroppedImportReport_Serialize | null;
}) {
  return (
    <section data-install-cubism-core className={`space-y-1 rounded-xl border border-dashed p-3 transition-colors ${dragging
      ? "border-teal-600 bg-teal-100 ring-2 ring-teal-500"
      : "border-teal-300 bg-teal-50/50"}`}>
      <h3 className="font-semibold text-teal-950">{title}</h3>
      <p className="text-slate-800">拖到此框可安装或替换 Cubism Core，并导入同包模型。支持文件、ZIP 和文件夹。</p>
      <p className="font-semibold text-teal-950">
        请按下方清单核对已安装的资源，并保留源包及 Cubism 工程原件（.cmo3、.can3、.cmp3）。
      </p>
      <p className="text-xs text-slate-700">{supportedHint}</p>
      <div role="status" className="font-medium text-teal-900">
        {busy ? "正在处理，请稍候…" : dragging ? "松开鼠标即可导入资源" : null}
      </div>
      <div aria-live="polite">
        {report && (
          <div className="mt-2 space-y-1 border-t border-teal-200 pt-2 text-xs text-slate-800">
            <p className="font-semibold">最近一次拖入导入 · 成功 {report.importedCount} 项，失败 {report.failedCount} 项，跳过 {report.skippedCount} 项</p>
            <ul className="space-y-1">
              {report.items.map((item, index) => (
                <li key={`${item.sourcePath}-${index}`} className="rounded bg-white/80 px-2 py-1.5">
                  <p className="wrap-anywhere font-medium" title={item.sourcePath}>
                    <span className={item.ok ? "text-teal-800" : "text-red-800"}>{item.ok ? "已安装" : item.skipped ? "跳过" : "失败"}</span>
                    {" · "}{item.label} · {item.sourcePath}
                  </p>
                  <p className="wrap-anywhere">{item.message}</p>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </section>
  );
}
