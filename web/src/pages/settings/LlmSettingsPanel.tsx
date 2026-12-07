import { providerDraftKey } from "./providerDraftKey";
import type { Dispatch, FormEvent, RefObject, SetStateAction } from "react";
import type { ReasoningEffort } from "../../bindings";
import { fieldStyle, primaryButton } from "./PathPicker";
import { DetectModels, ProviderModelField, ReasoningEffortField, type useProviderModels } from "./ProviderModels";

export type LlmDraft = {
  baseUrl: string;
  apiKey: string;
  model: string;
  temperature: string;
  timeoutSecs: string;
  reasoningEffort: ReasoningEffort;
};

export function LlmSettingsPanel({ draft, setDraft, disabled, models, apiKeyInput, showApiKey, setShowApiKey, status, onSubmit }: {
  draft: LlmDraft;
  setDraft: Dispatch<SetStateAction<LlmDraft>>;
  disabled: boolean;
  models: ReturnType<typeof useProviderModels>;
  apiKeyInput: RefObject<HTMLInputElement | null>;
  showApiKey: boolean;
  setShowApiKey: (show: boolean) => void;
  status: { text: string; failed?: boolean };
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
}) {
  return <section id="llm" aria-labelledby="llm-heading" tabIndex={-1}
    className="scroll-mt-6 rounded-xl border border-slate-200 bg-white p-5 outline-none">
    <h3 id="llm-heading" className="mb-1 font-semibold">连接与模型</h3>
    <p className="mb-4 text-sm text-slate-600">填写 OpenAI 兼容服务的地址与密钥，检测后选择对话模型。</p>
    <form className="space-y-4" onSubmit={onSubmit}
      onInvalidCapture={(event) => {
        const details = (event.target as HTMLElement).closest("details");
        if (details) details.open = true;
      }}>
      <fieldset disabled={disabled} className="grid grid-cols-1 gap-3 text-sm sm:grid-cols-2">
        <label className="grid gap-1">
          服务地址（Base URL）
          <input className={fieldStyle} type="url" required spellCheck={false}
            value={draft.baseUrl} onChange={(event) => setDraft({ ...draft, baseUrl: event.target.value, apiKey: providerDraftKey(draft, event.target.value, null) })} />
        </label>
        <div className="flex flex-wrap items-end gap-2">
          <label className="grid min-w-0 flex-1 gap-1">
            服务密钥（API Key）
            <input ref={apiKeyInput} className={fieldStyle} type={showApiKey ? "text" : "password"} autoComplete="off" spellCheck={false}
              value={draft.apiKey} onChange={(event) => setDraft({ ...draft, apiKey: event.target.value })} />
          </label>
          <button type="button" className={fieldStyle} aria-pressed={showApiKey} onClick={() => setShowApiKey(!showApiKey)}>
            {showApiKey ? "隐藏" : "显示"}密钥
          </button>
        </div>
        <DetectModels state={models} />
        <ProviderModelField label="对话模型" required value={draft.model} state={models}
          onChange={(model) => setDraft({ ...draft, model })} />
        <ReasoningEffortField value={draft.reasoningEffort}
          onChange={(reasoningEffort) => setDraft({ ...draft, reasoningEffort })} />
        <details className="group rounded-lg border border-slate-200 px-3 py-2 sm:col-span-2">
          <summary className="inline-flex w-fit justify-self-start cursor-pointer list-none items-center gap-1.5 text-slate-700 [&::-webkit-details-marker]:hidden">
            <span className="text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
            <span>高级参数 · Temperature {draft.temperature || "—"} · 超时 {draft.timeoutSecs || "—"} 秒</span>
          </summary>
          <div className="mt-3 grid grid-cols-2 gap-3">
            <label className="grid gap-1">
              回答随机度（Temperature）
              <input className={fieldStyle} type="number" min={0} max={2} step="any" required
                value={draft.temperature} onChange={(event) => setDraft({ ...draft, temperature: event.target.value })} />
            </label>
            <label className="grid gap-1">
              请求超时（Timeout，秒）
              <input className={fieldStyle} type="number" min={1} max={600} step={1} required
                value={draft.timeoutSecs} onChange={(event) => setDraft({ ...draft, timeoutSecs: event.target.value })} />
            </label>
          </div>
        </details>
      </fieldset>
      <div className="flex flex-wrap gap-2 border-t border-slate-100 pt-4">
        <button type="submit" className={primaryButton} disabled={disabled}>保存大模型设置</button>
        <button type="submit" value="test" className={fieldStyle} disabled={disabled} title="保存当前配置后测试">
          测试连接
        </button>
      </div>
      <p role="status" className={`text-sm ${status.failed ? "text-red-800" : "text-slate-700"}`}>{status.text}</p>
    </form>
  </section>;
}
