import { useState, type FormEvent } from "react";
import type { AppConfig_Serialize, LlmConfig_Serialize, ScreenPeekConfig_Serialize } from "../../bindings";
import { fieldStyle } from "./PathPicker";
import { DetectModels, ProviderModelField, ReasoningEffortField, useProviderModels } from "./ProviderModels";
import { StickySaveBar } from "./StickySaveBar";

export function ScreenPeekSettings({ initial, llm, saving, save }: {
  initial: ScreenPeekConfig_Serialize;
  llm: LlmConfig_Serialize;
  saving: boolean;
  save: (draft: ScreenPeekConfig_Serialize, report: (status: string) => void) => Promise<AppConfig_Serialize | undefined>;
}) {
  const [draft, setDraft] = useState(initial);
  const [reuseLlm, setReuseLlm] = useState(() => !(
    initial.visionBaseUrl?.trim() || initial.visionApiKey?.trim() || initial.visionModel?.trim() || initial.visionReasoningEffort !== "auto"
  ));
  const [interval, setIntervalValue] = useState(String(initial.autoIntervalMins));
  const [keyword, setKeyword] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [status, setStatus] = useState("");
  const patch = (next: Partial<ScreenPeekConfig_Serialize>) => setDraft((previous) => ({ ...previous, ...next }));

  const models = useProviderModels("vision", reuseLlm ? "" : draft.visionBaseUrl?.trim() || llm.baseUrl,
    reuseLlm ? "" : draft.visionApiKey?.trim() || "", llm.timeoutSecs,
    (visionBaseUrl) => patch({ visionBaseUrl }), llm);

  function addKeyword() {
    const value = keyword.trim();
    if (!value || draft.blockedWindowKeywords.some((item) => item.toLowerCase() === value.toLowerCase())) return;
    patch({ blockedWindowKeywords: [...draft.blockedWindowKeywords, value] });
    setKeyword("");
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const saved = await save({
      ...draft,
      autoIntervalMins: Number(interval),
      visionBaseUrl: reuseLlm ? null : draft.visionBaseUrl?.trim() || null,
      visionApiKey: reuseLlm ? null : draft.visionApiKey?.trim() || null,
      visionModel: reuseLlm ? null : draft.visionModel?.trim() || null,
      visionReasoningEffort: reuseLlm ? "auto" : draft.visionReasoningEffort,
    }, setStatus);
    if (saved) {
      setDraft(saved.screenPeek);
      setIntervalValue(String(saved.screenPeek.autoIntervalMins));
    }
  }

  const initialReuse = !(
    initial.visionBaseUrl?.trim() || initial.visionApiKey?.trim() || initial.visionModel?.trim() || initial.visionReasoningEffort !== "auto"
  );
  const dirty = JSON.stringify(draft) !== JSON.stringify(initial)
    || interval !== String(initial.autoIntervalMins)
    || reuseLlm !== initialReuse;

  return (
    <section id="screen-peek" className="scroll-mt-6 rounded-xl border border-slate-200 bg-white p-4">
      <h2 className="mb-3 font-semibold">屏幕陪伴（一起看）</h2>
      <form className="grid gap-3 text-sm" onSubmit={(event) => void submit(event)}>
        <fieldset className="grid gap-3" disabled={saving}>
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
              <input type="checkbox" checked={draft.autoEnabled} onChange={(event) => patch({ autoEnabled: event.target.checked })} />
              开启定时自动窥屏
            </label>
            <label className="grid gap-1">
              间隔（分钟）
              <input className={fieldStyle} type="number" min={5} max={120} step={1} required
                value={interval} onChange={(event) => setIntervalValue(event.target.value)} />
            </label>
            <label className="grid gap-1">
              截屏范围
              <select className={fieldStyle} value={draft.captureScope}
                onChange={(event) => patch({ captureScope: event.target.value as ScreenPeekConfig_Serialize["captureScope"] })}>
                <option value="activeWindow">当前激活窗口</option>
                <option value="primaryScreen">整个主屏幕</option>
              </select>
            </label>
            <label className="grid gap-1">
              吐槽风格
              <select className={fieldStyle} value={draft.style}
                onChange={(event) => patch({ style: event.target.value as ScreenPeekConfig_Serialize["style"] })}>
                <option value="playfulFriend">轻松朋友吐槽</option>
                <option value="studyTutor">正经学习老师</option>
              </select>
            </label>
          </div>
          <label className="grid gap-1">
            截图清晰度
            <select className={fieldStyle} value={draft.maxImageWidth}
              onChange={(event) => patch({ maxImageWidth: Number(event.target.value) })}>
              <option value={768}>省流模式（768px 宽 · 更省视觉 Token）</option>
              <option value={1024}>标准清晰（1024px 宽 · 默认推荐）</option>
              {initial.maxImageWidth !== 768 && initial.maxImageWidth !== 1024 && (
                <option value={initial.maxImageWidth}>已保存的宽度（{initial.maxImageWidth}px）</option>
              )}
            </select>
          </label>
          <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
            <input type="checkbox" checked={draft.sendWindowTitle} onChange={(event) => patch({ sendWindowTitle: event.target.checked })} />
            向视觉模型附带窗口标题
          </label>
          <fieldset className="grid gap-2 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
            <legend className="px-1 font-medium">视觉模型</legend>
            <div className="space-y-1 rounded-lg border border-teal-200 bg-teal-50 p-3 text-teal-950 sm:col-span-2">
              <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer font-semibold">
                <input type="checkbox" className="accent-teal-800" checked={reuseLlm}
                  onChange={(event) => setReuseLlm(event.target.checked)} />
                复用主对话模型与密钥（推荐）
              </label>
              <p className="pl-5">如果主对话模型支持看图，此处完全无需填写。</p>
            </div>
            {!reuseLlm && <>
              <p className="text-slate-600 sm:col-span-2">地址或模型留空时沿用主对话设置。仅同站可沿用主密钥，跨站请填写专用密钥。</p>
              <label className="grid gap-1">
                视觉服务地址（Base URL）
                <input className={fieldStyle} type="url" pattern="https?://.+" spellCheck={false}
                  value={draft.visionBaseUrl ?? ""} onChange={(event) => patch({ visionBaseUrl: event.target.value })} />
              </label>
              <div className="flex items-end gap-2">
                <label className="grid min-w-0 flex-1 gap-1">
                  视觉服务密钥（API Key）
                  <input className={fieldStyle} type={showKey ? "text" : "password"} autoComplete="off"
                    value={draft.visionApiKey ?? ""} onChange={(event) => patch({ visionApiKey: event.target.value })} />
                </label>
                <button type="button" className={fieldStyle} aria-pressed={showKey} onClick={() => setShowKey(!showKey)}>
                  {showKey ? "隐藏" : "显示"}密钥
                </button>
              </div>
              <DetectModels state={models} />
              <ProviderModelField label="视觉模型" value={draft.visionModel ?? ""} state={models}
                onChange={(visionModel) => patch({ visionModel })} />
              <ReasoningEffortField value={draft.visionReasoningEffort}
                onChange={(visionReasoningEffort) => patch({ visionReasoningEffort })} />
            </>}
          </fieldset>
          <fieldset className="grid gap-2 rounded-lg border border-slate-200 p-3">
            <legend className="px-1 font-medium">隐私黑名单</legend>
            <p className="text-slate-600">窗口标题包含任一关键词时跳过截图，忽略大小写。</p>
            <ul className="flex flex-wrap gap-2">
              {draft.blockedWindowKeywords.map((value, index) => (
                <li key={`${value}-${index}`} className="flex items-center gap-1 rounded-full bg-slate-100 px-2">
                  <span>{value}</span>
                  <button type="button" className="px-1 text-slate-700" aria-label={`删除关键词 ${value}`}
                    onClick={() => patch({ blockedWindowKeywords: draft.blockedWindowKeywords.filter((_, i) => i !== index) })}>×</button>
                </li>
              ))}
            </ul>
            <div className="flex flex-wrap items-end gap-2">
              <label className="grid gap-1">
                窗口标题关键词
                <input className={fieldStyle} value={keyword} onChange={(event) => setKeyword(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
                    event.preventDefault();
                    addKeyword();
                  }} />
              </label>
              <button type="button" className={fieldStyle} disabled={!keyword.trim()} onClick={addKeyword}>添加关键词</button>
            </div>
          </fieldset>
        </fieldset>
        <StickySaveBar
          dirty={dirty}
          saving={saving}
          disabled={saving}
          saveLabel="保存屏幕陪伴设置"
          onDiscard={() => {
            setDraft(initial);
            setIntervalValue(String(initial.autoIntervalMins));
            setReuseLlm(initialReuse);
            setStatus("");
          }}
          status={status}
        />
      </form>
    </section>
  );
}
