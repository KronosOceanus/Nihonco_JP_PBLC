import type { DroppedImportReport_Serialize } from "../../bindings";

export function ResourceDropZone({ title, supportedHint, dragging, busy, report }: {
  title: string;
  supportedHint: string;
  dragging?: boolean;
  busy?: boolean;
  report?: DroppedImportReport_Serialize | null;
}) {
  return (
    <section className={`space-y-1 rounded-xl border border-dashed p-3 transition-colors ${dragging
      ? "border-teal-600 bg-teal-100 ring-2 ring-teal-500"
      : "border-teal-300 bg-teal-50/50"}`}>
      <h3 className="font-semibold text-teal-950">{title}</h3>
      <p className="text-slate-800">将资源压缩包、文件或文件夹直接拖入本窗口即可自动识别导入。</p>
      <p className="font-semibold text-teal-950">
        所有资源导入后都会解压/复制到 Nihonco 本地资源目录中，导入完成后可安心删除电脑上原本下载的压缩包或文件。
      </p>
      <p className="text-xs text-slate-700">{supportedHint}</p>
      <div role="status" className="font-medium text-teal-900">
        {busy ? "正在处理，请稍候…" : dragging ? "松开鼠标即可导入资源" : null}
      </div>
      <div aria-live="polite">
        {report && (
          <div className="mt-2 space-y-1 border-t border-teal-200 pt-2 text-xs text-slate-800">
            <p className="font-semibold">最近一次拖入导入 · 成功 {report.importedCount} 项，失败 {report.failedCount} 项</p>
            <ul className="space-y-1">
              {report.items.map((item, index) => (
                <li key={`${item.sourcePath}-${index}`} className="rounded bg-white/80 px-2 py-1.5">
                  <p className="wrap-anywhere font-medium" title={item.sourcePath}>
                    <span className={item.ok ? "text-teal-800" : "text-red-800"}>{item.ok ? "成功" : "失败"}</span>
                    {" · "}{item.label}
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
