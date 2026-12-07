import { useEffect, useState, type FormEvent } from "react";
import { commands } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";

export function NetworkSettingsCard({ httpProxy, setHttpProxy, githubProxyPrefix, setGithubProxyPrefix, saved, disabled, status: parentStatus, onSubmit: _onSubmit }: {
  httpProxy: string;
  setHttpProxy: (value: string) => void;
  githubProxyPrefix: string;
  setGithubProxyPrefix: (value: string) => void;
  saved?: { httpProxy?: string | null; githubProxyPrefix?: string | null; useBuiltinGithubMirrors?: boolean };
  disabled: boolean;
  status: string;
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
}) {
  const [useBuiltinMirrors, setUseBuiltinMirrors] = useState(saved?.useBuiltinGithubMirrors ?? true);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState(parentStatus);
  const [savedSummary, setSavedSummary] = useState(saved);
  useEffect(() => {
    if (saved) {
      setSavedSummary(saved);
      setUseBuiltinMirrors(saved.useBuiltinGithubMirrors ?? true);
    }
  }, [saved]);
  useEffect(() => setMessage(parentStatus), [parentStatus]);
  const summary = [
    savedSummary?.httpProxy ? `代理 ${savedSummary.httpProxy}` : "未设置代理",
    savedSummary?.githubProxyPrefix || savedSummary?.useBuiltinGithubMirrors ? "已启用 GitHub 加速" : "未设置 GitHub 加速",
  ].join(" · ");

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving || disabled) return;
    setSaving(true);
    setMessage("");
    try {
      const updated = await commands.saveNetworkSettings(
        httpProxy.trim() || null,
        githubProxyPrefix.trim() || null,
        useBuiltinMirrors,
      );
      setSavedSummary(updated.network);
      setMessage("网络设置已保存。内置 GitHub 镜像失败后会自动尝试官方源并执行 SHA-256 校验。");
    } catch (failure) {
      setMessage(`保存网络设置失败 · ${errorMessage(failure)}`);
    } finally {
      setSaving(false);
    }
  }

  return <details id="network" className="group scroll-mt-6 rounded-xl border border-slate-200 bg-white text-sm">
    <summary className="inline-flex w-fit max-w-full justify-self-start cursor-pointer list-none flex-wrap items-baseline gap-x-3 gap-y-1 px-4 py-3 [&::-webkit-details-marker]:hidden">
      <span className="text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
      <span className="font-semibold">下载网络设置</span>
      <span className="min-w-0 truncate text-slate-600">{saved ? summary : "读取中…"}</span>
    </summary>
    <form className="space-y-3 border-t border-slate-100 px-4 pt-3 pb-4" onSubmit={(event) => void save(event)}>
      <p className="text-slate-600">代理与自定义前缀用于核心资源下载器处理的 GitHub 资产。填写自定义前缀时优先尝试该前缀；随后尝试已验证的内置国内镜像，最后回退官方源并按 SHA-256 校验。</p>
      <fieldset disabled={disabled || saving} className="grid gap-3 sm:grid-cols-2">
        <label className="inline-flex w-fit justify-self-start flex-col gap-1">
          网络代理
          <input className={fieldStyle} type="url" autoComplete="off" spellCheck={false}
            value={httpProxy} onChange={(event) => setHttpProxy(event.target.value)}
            placeholder="http://127.0.0.1:7890" />
        </label>
        <label className="inline-flex w-fit justify-self-start flex-col gap-1">
          GitHub 加速前缀
          <input className={fieldStyle} type="url" spellCheck={false}
            value={githubProxyPrefix} onChange={(event) => setGithubProxyPrefix(event.target.value)}
            placeholder="https://mirror.example/" />
        </label>
        <label className="inline-flex w-fit justify-self-start items-center gap-2 sm:col-span-2">
          <input type="checkbox" checked={useBuiltinMirrors}
            onChange={(event) => setUseBuiltinMirrors(event.target.checked)} />
          启用内置国内 GitHub 下载加速（自动回退，SHA-256 校验）
        </label>
      </fieldset>
      <button type="submit" className={primaryButton} disabled={disabled || saving}>{saving ? "正在保存…" : "保存网络设置"}</button>
      <p role="status" className="text-slate-700">{message}</p>
    </form>
  </details>;
}
