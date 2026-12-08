import { providerDraftKey } from "./providerDraftKey";
import { useId, useRef, useState, type KeyboardEvent } from "react";
import { commands, type ProviderModelItem_Serialize, type ProviderModelKind, type ReasoningEffort } from "../../bindings";
import { fieldStyle } from "./PathPicker";

export function useProviderModels(kind: ProviderModelKind, baseUrl: string, apiKey: string,
  timeoutSecs: number, onNormalize?: (url: string) => void, main?: { baseUrl: string; apiKey: string }) {
  const endpoint = useRef("");
  const effectiveKey = main ? providerDraftKey(main, baseUrl, apiKey) : apiKey.trim();
  const identity = JSON.stringify([baseUrl.trim(), effectiveKey]);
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
      const resolved = response.resolvedBaseUrl;
      if (response.urlNormalized) onNormalize?.(resolved);
      setResult({
        identity: response.urlNormalized && onNormalize ? JSON.stringify([resolved, effectiveKey]) : identity,
        models: [...response.models].sort((a, b) => Number(b.recommended) - Number(a.recommended)),
        status: [
          response.urlNormalized ? `${onNormalize ? "已自动补齐为" : "已通过以下地址检测"} ${resolved}` : "",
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

type DetectModelsProps = { state: ReturnType<typeof useProviderModels>; disabled?: boolean };

function DetectModelsButton({ state, disabled }: DetectModelsProps) {
  return <button type="button" className={`${fieldStyle} w-fit shrink-0 justify-self-start`} disabled={disabled || state.busy || !state.canDetect}
    onClick={() => void state.detect()}>{state.busy ? "正在检测…" : "检测可用模型"}</button>;
}

export function DetectModels({ state, disabled }: DetectModelsProps) {
  return <div className="flex flex-wrap items-center gap-2 sm:col-span-2">
    <DetectModelsButton state={state} disabled={disabled} />
    <span role="status" className="break-all text-slate-600">{state.result?.status}</span>
  </div>;
}

export function ProviderModelField({ label, value, state, onChange, required, placeholder, builtInModels = [], disabled, detectBeside }: {
  label: string;
  value: string;
  state: ReturnType<typeof useProviderModels>;
  onChange: (value: string) => void;
  required?: boolean;
  placeholder?: string;
  builtInModels?: (ProviderModelItem_Serialize & { label: string })[];
  disabled?: boolean;
  detectBeside?: boolean;
}) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [highlight, setHighlight] = useState(-1);
  const detected = (state.result?.models ?? []).filter(({ id }) => !builtInModels.some((model) => model.id === id));
  const models = [...builtInModels, ...detected].filter(({ id }) => id.toLowerCase().includes(query));
  const optionId = (index: number) => `${id}-model-${index}`;

  function openList() {
    setQuery("");
    setHighlight(-1);
    setOpen(true);
  }

  function choose(model: ProviderModelItem_Serialize) {
    onChange(model.id);
    setOpen(false);
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape" && open) {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
    } else if (event.key === "Enter" && open && models[highlight]) {
      event.preventDefault();
      choose(models[highlight]);
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open) {
        openList();
        return;
      }
      if (!models.length) return;
      const next = event.key === "ArrowDown" ? (highlight + 1) % models.length
        : highlight <= 0 ? models.length - 1 : highlight - 1;
      setHighlight(next);
      list.current?.children[next]?.scrollIntoView({ block: "nearest" });
    }
  }

  return <div className={detectBeside ? "grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-start gap-x-2 gap-y-1" : "grid min-w-0 gap-1"}>
    <label htmlFor={id} className="col-span-full w-fit justify-self-start">{label}</label>
    <div className="relative flex items-stretch" onBlur={(event) => {
      if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
    }}>
      <input ref={input} id={id} className={`${fieldStyle} w-full rounded-r-none`} role="combobox"
        aria-expanded={open} aria-controls={open ? `${id}-models` : undefined} aria-autocomplete="list"
        aria-activedescendant={open && models[highlight] ? optionId(highlight) : undefined}
        autoComplete="off" spellCheck={false} required={required} disabled={disabled} placeholder={placeholder} value={value}
        onClick={openList} onKeyDown={onKeyDown} onChange={(event) => {
          onChange(event.target.value);
          setQuery(event.target.value.trim().toLowerCase());
          setHighlight(-1);
          setOpen(true);
        }} />
      <button type="button" disabled={disabled} tabIndex={-1} className={`${fieldStyle} w-fit justify-self-start rounded-l-none border-l-0 bg-white`}
        aria-label={`展开${label}列表`} aria-expanded={open} aria-controls={open ? `${id}-models` : undefined}
        onClick={() => { input.current?.focus(); openList(); }}>▾</button>
      {open && <div className="absolute inset-x-0 top-full z-20 mt-1 max-h-56 overflow-auto rounded-md border border-slate-300 bg-white shadow-lg">
        <ul ref={list} id={`${id}-models`} role="listbox" aria-label={label}>
          {models.map((model, index) => {
            const selected = model.id === value;
            return <li id={optionId(index)} key={model.id} role="option" aria-selected={selected}
              className={`flex cursor-pointer items-center gap-2 px-2 py-1.5 hover:bg-teal-100 ${
                index === highlight ? "bg-teal-100" : selected ? "bg-teal-50 font-medium text-teal-900" : ""
              }`}
              onMouseDown={(event) => event.preventDefault()} onClick={() => choose(model)}>
              <span className="min-w-0 flex-1 break-all">{model.id}</span>
              {"label" in model && typeof model.label === "string" ? <span className="text-xs text-slate-600">{model.label}</span>
                : model.recommended && <span className="shrink-0 rounded bg-teal-100 px-1 text-xs text-teal-900">推荐</span>}
              {selected && <span aria-hidden="true">✓</span>}
            </li>;
          })}
        </ul>
        {!models.length && <p className="px-2 py-1.5 text-slate-600" role="status">
          {query ? "没有匹配的模型，可继续手动填写" : "暂无检测结果，可手动填写模型"}
        </p>}
      </div>}
    </div>
    {detectBeside && <>
      <DetectModelsButton state={state} disabled={disabled} />
      <span role="status" className="col-span-full break-all text-slate-600 empty:hidden">{state.result?.status}</span>
    </>}
  </div>;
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
