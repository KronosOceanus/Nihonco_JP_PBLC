import { providerDraftKey } from "./providerDraftKey";
import { useCallback, useEffect, useId, useRef, useState } from "react";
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
const tokenPlanError = "检测到 Token Plan 套餐地址或密钥，声音复刻不适用 Token Plan，请在上方云端语音地址与密钥中切换到百炼通用地址（如业务空间通用地址 https://llm-xxx.<地域>.maas.aliyuncs.com/... 或标准通用地址 https://dashscope.aliyuncs.com）和百炼通用 API Key。";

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
  if (!apiKey.trim()) return "请先填写百炼 API Key。仅同站可沿用主对话密钥。";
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
  onChange: (patch: Partial<Pick<TtsConfig_Serialize, "cloudModel" | "cloudVoice" | "cloudVoiceLabels">>) => void;
  onReferenceLanguageChange: (japanese: boolean) => void;
};

function formatPlaybackTime(seconds: number) {
  const whole = Math.floor(seconds);
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}

export function VoiceClonePanel({ tts, llm, onChange, onReferenceLanguageChange }: VoiceClonePanelProps) {
  const idPrefix = useId();
  const [sample, setSample] = useState<VoiceCloneSampleDto>();
  const [displayNameInput, setDisplayNameInput] = useState("");
  const initialTarget = tts.cloudModel?.trim() || defaultTargetModel;
  const [modelOption, setModelOption] = useState(() => targetModels.some(([id]) => id === initialTarget) ? initialTarget : "custom");
  const [customModel, setCustomModel] = useState(() => modelOption === "custom" ? initialTarget : "");
  const targetModel = modelOption === "custom" ? customModel.trim() : modelOption;
  const qwenAudioEnrollment = /^(qwen-audio-|cosyvoice)/i.test(targetModel);
  const validDisplayName = displayNameInput.trim().length > 0 && displayNameInput.trim().length <= 40;
  const [voices, setVoices] = useState<ClonedVoiceDto[]>();
  const [selectedVoiceId, setSelectedVoiceId] = useState(() => tts.cloudVoice?.trim() ?? "");
  const [loadingVoices, setLoadingVoices] = useState(false);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<string>();
  const [renamingId, setRenamingId] = useState<string>();
  const [renameDraft, setRenameDraft] = useState("");
  const operation = useRef<symbol | null>(null);
  const listRevision = useRef(0);
  const player = useRef<HTMLAudioElement | null>(null);
  const referencePlayer = useRef<HTMLAudioElement>(null);
  const [referencePlaying, setReferencePlaying] = useState(false);
  const [referenceTime, setReferenceTime] = useState(0);
  const [referenceDuration, setReferenceDuration] = useState(0);
  const [confirmClear, setConfirmClear] = useState(false);
  const [capturePhase, setCapturePhase] = useState<"starting" | "recording" | "finishing">();
  const [elapsed, setElapsed] = useState(0);
  const capture = useRef<Recording | null>(null);

  const effectiveUrl = tts.cloudBaseUrl?.trim() || llm.baseUrl.trim();
  const effectiveKey = providerDraftKey(llm, tts.cloudBaseUrl, tts.cloudApiKey);
  const connectionError = cloneConnectionError(effectiveUrl, effectiveKey);
  const localDisabled = busy || !!capturePhase;
  const disabled = localDisabled || !!connectionError;
  const labels = tts.cloudVoiceLabels ?? {};
  const activeVoiceId = tts.cloudVoice?.trim() ?? "";

  const displayNameOf = useCallback((voice: Pick<ClonedVoiceDto, "voiceId" | "preferredName">) => {
    const saved = labels[voice.voiceId]?.trim();
    return saved || voice.preferredName?.trim() || voice.voiceId;
  }, [labels]);

  const fetchVoices = useCallback(async (showStatus: boolean) => {
    if (connectionError) return;
    const rev = ++listRevision.current;
    setLoadingVoices(true);
    if (showStatus) setStatus("正在读取复刻音色…");
    try {
      const list = await commands.listClonedVoices(effectiveUrl, tts.cloudApiKey ?? null, targetModel || null);
      if (rev !== listRevision.current) return;
      setVoices(list);
      setConfirmDelete(undefined);
      setSelectedVoiceId((current) => {
        if (current && list.some((v) => v.voiceId === current)) return current;
        if (activeVoiceId && list.some((v) => v.voiceId === activeVoiceId)) return activeVoiceId;
        return list[0]?.voiceId ?? activeVoiceId;
      });
      if (showStatus) setStatus("");
    } catch (failure) {
      if (rev === listRevision.current) setStatus(errorMessage(failure));
    } finally {
      if (rev === listRevision.current) setLoadingVoices(false);
    }
  }, [connectionError, effectiveUrl, tts.cloudApiKey, targetModel, activeVoiceId]);

  useEffect(() => {
    listRevision.current++;
    setVoices(undefined);
    setConfirmDelete(undefined);
    setRenamingId(undefined);
    setStatus("");
    setBusy(false);
    setLoadingVoices(false);
    if (connectionError) return () => {
      operation.current = null;
      player.current?.pause();
      player.current = null;
    };
    const timer = window.setTimeout(() => {
      void fetchVoices(false);
    }, 350);
    return () => {
      window.clearTimeout(timer);
      listRevision.current++;
      operation.current = null;
      player.current?.pause();
      player.current = null;
    };
  }, [effectiveUrl, effectiveKey, qwenAudioEnrollment, connectionError, fetchVoices]);

  useEffect(() => () => {
    const recording = capture.current;
    capture.current = null;
    if (recording?.id !== undefined) void commands.cancelSystemAudioCapture(recording.id).catch(() => undefined);
  }, []);

  async function persistLabels(nextLabels: Record<string, string>) {
    onChange({ cloudVoiceLabels: nextLabels });
    try {
      const config = await commands.getConfig();
      await commands.updateConfig({
        ...config,
        tts: { ...config.tts, cloudVoiceLabels: nextLabels },
      }, "tts");
    } catch {
      // Draft already holds the updated label; user can still apply via voice settings.
    }
  }

  function resetReferencePlayer() {
    const audio = referencePlayer.current;
    if (audio) {
      audio.pause();
      if (audio.readyState > 0) audio.currentTime = 0;
    }
    setReferencePlaying(false);
    setReferenceTime(0);
    setReferenceDuration(0);
    setConfirmClear(false);
  }

  async function toggleReferencePlayback() {
    const audio = referencePlayer.current;
    if (!audio) return;
    if (!audio.paused) {
      audio.pause();
      return;
    }
    player.current?.pause();
    try {
      await audio.play();
    } catch (failure) {
      if (referencePlayer.current === audio) setStatus(errorMessage(failure));
    }
  }

  function clearReference() {
    resetReferencePlayer();
    setSample(undefined);
    setStatus("已清除参考音频");
  }

  async function startRecording() {
    if (capture.current || operation.current) return;
    const recording: Recording = {};
    capture.current = recording;
    player.current?.pause();
    resetReferencePlayer();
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
        resetReferencePlayer();
        setSample(info);
        if (referencePlayer.current && sample?.previewDataUri === info.previewDataUri) {
          referencePlayer.current.load();
        }
        setStatus("");
      }
    });
  }

  function create() {
    const label = displayNameInput.trim();
    if (connectionError || !sample || !validDisplayName || !targetModel) return;
    return run("正在上传录音并复刻音色…", async (isCurrent) => {
      const voice = await commands.createClonedVoice(
        effectiveUrl, tts.cloudApiKey ?? null, sample.path, label, targetModel,
        qwenAudioEnrollment && tts.cloudCloneReferenceJapanese,
      );
      if (isCurrent()) {
        const nextLabels = { ...labels, [voice.voiceId]: label };
        await persistLabels(nextLabels);
        setVoices((current) => [voice, ...(current ?? []).filter(({ voiceId }) => voiceId !== voice.voiceId)]);
        setSelectedVoiceId(voice.voiceId);
        setDisplayNameInput("");
        setStatus(`已创建音色「${label}」`);
      }
    });
  }

  function preview(voice: ClonedVoiceDto) {
    if (connectionError || !voice.targetModel) return;
    const draft = { ...tts, cloudModel: voice.targetModel, cloudVoice: voice.voiceId };
    return run("正在生成日语试听…", async (isCurrent) => {
      referencePlayer.current?.pause();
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
    const patch = { cloudModel: voice.targetModel, cloudVoice: voice.voiceId, cloudVoiceLabels: labels };
    return run("正在将音色应用到桌宠…", async (isCurrent) => {
      const config = await commands.getConfig();
      if (!isCurrent()) return;
      await commands.updateConfig({ ...config, tts: { ...tts, ...patch } }, "tts");
      if (isCurrent()) {
        onChange(patch);
        setStatus(`已应用声线「${displayNameOf(voice)}」`);
      }
    });
  }

  function remove(voice: ClonedVoiceDto) {
    if (connectionError) return;
    setConfirmDelete(undefined);
    const name = displayNameOf(voice);
    return run("正在删除音色…", async (isCurrent) => {
      await commands.deleteClonedVoice(effectiveUrl, tts.cloudApiKey ?? null, voice.voiceId, voice.targetModel ?? null);
      if (isCurrent()) {
        const nextList = (voices ?? []).filter((item) => item.voiceId !== voice.voiceId);
        setVoices(nextList);
        if (labels[voice.voiceId] !== undefined) {
          const nextLabels = { ...labels };
          delete nextLabels[voice.voiceId];
          await persistLabels(nextLabels);
        }
        setSelectedVoiceId((current) => {
          if (current !== voice.voiceId) return current;
          return nextList.find((v) => v.voiceId === activeVoiceId)?.voiceId ?? nextList[0]?.voiceId ?? "";
        });
        setStatus(`已删除音色「${name}」`);
      }
    });
  }

  async function saveRename(voiceId: string) {
    const trimmed = renameDraft.trim();
    if (!trimmed || trimmed.length > 40) return;
    const nextLabels = { ...labels, [voiceId]: trimmed };
    setRenamingId(undefined);
    setRenameDraft("");
    await persistLabels(nextLabels);
    setStatus(`已将显示名更新为「${trimmed}」`);
  }

  const allVoices: ClonedVoiceDto[] = (() => {
    const list = voices ?? [];
    if (activeVoiceId && !list.some((v) => v.voiceId === activeVoiceId)) {
      return [{
        voiceId: activeVoiceId,
        targetModel: tts.cloudModel ?? null,
        createdAt: null,
        preferredName: null,
        status: null,
      }, ...list];
    }
    return list;
  })();

  const selectedVoice = allVoices.find((v) => v.voiceId === selectedVoiceId)
    ?? allVoices.find((v) => v.voiceId === activeVoiceId)
    ?? allVoices[0];
  const isSelectedActive = !!selectedVoice && selectedVoice.voiceId === activeVoiceId &&
    (!selectedVoice.targetModel || selectedVoice.targetModel === tts.cloudModel);

  return (
    <section className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:col-span-2" aria-label="百炼声音复刻">
      {connectionError && <p role="alert" className="rounded border border-orange-300 bg-orange-50 p-2 font-medium text-red-900 break-words">{connectionError}</p>}

      {!connectionError && (
        <div className="grid gap-2 rounded-lg border border-slate-200 bg-slate-50/70 p-2.5">
          <div className="flex flex-wrap items-center gap-2">
            <label htmlFor={`${idPrefix}-active-voice`} className="w-fit font-medium text-slate-800">
              当前复刻声线
            </label>
            {allVoices.length > 0 ? (
              <select id={`${idPrefix}-active-voice`} className={`${fieldStyle} min-w-40 max-w-full flex-1 bg-white`}
                value={selectedVoice?.voiceId ?? ""} disabled={localDisabled}
                onChange={(event) => {
                  setSelectedVoiceId(event.target.value);
                  setConfirmDelete(undefined);
                }}>
                {allVoices.map((voice) => (
                  <option key={voice.voiceId} value={voice.voiceId}>
                    {displayNameOf(voice)}{voice.voiceId === activeVoiceId ? "（当前使用）" : ""}
                  </option>
                ))}
              </select>
            ) : (
              <span className="text-slate-600">
                {loadingVoices ? "正在读取已复刻声线…" : "暂无已复刻声线"}
              </span>
            )}
            <button type="button" className={`${buttonStyle} text-xs`}
              disabled={disabled || loadingVoices} onClick={() => void fetchVoices(true)}>
              {loadingVoices ? "读取中…" : "刷新"}
            </button>
          </div>
          {selectedVoice && (
            <div className="flex flex-wrap items-center gap-2">
              <button type="button" className={buttonStyle} disabled={disabled || !selectedVoice.targetModel}
                onClick={() => void preview(selectedVoice)}>日语试听</button>
              <button type="button" className={isSelectedActive ? buttonStyle : primaryButton}
                disabled={disabled || !selectedVoice.targetModel || isSelectedActive}
                onClick={() => void apply(selectedVoice)}>
                {isSelectedActive ? "已设为当前声线" : "设为当前声线"}
              </button>
              <button type="button" className={`${buttonStyle} text-red-800`} disabled={disabled}
                onClick={() => setConfirmDelete(`top:${selectedVoice.voiceId}`)}>删除</button>
            </div>
          )}
          {selectedVoice && confirmDelete === `top:${selectedVoice.voiceId}` && (
            <div className="flex flex-wrap items-center gap-2 text-sm">
              <span>{activeVoiceId === selectedVoice.voiceId ? "删除当前声线后，需重新选择桌宠声线。" : `确认永久删除「${displayNameOf(selectedVoice)}」？`}</span>
              <button type="button" className={`${buttonStyle} text-red-800`} disabled={disabled}
                onClick={() => void remove(selectedVoice)}>确认删除</button>
              <button type="button" className={buttonStyle} onClick={() => setConfirmDelete(undefined)}>取消</button>
            </div>
          )}
        </div>
      )}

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
      <p className="text-xs text-slate-600">推荐录制 10–20 秒同一人的日语完整句。全程语速平稳，尾句从容，避免过长空白与削波。百炼默认重点取前 10 秒。</p>
      {qwenAudioEnrollment && <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2">
        <input type="checkbox" checked={tts.cloudCloneReferenceJapanese} disabled={localDisabled}
          onChange={(event) => onReferenceLanguageChange(event.target.checked)} />
        参考音频为日语（附带 ja 语言提示）
      </label>}

      {sample && !capturePhase && <div className="grid gap-2 rounded-lg border border-slate-200 px-3 py-2">
        <div className="flex flex-wrap items-center gap-2">
          {sample.previewDataUri && <>
            <audio ref={referencePlayer} preload="metadata" src={sample.previewDataUri}
              onDurationChange={(event) => {
                const duration = event.currentTarget.duration;
                setReferenceDuration(Number.isFinite(duration) ? duration : 0);
              }}
              onTimeUpdate={(event) => setReferenceTime(event.currentTarget.currentTime)}
              onPlay={() => setReferencePlaying(true)}
              onPause={() => setReferencePlaying(false)}
              onEnded={() => setReferencePlaying(false)} />
            <button type="button" className={buttonStyle} disabled={localDisabled}
              onClick={() => void toggleReferencePlayback()}>{referencePlaying ? "暂停" : "播放"}</button>
            <input type="range" className="min-w-20 flex-1 accent-teal-700"
              aria-label="参考音频播放进度" min={0} max={referenceDuration || 1} step={0.01}
              value={Math.min(referenceTime, referenceDuration)} disabled={!referenceDuration || localDisabled}
              onChange={(event) => {
                const audio = referencePlayer.current;
                if (audio) {
                  audio.currentTime = event.currentTarget.valueAsNumber;
                  setReferenceTime(audio.currentTime);
                }
              }} />
            <span className="tabular-nums text-slate-600">
              {formatPlaybackTime(referenceTime)} / {formatPlaybackTime(referenceDuration || sample.durationSecs || 0)}
            </span>
          </>}
          <button type="button" className={`${buttonStyle} ml-auto`} disabled={localDisabled}
            onClick={() => setConfirmClear(true)}>清除</button>
        </div>
        {confirmClear && <div className="flex flex-wrap items-center gap-2">
          <span>确认清除这段参考音频？</span>
          <button type="button" className={`${buttonStyle} text-red-800`} disabled={localDisabled}
            onClick={clearReference}>确认清除</button>
          <button type="button" className={buttonStyle} onClick={() => setConfirmClear(false)}>取消</button>
        </div>}
      </div>}

      <div className="grid gap-2 sm:grid-cols-2">
        <div className="grid content-start gap-1">
          <label htmlFor={`${idPrefix}-voice-name`} className="w-fit justify-self-start">音色名称（显示名）</label>
          <input id={`${idPrefix}-voice-name`} className={fieldStyle} value={displayNameInput} maxLength={40}
            placeholder="例如：日和 / ひより / 温柔女声" disabled={localDisabled}
            onChange={(event) => setDisplayNameInput(event.target.value)} />
          <span className="text-xs text-slate-600">支持中文、日文假名或英文，后台自动转为 10 位以内字母前缀。</span>
        </div>
        <div className="grid content-start gap-1">
          <label htmlFor={`${idPrefix}-target-model`} className="w-fit justify-self-start">目标模型</label>
          <select id={`${idPrefix}-target-model`} className={fieldStyle} value={modelOption} disabled={localDisabled}
            onChange={(event) => setModelOption(event.target.value)}>
            {targetModels.map(([id, label]) => <option key={id} value={id}>{id}（{label}）</option>)}
            <option value="custom">自定义模型…</option>
          </select>
          {modelOption === "custom" && <input className={fieldStyle} value={customModel} spellCheck={false} disabled={localDisabled}
            aria-label="自定义目标模型 ID" placeholder="输入目标模型 ID" onChange={(event) => setCustomModel(event.target.value)} />}
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={primaryButton} onClick={() => void create()}
          disabled={disabled || !sample || !validDisplayName || !targetModel}>开始复刻</button>
        {status && <span role="status" className="break-all text-slate-700">{status}</span>}
      </div>

      {!connectionError && !!voices?.length && (
        <details className="group rounded-lg border border-slate-200 p-2.5">
          <summary className="inline-flex w-fit justify-self-start cursor-pointer list-none items-center gap-1.5 font-medium text-slate-800 [&::-webkit-details-marker]:hidden">
            <span className="text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
            <span>详细信息（共 {voices.length} 个复刻声线）</span>
          </summary>
          <ul className="mt-2 grid gap-2" aria-label="复刻声线详细信息">
            {voices.map((voice) => {
              const name = displayNameOf(voice);
              const editing = renamingId === voice.voiceId;
              return (
                <li key={voice.voiceId} className="grid gap-1 rounded border border-slate-200 p-2">
                  {editing ? (
                    <div className="flex flex-wrap items-center gap-2">
                      <input className={`${fieldStyle} min-w-36 flex-1`} value={renameDraft} maxLength={40}
                        aria-label="修改显示名" placeholder="输入新的显示名"
                        onChange={(event) => setRenameDraft(event.target.value)}
                        onKeyDown={(event) => {
                          if (event.key === "Enter") {
                            event.preventDefault();
                            void saveRename(voice.voiceId);
                          } else if (event.key === "Escape") {
                            setRenamingId(undefined);
                          }
                        }} />
                      <button type="button" className={buttonStyle} disabled={!renameDraft.trim()}
                        onClick={() => void saveRename(voice.voiceId)}>保存名称</button>
                      <button type="button" className={buttonStyle} onClick={() => setRenamingId(undefined)}>取消</button>
                    </div>
                  ) : (
                    <span className="break-all font-medium">
                      {name}{voice.voiceId === activeVoiceId ? "（当前使用）" : ""}
                    </span>
                  )}
                  <span className="break-all text-xs text-slate-600">
                    真实 ID：{voice.voiceId}
                    {voice.targetModel ? ` · ${voice.targetModel}` : " · 百炼未返回目标模型"}
                    {voice.createdAt ? ` · ${voice.createdAt}` : ""}
                    {voice.status ? ` · ${voice.status}` : ""}
                  </span>
                  <div className="flex flex-wrap gap-2">
                    <button type="button" className={buttonStyle} disabled={disabled || !voice.targetModel}
                      onClick={() => void preview(voice)}>日语试听</button>
                    {!editing && (
                      <button type="button" className={buttonStyle} disabled={localDisabled}
                        onClick={() => {
                          setRenamingId(voice.voiceId);
                          setRenameDraft(name);
                        }}>改名</button>
                    )}
                    <button type="button" className={`${buttonStyle} text-red-800`} disabled={disabled}
                      onClick={() => setConfirmDelete(`detail:${voice.voiceId}`)}>删除</button>
                  </div>
                  {confirmDelete === `detail:${voice.voiceId}` && (
                    <div className="flex flex-wrap items-center gap-2">
                      <span>{activeVoiceId === voice.voiceId ? "删除当前声线后，需重新选择桌宠声线。" : `确认永久删除「${name}」？`}</span>
                      <button type="button" className={`${buttonStyle} text-red-800`} disabled={disabled}
                        onClick={() => void remove(voice)}>确认删除</button>
                      <button type="button" className={buttonStyle} onClick={() => setConfirmDelete(undefined)}>取消</button>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </details>
      )}
    </section>
  );
}
