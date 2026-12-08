import type { MouseEvent } from "react";
import type { AppConfig_Serialize, AppHealth_Serialize, AsrConfig_Serialize, MicKeepAliveMode, MicStatusDto } from "../../bindings";
import { fieldStyle } from "./PathPicker";
import { DetectModels, ProviderModelField, type useProviderModels } from "./ProviderModels";
import { useSettingsNav } from "./settingsNav";
import type { VoiceAssets } from "./VoiceAssets";

export const reazonVariants = [
  { variant: "int8", id: "reazonspeech-ja-int8", label: "轻量版（int8 · 默认推荐 · 响应快 · 约 190 MB）" },
  { variant: "fp32", id: "reazonspeech-ja-fp32", label: "全量版（fp32 · 进阶可选 · 识别更稳 · 约 650 MB）" },
] as const;
export type ReazonVariant = typeof reazonVariants[number];

export const whisperVariants = [
  { modelId: "ggml-small-q5_1", id: "whisper-ggml-small-q5_1", label: "轻量版（small-q5_1 · 约 190 MB）" },
  { modelId: "ggml-large-v3-turbo-q5_0", id: "whisper-ggml-large-v3-turbo-q5_0", label: "全量版（large-v3-turbo-q5_0 · 约 574 MB）" },
] as const;
export type WhisperVariant = typeof whisperVariants[number];

function AsrModelCard({ label, active, installed, disabled, onChoose }: {
  label: string;
  active: boolean;
  installed: boolean;
  disabled: boolean;
  onChoose: () => void;
}) {
  return <button type="button" aria-pressed={active} disabled={disabled}
    className={`w-fit justify-self-start rounded-lg border px-3 py-2 text-left ${active
      ? "border-teal-600 bg-teal-50 text-teal-950"
      : "border-slate-300 bg-white text-slate-900 hover:border-teal-500"}`}
    onClick={onChoose}>
    <span className="block font-semibold">{label}</span>
    <span className="block text-xs text-slate-600">
      {active ? "当前版本" : installed ? "已安装 · 点击切换" : "未安装 · 前往下载"}
    </span>
  </button>;
}

export const micModes = {
  alwaysOn: {
    name: "常驻保活",
    benefit: "设备常驻，点录音即可快速采样。",
    drawback: "系统会持续显示麦克风占用，部分耳机可能切入通话音质。",
  },
  timed: {
    name: "录音后延时释放",
    benefit: "连续对话时可以快速起录，闲置后自动释放设备。",
    drawback: "首次起录需要打开设备，倒计时内仍占用麦克风。",
  },
  onDemand: {
    name: "仅录音时开麦",
    benefit: "录音结束立即释放设备，蓝牙耳机可以恢复媒体音质。",
    drawback: "每次起录都要等待设备打开，蓝牙麦克风可能需要更久。",
  },
} satisfies Record<MicKeepAliveMode, { name: string; benefit: string; drawback: string }>;

const bailianAsrModel = "qwen-audio-3.0-asr-flash";
const asrEngines = {
  vulkan: "本地 Whisper · Vulkan", cuda: "本地 Whisper · CUDA", cpu: "本地 Whisper · CPU",
  cloud: "云端 AI", mock: "未就绪",
} satisfies Record<AppHealth_Serialize["asr"]["kind"], string>;

export function AsrSettingsFields({ asr, patch, config, health, healthError, resources, saving, reuseLlm, models, onChooseReazon, onChooseWhisper }: {
  asr: AsrConfig_Serialize;
  patch: (patch: Partial<AsrConfig_Serialize>) => void;
  config: AppConfig_Serialize | null;
  health?: AppHealth_Serialize;
  healthError: string;
  resources: VoiceAssets;
  saving: boolean;
  reuseLlm: boolean;
  models: ReturnType<typeof useProviderModels>;
  onChooseReazon: (variant: ReazonVariant) => void;
  onChooseWhisper: (variant: WhisperVariant) => void;
}) {
  const navigate = useSettingsNav();
  const followLink = (event: MouseEvent<HTMLAnchorElement>) => {
    event.preventDefault();
    navigate(event.currentTarget.hash.slice(1));
  };

  return <fieldset disabled={saving} className="grid gap-3 rounded-xl border border-slate-200 bg-white p-4 sm:grid-cols-2">
    <legend className="px-1 font-medium">语音识别（ASR）</legend>
    <label className="grid gap-1">
      识别方式
      <select className={fieldStyle} value={asr.providerMode}
        onChange={(event) => {
          const providerMode = event.target.value as AsrConfig_Serialize["providerMode"];
          patch(providerMode === "reazonSpeechLocal" ? { providerMode, language: "ja" } : { providerMode });
        }}>
        <option value="reazonSpeechLocal">本地日语极速识别（ReazonSpeech · 推荐）</option>
        <option value="localWhisper">本地通用识别（Whisper · 备选对比）</option>
        <option value="cloudAi">云端 AI</option>
      </select>
    </label>
    {asr.providerMode === "reazonSpeechLocal" ? <div className="grid content-start gap-1">
      <span>识别语言</span>
      <span>日语</span>
    </div> : <label className="grid gap-1">
      识别语言
      <select className={fieldStyle} value={asr.language} onChange={(event) => patch({ language: event.target.value })}>
        {asr.language !== "ja" && asr.language !== "zh" && asr.language !== "auto" &&
          <option value={asr.language}>{asr.language}</option>}
        <option value="ja">日语</option>
        <option value="zh">中文</option>
        <option value="auto">自动检测（中/日混合）</option>
      </select>
    </label>}
    <p role="status" className="text-slate-600 sm:col-span-2">
      当前引擎 · {health
        ? (health.asr.kind === "cpu" && config?.asr.providerMode === "reazonSpeechLocal"
          ? health.asr.deviceName : asrEngines[health.asr.kind])
        : healthError ? "读取失败" : "读取中…"}
      {health?.asr.fallbackReason && ` · ${health.asr.fallbackReason}`}
    </p>
    {asr.providerMode === "reazonSpeechLocal" && <>
      <div className="grid gap-2 sm:col-span-2 sm:grid-cols-2" role="group" aria-label="ReazonSpeech 模型版本">
        {reazonVariants.map((item) => {
          const installed = resources.assets.some((asset) => asset.id === item.id && asset.status === "installed");
          const active = installed && config?.asr.providerMode === "reazonSpeechLocal" &&
            config.asr.reazonVariant === item.variant;
          return <AsrModelCard key={item.id} label={item.label} active={active} installed={installed}
            disabled={!config} onChoose={() => onChooseReazon(item)} />;
        })}
      </div>
      <div className="space-y-1 sm:col-span-2">
        <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2">
          <input type="checkbox" checked={asr.reazonVadEnabled}
            onChange={(event) => patch({ reazonVadEnabled: event.target.checked })} />
          抗噪人声分段（Silero VAD）
        </label>
        <p className="text-slate-600">用于 Reazon 按键语音输入（PTT）的离线人声分段，保留原始人声音频，不做降噪。连续对话使用独立的实时流式判声。</p>
        {resources.assets.some((item) => item.id === "silero-vad" && item.status === "installed")
          ? <p className="text-slate-600">已就绪（约 1.8 MB）</p>
          : <div className="flex flex-wrap items-center gap-2 text-slate-600">
            <span>未下载（当前自动回退为基础音量分段）</span>
            <button type="button" className="w-fit justify-self-start font-medium text-teal-800 underline"
              onClick={() => navigate("silero-vad")}>前往资源中心下载</button>
          </div>}
      </div>
      <div className="space-y-1 sm:col-span-2">
        <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2">
          <input type="checkbox" checked={asr.reazonPauseComma}
            onChange={(event) => patch({ reazonPauseComma: event.target.checked })} />
          句中停顿自动补读点（、，实验）
        </label>
        <p className="text-slate-600">普通日语对话中，停顿和句中边界都明确时补上读点。</p>
        {resources.assets.some((item) => item.id === "reazon-punct-ja" && item.status === "installed")
          ? <p className="text-slate-600">标点增强模型已就绪（约 44 MB）</p>
          : <div className="flex flex-wrap items-center gap-2 text-slate-600">
            <span>未下载标点增强模型（当前仅使用高置信词法规则）</span>
            <button type="button" className="w-fit justify-self-start font-medium text-teal-800 underline"
              onClick={() => navigate("reazon-punct-ja")}>前往资源中心下载</button>
          </div>}
      </div>
      {!resources.assets.some((item) => item.kind === "sherpaOnnxRuntime" && item.status === "installed") &&
        <p className="text-slate-600 sm:col-span-2">
          启用 ReazonSpeech 还需要<a className="font-medium text-teal-800 underline" href="#sherpa-onnx-win-x64"
            onClick={followLink}>安装 sherpa-onnx 运行库</a>。
        </p>}
    </>}
    {asr.providerMode === "localWhisper" &&
      <div className="grid gap-2 sm:col-span-2 sm:grid-cols-2" role="group" aria-label="Whisper 模型版本">
        {whisperVariants.map((item) => {
          const installed = resources.assets.some((asset) => asset.id === item.id && asset.status === "installed");
          const active = installed && config?.asr.providerMode === "localWhisper" &&
            [item.modelId, item.id, `${item.modelId}.bin`].includes(config.asr.modelId.trim());
          return <AsrModelCard key={item.id} label={item.label} active={active} installed={installed}
            disabled={!config} onChoose={() => onChooseWhisper(item)} />;
        })}
      </div>}
    {asr.providerMode === "cloudAi" && <>
      <div className="sm:col-span-2">
        <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
          <input type="checkbox" checked={reuseLlm} onChange={(event) => patch({ cloudReuseLlm: event.target.checked })} />
          复用主对话接口与密钥
        </label>
      </div>
      {!reuseLlm && <>
        <label className="grid gap-1">
          云端识别服务地址（Base URL）
          <input className={fieldStyle} type="url" pattern="https?://.+" placeholder="留空沿用主对话地址" spellCheck={false}
            value={asr.cloudBaseUrl ?? ""} onChange={(event) => patch({ cloudBaseUrl: event.target.value })} />
        </label>
        <label className="grid gap-1">
          云端识别服务密钥（API Key）
          <input className={fieldStyle} type="password" autoComplete="off" placeholder="仅同站可沿用主密钥"
            value={asr.cloudApiKey ?? ""} onChange={(event) => patch({ cloudApiKey: event.target.value })} />
        </label>
      </>}
      <DetectModels state={models} />
      <div className="space-y-2 sm:col-span-2">
        <ProviderModelField label="云端识别模型" placeholder="gpt-4o-mini-transcribe / whisper-large-v3-turbo / FunAudioLLM/SenseVoiceSmall"
          value={asr.cloudModel ?? ""} state={models} onChange={(cloudModel) => patch({ cloudModel })} />
        <button type="button" className={`${fieldStyle} w-fit justify-self-start bg-white text-teal-800 disabled:opacity-40`}
          disabled={asr.cloudModel === bailianAsrModel} onClick={() => patch({ cloudModel: bailianAsrModel })}>
          快捷填入百炼 {bailianAsrModel}
        </button>
      </div>
      <p className="text-slate-600 sm:col-span-2">
        标准 OpenAI 兼容接口使用 <code>/audio/transcriptions</code>，推荐 Groq、硅基流动或 OpenAI。
        阿里云百炼（<code>*.aliyuncs.com</code>）已自动适配原生同步识别接口，推荐使用 <code>{bailianAsrModel}</code>。
      </p>
    </>}
  </fieldset>;
}

export function MicKeepAliveFields({ mode, setMode, releaseSeconds, setReleaseSeconds, autoDowngrade, setAutoDowngrade, status, statusError, disabled }: {
  mode: MicKeepAliveMode;
  setMode: (mode: MicKeepAliveMode) => void;
  releaseSeconds: string;
  setReleaseSeconds: (value: string) => void;
  autoDowngrade: boolean;
  setAutoDowngrade: (value: boolean) => void;
  status?: MicStatusDto;
  statusError: string;
  disabled: boolean;
}) {
  return <details className="group rounded-xl border border-slate-200 bg-white p-4">
    <summary className="inline-flex w-fit max-w-full justify-self-start cursor-pointer list-none items-center gap-1.5 font-medium [&::-webkit-details-marker]:hidden">
      <span className="shrink-0 text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
      <span className="truncate">
        麦克风保活 · {micModes[status?.effectiveMode ?? mode].name} · 当前设备 {status ? status.deviceName ?? "未连接" : "读取中…"}
      </span>
    </summary>
    <p className="my-2 text-slate-600">Windows 麦克风通道（WASAPI）负责采集声音。保活可以缩短下一次录音的等待时间。</p>
    <fieldset className="space-y-2" disabled={disabled}>
      {(Object.keys(micModes) as MicKeepAliveMode[]).map((key) => {
        const item = micModes[key];
        return (
          <div key={key} className="grid gap-1 rounded border border-slate-200 p-2">
            <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2 font-medium">
              <input name="mic-mode" type="radio" checked={mode === key} onChange={() => setMode(key)} />
              <span>{item.name}</span>
            </label>
            <span className="pl-5 text-slate-700">利 · {item.benefit}</span>
            <span className="pl-5 text-slate-600">弊 · {item.drawback}</span>
          </div>
        );
      })}
      {mode === "timed" && (
        <label className="inline-flex w-fit justify-self-start items-center gap-2">
          释放延迟（5–3600 秒）
          <input className="w-24 rounded border border-slate-300 px-2 py-1" type="number" min={5} max={3600} required
            value={releaseSeconds} onChange={(event) => setReleaseSeconds(event.target.value)} />
        </label>
      )}
      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
        <input type="checkbox" checked={autoDowngrade} onChange={(event) => setAutoDowngrade(event.target.checked)} />
        检测到蓝牙耳机时自动回退为仅录音时开麦
      </label>
    </fieldset>
    <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded bg-slate-50 p-2" aria-live="polite">
      <dt>默认麦克风</dt>
      <dd>{status ? status.deviceName ?? "未连接" : "读取中…"}</dd>
      <dt>蓝牙通话麦</dt>
      <dd>{status?.deviceName ? (status.isBluetooth ? "是" : "否") : "待检测"}</dd>
      <dt>实际生效模式</dt>
      <dd>{status ? micModes[status.effectiveMode].name : "读取中…"}</dd>
      <dt>采集状态</dt>
      <dd>{status ? status.recording ? "录音中" : status.streamOpen ? "设备保活中" : "设备已释放" : "读取中…"}</dd>
    </dl>
    {statusError && <p role="status" className="text-red-800">{statusError}</p>}
  </details>;
}
