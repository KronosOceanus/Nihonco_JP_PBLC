import { providerDraftKey } from "./providerDraftKey";
import type { Dispatch, FormEvent, RefObject, SetStateAction } from "react";
import type { LlmConfig_Serialize, ReasoningEffort } from "../../bindings";
import { fieldStyle } from "./PathPicker";
import { DetectModels, ProviderModelField, ReasoningEffortField, type useProviderModels } from "./ProviderModels";
import { StickySaveBar } from "./StickySaveBar";

export type LlmDraft = {
  baseUrl: string;
  apiKey: string;
  model: string;
  temperature: string;
  timeoutSecs: string;
  reasoningEffort: ReasoningEffort;
};

export function LlmSettingsPanel({ draft, saved, setDraft, disabled, models, apiKeyInput, showApiKey, setShowApiKey, status, onSubmit }: {
  draft: LlmDraft;
  saved?: LlmConfig_Serialize;
  setDraft: Dispatch<SetStateAction<LlmDraft>>;
  disabled: boolean;
  models: ReturnType<typeof useProviderModels>;
  apiKeyInput: RefObject<HTMLInputElement | null>;
  showApiKey: boolean;
  setShowApiKey: (show: boolean) => void;
  status: { text: string; failed?: boolean };
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
}) {
  const dirty = Boolean(saved && (
    draft.baseUrl !== saved.baseUrl
    || draft.apiKey !== saved.apiKey
    || draft.model !== saved.model
    || draft.temperature !== String(saved.temperature ?? 0.7)
    || draft.timeoutSecs !== String(saved.timeoutSecs)
    || draft.reasoningEffort !== saved.reasoningEffort
  ));

  function discard() {
    if (!saved) return;
    setDraft({
      ...saved,
      temperature: String(saved.temperature ?? 0.7),
      timeoutSecs: String(saved.timeoutSecs),
    });
  }

  return <div className="space-y-4">
    <details className="group rounded-xl border border-slate-200 bg-white px-5 py-3.5 text-sm">
      <summary className="inline-flex w-fit justify-self-start cursor-pointer list-none items-center gap-1.5 font-semibold text-slate-800 [&::-webkit-details-marker]:hidden">
        <span className="text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
        <span>操作说明</span>
      </summary>
      <div className="mt-3 grid gap-3 border-t border-slate-100 pt-3 text-slate-600 sm:grid-cols-2">
        <div className="space-y-1.5">
          <p className="font-medium text-slate-800">独立对话气泡</p>
          <ul className="space-y-1 text-xs leading-relaxed">
            <li><strong>移动位置</strong>：避开按钮和链接，按住鼠标右键拖动。</li>
            <li><strong>调整大小</strong>：左键拖动气泡边缘，或按住 <code>Ctrl + 滚轮</code> 缩放（普通滚轮用于滚动长内容）。</li>
            <li><strong>清爽模式</strong>：在气泡内点击<strong>鼠标中键</strong>，一键隐藏或恢复左上角的三档语言切换（中日 / 日 / 中）与振假名开关。</li>
            <li><strong>查词与复制</strong>：点击日语单词查看释义、朗读与 AI 例句；开启「允许左键选中文字」后可拖选按 <code>Ctrl+C</code> 复制。</li>
          </ul>
        </div>
        <div className="space-y-1.5">
          <p className="font-medium text-slate-800">桌宠本体与学习卡</p>
          <ul className="space-y-1 text-xs leading-relaxed">
            <li><strong>桌宠本体</strong>：左键拖动窗口位置，轻点身体或轻抚头部互动；按住右键上下微调立绘位置；滚轮缩放立绘；托盘菜单可快捷切换角色。</li>
            <li><strong>切换菜单</strong>：在桌宠上点击鼠标中键可切换完整模式和简洁模式。模式和简洁栏位置会自动保存，下次启动时恢复。</li>
            <li><strong>简洁模式对话</strong>：按住左边话筒说话，点击彩虹话筒开关连续对话，也可在左侧输入框打字后回车发送。</li>
            <li><strong>移动简洁栏</strong>：按住鼠标右键上下拖动设置按钮（⚙），可把简洁栏移到桌宠身上。简洁栏会自动避让对话气泡。鼠标悬停在设置按钮上时，向上滚动放大简洁栏，向下滚动缩小。</li>
            <li><strong>录音取消</strong>：语音录音中按 <code>Esc</code> 可直接取消本次录音。</li>
            <li><strong>单词 / 句型卡</strong>：按住右键上下拖动位置，左键拖动边缘或 <code>Ctrl + 滚轮</code> 调整大小，所有位置与偏好均会自动保存。</li>
          </ul>
        </div>
      </div>
    </details>

    <section id="llm" aria-labelledby="llm-heading" tabIndex={-1}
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
        <StickySaveBar
          dirty={dirty}
          disabled={disabled}
          saveLabel="保存大模型设置"
          onDiscard={discard}
          inset="p5"
          status={status.text}
          statusFailed={status.failed}
          extraActions={
            <button type="submit" value="test" className={fieldStyle} disabled={disabled} title="保存当前配置后测试">
              测试连接
            </button>
          }
        />
      </form>
    </section>
  </div>;
}
