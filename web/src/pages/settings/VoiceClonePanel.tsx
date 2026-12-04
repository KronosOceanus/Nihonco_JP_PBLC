import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type ClonedVoiceDto, type LlmConfig_Serialize, type TtsConfig_Serialize, type VoiceCloneSampleDto } from "../../bindings";
import { errorMessage } from "../../errors";
import { BrowseButton, fieldStyle, primaryButton } from "./PathPicker";

const defaultTargetModel = "qwen-audio-3.1-tts-flash";
const targetModels = [
  [defaultTargetModel, "推荐 · 快速多语种"],
  ["qwen-audio-3.1-tts-plus", "高质量"],
  ["qwen-audio-3.0-tts-plus", "3.0 稳定版"],
] as const;
const maxRecordingSecs = 25;
const buttonStyle = `${fieldStyle} bg-white disabled:opacity-40`;
const tokenPlanError = "检测到 Token Plan 套餐地址或密钥，声音复刻不适用 Token Plan，请在上方云端语音地址与密钥中切换到百炼通用地址（例如您的业务空间通用地址 https://llm-xxx.cn-beijing.maas.aliyuncs.com/...）和百炼通用 API Key。";

export function cloneConnectionError(baseUrl: string, apiKey: string) {
  let host = "";
  try {
    const url = new URL(baseUrl.trim());
    if (url.protocol === "http:" || url.protocol === "https:") host = url.hostname;
  } catch { /* Missing or malformed URL. */ }
  if (host.startsWith("token-plan.") || apiKey.trim().startsWith("sk-sp-")) return tokenPlanError;
  if (!host.endsWith(".maas.aliyuncs.com") && host !== "dashscope.aliyuncs.com" && host !== "dashscope-intl.aliyuncs.com") {
    return "请填写有效的百炼通用地址或业务空间通用地址。";
  }
  if (!apiKey.trim()) return "请先填写百炼 API Key。语音服务密钥留空时沿用主对话密钥。";
  return "";
}

export function hasClonedVoice(tts: Pick<TtsConfig_Serialize, "cloudModel" | "cloudVoice">) {
  const model = tts.cloudModel?.trim().toLowerCase() ?? "";
  const voice = tts.cloudVoice?.trim().toLowerCase() ?? "";
  return model.startsWith("qwen3-tts-vc-") || voice.startsWith("qwen-tts-vc-") || voice.startsWith("qwen3-tts-vc-") ||
    (!!model && voice.startsWith(`${model}-`) && /^[^-]+-.+/.test(voice.slice(model.length + 1)));
}

type Recording = { id?: number; startedAt?: number; finishing?: boolean };

type VoiceClonePanelProps = {
  tts: TtsConfig_Serialize;
  llm: LlmConfig_Serialize;
  onChange: (patch: Pick<TtsConfig_Serialize, "cloudModel" | "cloudVoice">) => void;
};

export function VoiceClonePanel({ tts, llm, onChange }: VoiceClonePanelProps) {
  const [sample, setSample] = useState<VoiceCloneSampleDto>();
  const [preferredName, setPreferredName] = useState("");
  const initialTarget = tts.cloudModel?.trim() || defaultTargetModel;
  const [modelOption, setModelOption] = useState(() => targetModels.some(([id]) => id === initialTarget) ? initialTarget : "custom");
  const [customModel, setCustomModel] = useState(() => modelOption === "custom" ? initialTarget : "");
  const targetModel = modelOption === "custom" ? customModel.trim() : modelOption;
  const qwenAudioEnrollment = /^(qwen-audio-|cosyvoice)/i.test(targetModel);
  const prefixHint = qwenAudioEnrollment ? "1–10 个英文字母或数字" : "1–16 个英文字母、数字或下划线";
  const validPrefix = (qwenAudioEnrollment ? /^[A-Za-z0-9]{1,10}$/ : /^[A-Za-z0-9_]{1,16}$/).test(preferredName);
  const [voices, setVoices] = useState<ClonedVoiceDto[]>();
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<string>();
  const operation = useRef<symbol | null>(null);
  const player = useRef<HTMLAudioElement | null>(null);
  const referencePlayer = useRef<HTMLAudioElement>(null);
  const [capturePhase, setCapturePhase] = useState<"starting" | "recording" | "finishing">();
  const [elapsed, setElapsed] = useState(0);
  const capture = useRef<Recording | null>(null);

  const effectiveUrl = tts.cloudBaseUrl?.trim() || llm.baseUrl.trim();
  const effectiveKey = tts.cloudApiKey?.trim() || llm.apiKey.trim();
  const connectionError = cloneConnectionError(effectiveUrl, effectiveKey);
  const localDisabled = busy || !!capturePhase;
  const disabled = localDisabled || !!connectionError;

  useEffect(() => {
    setVoices(undefined);
    setConfirmDelete(undefined);
    setStatus("");
    setBusy(false);
    return () => {
      operation.current = null;
      player.current?.pause();
      player.current = null;
    };
  }, [effectiveUrl, effectiveKey, qwenAudioEnrollment]);

  useEffect(() => () => {
    const recording = capture.current;
    capture.current = null;
    if (recording?.id !== undefined) void commands.cancelSystemAudioCapture(recording.id).catch(() => undefined);
  }, []);

  async function startRecording() {
    if (capture.current || operation.current) return;
    const recording: Recording = {};
    capture.current = recording;
    player.current?.pause();
    referencePlayer.current?.pause();
    setStatus("");
    setElapsed(0);
    setCapturePhase("starting");
    try {
      const id = await commands.startSystemAudioCapture();
      if (capture.current !== recording) {
        await commands.cancelSystemAudioCapture(id);
        return;
      }
      recording.id = id;
      recording.startedAt = performance.now();
      setCapturePhase("recording");
    } catch (failure) {
      if (capture.current === recording) {
        capture.current = null;
        setCapturePhase(undefined);
        setStatus(errorMessage(failure));
      }
    }
  }

  const finishRecording = useCallback(async (cancel: boolean) => {
    const recording = capture.current;
    if (recording?.id === undefined || recording.finishing) return;
    recording.finishing = true;
    setCapturePhase("finishing");
    try {
      if (cancel) {
        await commands.cancelSystemAudioCapture(recording.id);
      } else {
        const info = await commands.stopSystemAudioCapture(recording.id);
        if (capture.current === recording) setSample(info);
      }
      if (capture.current === recording) setStatus(cancel ? "已取消录制" : "电脑声音已录制，可先试听参考音频");
    } catch (failure) {
      if (capture.current === recording) setStatus(errorMessage(failure));
    } finally {
      if (capture.current === recording) {
        capture.current = null;
        setCapturePhase(undefined);
      }
    }
  }, []);

  useEffect(() => {
    if (capturePhase !== "recording") return;
    const startedAt = capture.current?.startedAt ?? performance.now();
    const timer = window.setInterval(() => {
      setElapsed(Math.min(maxRecordingSecs, Math.floor((performance.now() - startedAt) / 1000)));
    }, 200);
    const limit = window.setTimeout(() => void finishRecording(false), maxRecordingSecs * 1000);
    return () => {
      window.clearInterval(timer);
      window.clearTimeout(limit);
    };
  }, [capturePhase, finishRecording]);

  async function run(message: string, work: (isCurrent: () => boolean) => Promise<void>) {
    if (capture.current || operation.current !== null) return;
    const current = Symbol();
    operation.current = current;
    const isCurrent = () => operation.current === current;
    setBusy(true);
    setStatus(message);
    try {
      await work(isCurrent);
    } catch (failure) {
      if (isCurrent()) setStatus(errorMessage(failure));
    } finally {
      if (isCurrent()) {
        operation.current = null;
        setBusy(false);
      }
    }
  }

  function inspect(path: string) {
    return run("正在校验参考音频…", async (isCurrent) => {
      const info = await commands.inspectVoiceCloneSample(path);
      if (isCurrent()) {
        setSample(info);
        setStatus("");
      }
    });
  }

  function refresh() {
    if (connectionError) return;
    return run("正在读取复刻音色…", async (isCurrent) => {
      const list = await commands.listClonedVoices(effectiveUrl, effectiveKey, targetModel || null);
      if (isCurrent()) {
        setVoices(list);
        setConfirmDelete(undefined);
        setStatus("");
      }
    });
  }

  function create() {
    if (connectionError || !sample || !validPrefix || !targetModel) return;
    return run("正在上传录音并复刻音色…", async (isCurrent) => {
      const voice = await commands.createClonedVoice(effectiveUrl, effectiveKey, sample.path, preferredName, targetModel);
      if (isCurrent()) {
        setVoices((current) => [voice, ...(current ?? []).filter(({ voiceId }) => voiceId !== voice.voiceId)]);
        setStatus(`已创建音色 ${voice.voiceId}`);
      }
    });
  }

  function preview(voice: ClonedVoiceDto) {
    if (connectionError || !voice.targetModel) return;
    const draft = { ...tts, cloudModel: voice.targetModel, cloudVoice: voice.voiceId };
    return run("正在生成日语试听…", async (isCurrent) => {
      player.current?.pause();
      player.current = null;
      const wav = await commands.previewTts(draft, null);
      if (!isCurrent()) return;
      const audio = new Audio(`data:audio/wav;base64,${wav}`);
      player.current = audio;
      await audio.play();
      if (isCurrent()) setStatus("正在播放日语试听");
      audio.onended = () => {
        if (player.current === audio) {
          player.current = null;
          setStatus((current) => current === "正在播放日语试听" ? "试听完成" : current);
        }
      };
    });
  }

  function apply(voice: ClonedVoiceDto) {
    if (connectionError || !voice.targetModel) return;
    const patch = { cloudModel: voice.targetModel, cloudVoice: voice.voiceId };
    return run("正在将音色应用到桌宠…", async (isCurrent) => {
      const config = await commands.getConfig();
      if (!isCurrent()) return;
      await commands.updateConfig({ ...config, tts: { ...tts, ...patch } }, "tts");
      if (isCurrent()) {
        onChange(patch);
        setStatus(`已应用音色 ${voice.voiceId}`);
      }
    });
  }

  function remove({ voiceId, targetModel }: ClonedVoiceDto) {
    if (connectionError) return;
    setConfirmDelete(undefined);
    return run("正在删除音色…", async (isCurrent) => {
      await commands.deleteClonedVoice(effectiveUrl, effectiveKey, voiceId, targetModel ?? null);
      if (isCurrent()) {
        setVoices((current) => current?.filter((voice) => voice.voiceId !== voiceId));
        setStatus(`已删除音色 ${voiceId}`);
      }
    });
  }

  return (
    <section className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:col-span-2" aria-label="百炼声音复刻">
        {connectionError && <p role="alert" className="rounded border border-orange-300 bg-orange-50 p-2 font-medium text-red-900 break-words">{connectionError}</p>}
        {tts.cloudVoice && <p className="break-all text-slate-700">当前复刻声线 {tts.cloudVoice} · {tts.cloudModel}</p>}
        <div className="flex flex-wrap items-center gap-2">
          <BrowseButton disabled={localDisabled}
            options={{ title: "选择参考录音", filters: [{ name: "参考音频", extensions: ["wav", "mp3", "m4a"] }] }}
            onSelect={inspect} onError={setStatus}>选择参考音频…</BrowseButton>
          {!capturePhase && <button type="button" className={buttonStyle} disabled={busy} onClick={() => void startRecording()}>
            🎧 录制电脑声音（5–20秒）
          </button>}
          {capturePhase === "starting" && <span role="status">正在打开默认播放设备…</span>}
          {capturePhase === "recording" && <>
            <span>已录制 {elapsed} 秒 / {maxRecordingSecs} 秒</span>
            <button type="button" className={buttonStyle} onClick={() => void finishRecording(false)}>停止录制</button>
            <button type="button" className={buttonStyle} onClick={() => void finishRecording(true)}>取消</button>
          </>}
          {capturePhase === "finishing" && <span role="status">正在结束录制…</span>}
          <span className="min-w-0 break-all text-slate-600">
            {sample ? [sample.fileName, `${(sample.sizeBytes / 1024).toFixed(1)} KiB`,
              sample.durationSecs == null ? null : `${sample.durationSecs.toFixed(1)} 秒`].filter(Boolean).join(" · ") : "WAV / MP3 / M4A，最大 7 MiB"}
          </span>
        </div>
        {sample?.previewDataUri && !capturePhase && <audio ref={referencePlayer} className="w-full" controls preload="metadata"
          src={sample.previewDataUri} aria-label="试听录制的参考音频" />}
        <div className="grid gap-2 sm:grid-cols-2">
          <label className="grid gap-1">
            音色前缀
            <input className={fieldStyle} value={preferredName} maxLength={qwenAudioEnrollment ? 10 : 16} spellCheck={false}
              placeholder={prefixHint} disabled={localDisabled}
              onChange={(event) => setPreferredName(event.target.value)} />
            {preferredName && !validPrefix && <span className="text-xs text-red-800">前缀须为 {prefixHint}。</span>}
          </label>
          <label className="grid gap-1">
            目标模型
            <select className={fieldStyle} value={modelOption} disabled={localDisabled}
              onChange={(event) => setModelOption(event.target.value)}>
              {targetModels.map(([id, label]) => <option key={id} value={id}>{id}（{label}）</option>)}
              <option value="custom">自定义模型…</option>
            </select>
            {modelOption === "custom" && <input className={fieldStyle} value={customModel} spellCheck={false} disabled={localDisabled}
              aria-label="自定义目标模型 ID" placeholder="输入目标模型 ID" onChange={(event) => setCustomModel(event.target.value)} />}
          </label>
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="button" className={primaryButton} onClick={() => void create()}
            disabled={disabled || !sample || !validPrefix || !targetModel}>开始复刻</button>
          <button type="button" className={buttonStyle} disabled={disabled} onClick={() => void refresh()}>刷新音色列表</button>
        </div>
        {status && <p role="status" className="break-all">{status}</p>}
        {!connectionError && voices?.length === 0 && <p className="text-slate-600">暂无复刻音色。</p>}
        {!connectionError && !!voices?.length && (
          <ul className="grid gap-2" aria-label="已复刻音色">
            {voices.map((voice) => (
              <li key={voice.voiceId} className="grid gap-1 rounded border border-slate-200 p-2">
                <span className="break-all font-medium">{voice.preferredName || voice.voiceId}</span>
                <span className="break-all text-xs text-slate-600">
                  {[voice.preferredName && voice.voiceId, voice.targetModel || "百炼未返回目标模型", voice.createdAt, voice.status].filter(Boolean).join(" · ")}
                </span>
                <div className="flex flex-wrap gap-2">
                  <button type="button" className={buttonStyle} disabled={disabled || !voice.targetModel}
                    onClick={() => void preview(voice)}>日语试听</button>
                  <button type="button" className={buttonStyle} disabled={disabled || !voice.targetModel}
                    onClick={() => void apply(voice)}>设为当前声线</button>
                  <button type="button" className={`${buttonStyle} text-red-800`} disabled={disabled}
                    onClick={() => setConfirmDelete(voice.voiceId)}>删除</button>
                </div>
                {confirmDelete === voice.voiceId && (
                  <div className="flex flex-wrap items-center gap-2">
                    <span>{tts.cloudVoice === voice.voiceId ? "删除当前音色后，需重新选择桌宠声线。" : "确认永久删除此音色？"}</span>
                    <button type="button" className={`${buttonStyle} text-red-800`} disabled={disabled}
                      onClick={() => void remove(voice)}>确认删除</button>
                    <button type="button" className={buttonStyle} onClick={() => setConfirmDelete(undefined)}>取消</button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
    </section>
  );
}
