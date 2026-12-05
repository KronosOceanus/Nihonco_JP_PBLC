import type { FormEvent } from "react";
import { fieldStyle, primaryButton } from "./PathPicker";

export function NetworkSettingsCard({ httpProxy, setHttpProxy, githubProxyPrefix, setGithubProxyPrefix, saved, disabled, status, onSubmit }: {
  httpProxy: string;
  setHttpProxy: (value: string) => void;
  githubProxyPrefix: string;
  setGithubProxyPrefix: (value: string) => void;
  saved?: { httpProxy?: string | null; githubProxyPrefix?: string | null };
  disabled: boolean;
  status: string;
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
}) {
  const summary = [
    saved?.httpProxy ? `代理 ${saved.httpProxy}` : "未设置代理",
    saved?.githubProxyPrefix ? "已设置 GitHub 加速" : "未设置 GitHub 加速",
  ].join(" · ");
  return <details id="network" className="group scroll-mt-6 rounded-xl border border-slate-200 bg-white text-sm">
    <summary className="flex cursor-pointer flex-wrap items-baseline justify-between gap-x-3 gap-y-1 px-4 py-3">
      <span className="font-semibold">下载网络设置</span>
      <span className="min-w-0 truncate text-slate-600">{saved ? summary : "读取中…"}</span>
    </summary>
    <form className="space-y-3 border-t border-slate-100 px-4 pt-3 pb-4" onSubmit={onSubmit}>
      <p className="text-slate-600">代理与 GitHub 加速前缀用于下载模型和引擎。填写加速前缀后，AivisSpeech 会从镜像下载本应用收录的版本，并按内置的官方 SHA-256 校验。</p>
      <fieldset disabled={disabled} className="grid gap-3 sm:grid-cols-2">
        <label className="grid gap-1">
          网络代理
          <input className={fieldStyle} type="url" autoComplete="off" spellCheck={false}
            value={httpProxy} onChange={(event) => setHttpProxy(event.target.value)}
            placeholder="http://127.0.0.1:7890" />
        </label>
        <label className="grid gap-1">
          GitHub 加速前缀
          <input className={fieldStyle} type="url" spellCheck={false}
            value={githubProxyPrefix} onChange={(event) => setGithubProxyPrefix(event.target.value)}
            placeholder="https://mirror.example/" />
        </label>
      </fieldset>
      <button type="submit" className={primaryButton} disabled={disabled}>保存网络设置</button>
      <p role="status" className="text-slate-700">{status}</p>
    </form>
  </details>;
}
