import { useId, useRef, useState } from "react";
import { commands, type ProviderModelItem_Serialize, type ProviderModelKind, type ReasoningEffort } from "../../bindings";
import { fieldStyle } from "./PathPicker";

export function useProviderModels(kind: ProviderModelKind, baseUrl: string, apiKey: string,
  timeoutSecs: number, onNormalize: (url: string) => void) {
  const endpoint = useRef("");
  const identity = JSON.stringify([baseUrl.trim(), apiKey.trim()]);
  endpoint.current = identity;
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ identity: string; models: ProviderModelItem_Serialize[]; status: string }>();

  async function detect() {
    setBusy(true);
    try {
      const response = await commands.listProviderModels({
        kind, baseUrl: baseUrl.trim(), apiKey: apiKey.trim(),
        timeoutSecs: Number.isFinite(timeoutSecs) && timeoutSecs > 0 ? timeoutSecs : 30,
      });
      if (endpoint.current !== identity) return;
      const resolved = response.urlNormalized ? response.resolvedBaseUrl : baseUrl.trim();
      if (response.urlNormalized) onNormalize(resolved);
      setResult({
        identity: JSON.stringify([resolved, apiKey.trim()]),
        models: [...response.models].sort((a, b) => Number(b.recommended) - Number(a.recommended)),
        status: [
          response.urlNormalized ? `已自动补齐为 ${resolved}` : "",
          response.models.length ? `找到 ${response.models.length} 个模型` : "服务未返回模型，可以手动填写",
        ].filter(Boolean).join(" · "),
      });
    } catch {
      if (endpoint.current === identity) setResult({
        identity, models: [],
        status: "未能读取模型列表。请检查接口地址和密钥，也可以直接手动填写模型。",
      });
    } finally {
      setBusy(false);
    }
  }

  return { busy, detect, canDetect: !!baseUrl.trim(), result: result?.identity === identity ? result : undefined };
}

export function DetectModels({ state }: { state: ReturnType<typeof useProviderModels> }) {
  return <div className="flex flex-wrap items-center gap-2 sm:col-span-2">
    <button type="button" className={fieldStyle} disabled={state.busy || !state.canDetect}
      onClick={() => void state.detect()}>{state.busy ? "正在检测…" : "检测可用模型"}</button>
    <span role="status" className="break-all text-slate-600">{state.result?.status}</span>
  </div>;
}

export function ProviderModelField({ label, value, state, onChange, required, placeholder }: {
  label: string;
  value: string;
  state: ReturnType<typeof useProviderModels>;
  onChange: (value: string) => void;
  required?: boolean;
  placeholder?: string;
}) {
  const id = useId();
  return <label className="grid gap-1">
    {label}
    <input className={fieldStyle} list={id} spellCheck={false} required={required}
      placeholder={placeholder} value={value} onChange={(event) => onChange(event.target.value)} />
    <datalist id={id}>{state.result?.models.map((model) => (
      <option key={model.id} value={model.id} label={model.recommended ? "推荐" : undefined} />
    ))}</datalist>
  </label>;
}

export function ReasoningEffortField({ value, onChange }: {
  value: ReasoningEffort;
  onChange: (value: ReasoningEffort) => void;
}) {
  return <label className="grid gap-1">
    思考强度（Reasoning Effort）
    <select className={fieldStyle} value={value} onChange={(event) => onChange(event.target.value as ReasoningEffort)}>
      <option value="auto">自动 · 推荐</option>
      <option value="none">关闭思考</option>
      <option value="low">低</option>
      <option value="medium">中</option>
      <option value="high">高</option>
    </select>
    <span className="text-xs text-slate-600">调节支持此功能的模型在回答前投入的思考量。自动档沿用服务商默认值。</span>
  </label>;
}
