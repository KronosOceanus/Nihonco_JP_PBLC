import { useEffect, useState, type FormEvent } from "react";
import { commands, type LogEntry, type V1ImportSummary } from "../../bindings";
import { errorMessage } from "../../errors";
import { PathField } from "./PathPicker";

const panel = "space-y-3 rounded-xl border border-slate-200 bg-white p-4 text-sm";
const button = "rounded border border-slate-300 bg-white px-2 py-1 disabled:opacity-40";
const primary = "rounded-lg bg-teal-800 px-3 py-1.5 text-white disabled:opacity-40";

export function DataTools({ onImport, onOpenOnboarding }: { onImport: () => void; onOpenOnboarding: () => void }) {
  const [source, setSource] = useState("");
  const [report, setReport] = useState<{ dryRun: boolean; result: V1ImportSummary }>();
  const [importing, setImporting] = useState(false);
  const [importError, setImportError] = useState("");
  const [backupTarget, setBackupTarget] = useState("");
  const [operation, setOperation] = useState("");
  const [status, setStatus] = useState("");
  const [failure, setFailure] = useState("");

  async function importData(dryRun: boolean) {
    if (!source.trim() || importing) return;
    setImporting(true);
    setReport(undefined);
    setImportError("");
    try {
      const result = await commands.importV1Data({ v1DataDir: source.trim(), dryRun });
      setReport({ dryRun, result });
    } catch (error) {
      setImportError(errorMessage(error));
    } finally {
      if (!dryRun) onImport();
      setImporting(false);
    }
  }

  async function run(label: string, task: () => Promise<string>) {
    if (operation) return;
    setOperation(label);
    setStatus("");
    setFailure("");
    try {
      setStatus(await task());
    } catch (error) {
      setFailure(errorMessage(error));
    } finally {
      setOperation("");
    }
  }

  const result = report?.result;

  return (
    <div className="space-y-4">
      <section className={panel} aria-labelledby="v1-heading">
        <h2 id="v1-heading" className="font-semibold">V1 旧版数据导入</h2>
        <PathField label="V1 数据目录" value={source} placeholder={String.raw`%APPDATA%\Nihonco\data`}
          options={{ directory: true, title: "选择 V1 数据目录" }} disabled={importing}
          onChange={(path) => { setSource(path); setReport(undefined); setImportError(""); }} onError={setImportError} />
        <div className="flex flex-wrap gap-2">
          <button type="button" className={button} disabled={!source.trim() || importing}
            onClick={() => void importData(true)}>预检</button>
          <button type="button" className={primary} disabled={!source.trim() || importing}
            onClick={() => void importData(false)}>正式导入</button>
        </div>
        {importing && <p role="status">正在读取 V1 数据…</p>}
        {importError && <p role="alert" className="text-red-800">{importError}</p>}
        {result && (
          <div role="status" className="space-y-2 rounded bg-slate-50 p-3">
            <p><strong>{report.dryRun ? "预检完成，未写入数据" : "导入完成"}</strong></p>
            <p>{result.wordsImported} 词 · {result.patternsImported} 句型 · {result.memoryItemsImported} 项记忆</p>
            {result.warnings.length > 0 && (
              <ul className="max-h-40 list-disc overflow-auto break-words pl-4 text-amber-900">
                {result.warnings.map((warning, index) => <li key={index}>{warning}</li>)}
              </ul>
            )}
          </div>
        )}
      </section>
      <section className={panel} aria-labelledby="maintenance-heading">
        <h2 id="maintenance-heading" className="font-semibold">数据维护</h2>
        <div className="flex flex-wrap gap-2">
          <button type="button" className={button} disabled={!!operation} onClick={() => void run("正在打开数据目录…", async () => {
            await commands.openDataDir();
            return "已请求文件资源管理器打开数据目录。";
          })}>打开数据目录</button>
          <button type="button" className={button} disabled={!!operation} onClick={() => void run("正在清理缓存…", async () => {
            const result = await commands.clearAppCache();
            return `已清理 ${result.enrichEntries ?? 0} 条例句缓存和 ${result.partialFiles ?? 0} 个临时文件，释放 ${(result.freedBytes ?? 0).toLocaleString()} 字节。`;
          })}>清理例句与下载缓存</button>
          <button type="button" className={button} onClick={onOpenOnboarding}>重新打开新手引导</button>
        </div>
        <form className="space-y-2 border-t border-slate-200 pt-3" onSubmit={(event: FormEvent<HTMLFormElement>) => {
          event.preventDefault();
          if (backupTarget.trim()) void run("正在导出备份…", () => commands.exportDataBackup(backupTarget.trim()));
        }}>
          <PathField label="备份目标目录" value={backupTarget} placeholder="例如 D:\NihoncoBackups"
            options={{ directory: true, title: "选择数据备份目标目录" }} disabled={!!operation}
            onChange={setBackupTarget} onError={setFailure} />
          <p className="text-slate-600">完整本地备份包含配置和数据库，其中可能有 API Key、对话和学习记录。</p>
          <button type="submit" className={primary} disabled={!backupTarget.trim() || !!operation}>导出数据备份</button>
        </form>
        {(operation || status) && <p role="status" className="break-all select-text">{operation || status}</p>}
        {failure && <p role="alert" className="text-red-800">{failure}</p>}
      </section>
    </div>
  );
}

export function RecentLogs({ active }: { active: boolean }) {
  const [logs, setLogs] = useState<LogEntry[]>();
  const [refresh, setRefresh] = useState(0);
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState("");

  useEffect(() => {
    if (!active) return;
    let current = true;
    setLoading(true);
    setFailure("");
    void commands.listRecentLogs(50).then((items) => {
      if (current) setLogs(items);
    }).catch((error) => {
      if (current) setFailure(errorMessage(error));
    }).finally(() => {
      if (current) setLoading(false);
    });
    return () => { current = false; };
  }, [active, refresh]);

  return (
    <section className={panel} aria-labelledby="log-heading">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="log-heading" className="font-semibold">最近日志（最多 50 条）</h2>
        <button type="button" className={button} disabled={loading} onClick={() => setRefresh(refresh + 1)}>刷新日志</button>
      </div>
      {loading && <p role="status">正在读取日志…</p>}
      {failure && <p role="alert" className="text-red-800">{failure}</p>}
      {logs && (logs.length ? (
        <div className="max-h-[65vh] overflow-auto">
          <table className="w-full select-text text-left [&_td]:p-2 [&_th]:p-2">
            <thead className="sticky top-0 bg-slate-50">
              <tr>{["时间", "级别", "分类", "消息"].map((label) =>
                <th key={label} scope="col" className="whitespace-nowrap">{label}</th>)}</tr>
            </thead>
            <tbody className="divide-y divide-slate-100">
              {logs.map((log) => (
                <tr key={`${log.category}-${log.id}`} className="align-top">
                  <td><time className="whitespace-nowrap">{log.createdAtMs === null ? "—" : new Date(log.createdAtMs).toLocaleString()}</time></td>
                  <td>{log.level}</td>
                  <td>{log.category}</td>
                  <td className="break-words whitespace-pre-wrap">{log.message}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : <p>暂无日志。</p>)}
    </section>
  );
}
