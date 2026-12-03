import { useEffect, useRef, useState } from "react";
import { commands, type ClonedVoiceDto, type LlmConfig_Serialize, type TtsConfig_Serialize, type VoiceCloneSampleDto } from "../../bindings";
import { errorMessage } from "../../errors";
import { BrowseButton, fieldStyle, primaryButton } from "./PathPicker";

const defaultTargetModel = "qwen-audio-3.1-tts-flash";
const preferredNamePattern = /^[A-Za-z0-9_]{1,16}$/;
const buttonStyle = `${fieldStyle} bg-white disabled:opacity-40`;

type VoiceClonePanelProps = {
  tts: TtsConfig_Serialize;
  llm: LlmConfig_Serialize;
  onChange: (patch: Partial<TtsConfig_Serialize>) => void;
};

export function VoiceClonePanel({ tts, llm, onChange }: VoiceClonePanelProps) {
  const [sample, setSample] = useState<(VoiceCloneSampleDto & { path: string })>();
  const [preferredName, setPreferredName] = useState("");
  const [targetModel, setTargetModel] = useState(defaultTargetModel);
  const [voices, setVoices] = useState<ClonedVoiceDto[]>();
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<string>();
  const operation = useRef<symbol | null>(null);
  const player = useRef<HTMLAudioElement | null>(null);

  const cloudBaseUrl = tts.cloudBaseUrl?.trim() || null;
  const cloudApiKey = tts.cloudApiKey?.trim() || null;
  const effectiveUrl = cloudBaseUrl ?? llm.baseUrl.trim();
  const effectiveKey = cloudApiKey ?? llm.apiKey.trim();
  const disabled = busy || !effectiveKey;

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
  }, [effectiveUrl, effectiveKey]);

  async function run(message: string, work: (isCurrent: () => boolean) => Promise<void>) {
    if (!effectiveKey || operation.current !== null) return;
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
      setSample(undefined);
      const info = await commands.inspectVoiceCloneSample(path);
      if (isCurrent()) {
        setSample({ ...info, path });
        setStatus("");
      }
    });
  }

  function refresh() {
    return run("正在读取复刻音色…", async (isCurrent) => {
      const list = await commands.listClonedVoices(cloudBaseUrl, cloudApiKey);
      if (isCurrent()) {
        setVoices(list);
        setConfirmDelete(undefined);
        setStatus("");
      }
    });
  }

  function create() {
    if (!sample || !preferredNamePattern.test(preferredName) || !targetModel.trim()) return;
    return run("正在上传录音并复刻音色…", async (isCurrent) => {
      const voice = await commands.createClonedVoice(cloudBaseUrl, cloudApiKey, sample.path, preferredName, targetModel.trim());
      if (isCurrent()) {
        setVoices((current) => [voice, ...(current ?? []).filter(({ voiceId }) => voiceId !== voice.voiceId)]);
        setStatus(`已创建音色 ${voice.voiceId}`);
      }
    });
  }

  function preview(voice: ClonedVoiceDto) {
    if (!voice.targetModel) return;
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
    if (!voice.targetModel) return;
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

  function remove(voiceId: string) {
    setConfirmDelete(undefined);
    return run("正在删除音色…", async (isCurrent) => {
      await commands.deleteClonedVoice(cloudBaseUrl, cloudApiKey, voiceId);
      if (isCurrent()) {
        setVoices((current) => current?.filter((voice) => voice.voiceId !== voiceId));
        setStatus(`已删除音色 ${voiceId}`);
      }
    });
  }

  return (
    <details className="rounded-lg border border-slate-200 p-3 sm:col-span-2"
      onToggle={(event) => {
        if (event.currentTarget.open && !disabled && voices === undefined) void refresh();
      }}>
      <summary className="cursor-pointer font-medium">百炼 5–20 秒声音复刻</summary>
      <div className="mt-3 grid gap-3">
        {!effectiveKey && <p className="text-amber-800">请先填写百炼 API Key。语音服务密钥留空时沿用主对话密钥。</p>}
        <div className="flex flex-wrap items-center gap-2">
          <BrowseButton disabled={disabled}
            options={{ title: "选择参考录音", filters: [{ name: "参考音频", extensions: ["wav", "mp3", "m4a"] }] }}
            onSelect={inspect} onError={setStatus}>选择参考音频…</BrowseButton>
          <span className="min-w-0 break-all text-slate-600">
            {sample ? `${sample.fileName} · ${(sample.sizeBytes / 1024).toFixed(1)} KiB` : "WAV / MP3 / M4A，最大 7 MiB"}
          </span>
        </div>
        <div className="grid gap-2 sm:grid-cols-2">
          <label className="grid gap-1">
            音色前缀
            <input className={fieldStyle} value={preferredName} maxLength={16} spellCheck={false}
              placeholder="1–16 个英文字母、数字或下划线" disabled={disabled}
              onChange={(event) => setPreferredName(event.target.value)} />
            {preferredName && !preferredNamePattern.test(preferredName) &&
              <span className="text-xs text-red-800">前缀只能用英文字母、数字或下划线。</span>}
          </label>
          <label className="grid gap-1">
            目标模型
            <input className={fieldStyle} value={targetModel} spellCheck={false} disabled={disabled}
              onChange={(event) => setTargetModel(event.target.value)} />
          </label>
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="button" className={primaryButton} onClick={() => void create()}
            disabled={disabled || !sample || !preferredNamePattern.test(preferredName) || !targetModel.trim()}>开始复刻</button>
          <button type="button" className={buttonStyle} disabled={disabled} onClick={() => void refresh()}>刷新音色列表</button>
        </div>
        {status && <p role="status" className="break-all">{status}</p>}
        {effectiveKey && voices?.length === 0 && <p className="text-slate-600">暂无复刻音色。</p>}
        {!!effectiveKey && !!voices?.length && (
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
                      onClick={() => void remove(voice.voiceId)}>确认删除</button>
                    <button type="button" className={buttonStyle} onClick={() => setConfirmDelete(undefined)}>取消</button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
      </div>
    </details>
  );
}
