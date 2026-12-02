import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { AvatarAudioPlayer } from "../../avatar/audio_player";
import { commands, type ScenePresetDto, type SpeakerInfo, type TtsConfig_Serialize, type TtsProviderMode, type VoiceRouteRule_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle } from "./PathPicker";

const routingProsody = [
  { key: "speedScale", label: "语速", min: 0.5, max: 2, defaultValue: 1 },
  { key: "pitchScale", label: "音高", min: -0.15, max: 0.15, defaultValue: 0 },
  { key: "intonationScale", label: "抑扬", min: 0, max: 2, defaultValue: 1 },
] as const;
const prosody = [...routingProsody, { key: "volumeScale", label: "音量", min: 0, max: 2 }] as const;

const cloudVoices = ["coral", "nova", "shimmer", "sage", "alloy", "ballad", "verse", "ash", "echo", "onyx", "fable"];

const emptyRule: VoiceRouteRule_Serialize = {
  mode: null, sceneId: null, emotion: null, speakerId: null, cloudVoice: null, emotionHint: null,
  speedScale: null, pitchScale: null, intonationScale: null,
};

function VoiceOptions({ speakers }: { speakers: SpeakerInfo[] }) {
  return speakers.map((speaker, index) => (
    <optgroup key={`${speaker.uuid}-${index}`} label={speaker.name}>
      {speaker.styles.map((style) => <option key={style.id} value={style.id}>{style.name}</option>)}
    </optgroup>
  ));
}

export function TtsSettingsFields({ tts, onChange }: {
  tts: TtsConfig_Serialize;
  onChange: (patch: Partial<TtsConfig_Serialize>) => void;
}) {
  const [speakers, setSpeakers] = useState<SpeakerInfo[]>([]);
  const [speakerStatus, setSpeakerStatus] = useState("");
  const [loading, setLoading] = useState(false);
  const revision = useRef(0);
  const [scenes, setScenes] = useState<ScenePresetDto[]>([]);
  const [showKey, setShowKey] = useState(false);
  const [previewing, setPreviewing] = useState(false);
  const [previewStatus, setPreviewStatus] = useState("");
  const player = useRef<AvatarAudioPlayer>(null);
  const builtin = tts.mode === "voicevoxBuiltin";
  const external = tts.mode === "externalHttp";
  const cloud = tts.mode === "cloudAi";
  const externalUrl = tts.externalUrl?.trim() ?? "";

  const refreshSpeakers = useCallback(async (url: string | null, builtin: boolean) => {
    const current = ++revision.current;
    setLoading(true);
    setSpeakerStatus("");
    try {
      const list = await commands.listTtsSpeakers(url, builtin);
      if (current !== revision.current) return;
      setSpeakers(list);
      if (!list.some(({ styles }) => styles.length)) setSpeakerStatus("暂无可用说话人风格");
    } catch (failure) {
      if (current === revision.current) setSpeakerStatus(errorMessage(failure));
    } finally {
      if (current === revision.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!builtin) return;
    let active = true;
    void refreshSpeakers(null, true);
    const listener = listen("voicevox-catalog-updated", () => {
      if (active) void refreshSpeakers(null, true);
    });
    return () => {
      active = false;
      revision.current++;
      void listener.then((unlisten) => unlisten(), () => undefined);
    };
  }, [builtin, refreshSpeakers]);

  useEffect(() => {
    let active = true;
    void commands.listScenes().then((list) => { if (active) setScenes(list); }, () => undefined);
    return () => {
      active = false;
      revision.current++;
      void player.current?.dispose();
      player.current = null;
    };
  }, []);

  function changeMode(mode: TtsProviderMode) {
    clearSpeakers();
    player.current?.stop();
    setPreviewStatus("");
    onChange({ mode });
  }

  function clearSpeakers() {
    revision.current++;
    setSpeakers([]);
    setSpeakerStatus("");
    setLoading(false);
  }

  async function preview() {
    if (tts.speedScale === null || tts.speedScale < 0.5 || tts.speedScale > 2) {
      setPreviewStatus("请输入 0.5–2.0 之间的语速倍率");
      return;
    }
    const audio = player.current ??= new AvatarAudioPlayer();
    setPreviewing(true);
    setPreviewStatus("正在生成试听…");
    try {
      await audio.unlock();
      const wav = await commands.previewCloudTts(tts);
      await audio.playWavBase64(wav);
      setPreviewStatus("试听完成");
    } catch (failure) {
      setPreviewStatus(errorMessage(failure));
    } finally {
      setPreviewing(false);
    }
  }

  function changeRule(index: number, patch: Partial<VoiceRouteRule_Serialize>) {
    onChange({ voiceRules: tts.voiceRules.map((rule, i) => i === index ? { ...rule, ...patch } : rule) });
  }

  const styles = speakers.flatMap((speaker) => speaker.styles);
  const hasSpeaker = styles.some(({ id }) => id === tts.speakerId);
  const firstStyle = styles[0]?.id;
  useEffect(() => {
    if (!hasSpeaker && firstStyle !== undefined) onChange({ speakerId: firstStyle });
  }, [firstStyle, hasSpeaker, onChange]);

  return (
    <>
      <label className="grid gap-1">
        TTS 引擎
        <select className={fieldStyle} value={tts.mode} disabled={previewing} onChange={(event) => changeMode(event.target.value as TtsProviderMode)}>
          <option value="voicevoxBuiltin">内置离线 VOICEVOX</option>
          <option value="cloudAi">云端 AI 情感语音（OpenAI 兼容）</option>
          <option value="externalHttp">外部 HTTP TTS</option>
        </select>
      </label>
      {external && (
        <label className="grid gap-1">
          外部 TTS URL
          <input className={fieldStyle} type="url" required spellCheck={false} placeholder="http://127.0.0.1:50021"
            value={tts.externalUrl ?? ""} onChange={(event) => {
              clearSpeakers();
              onChange({ externalUrl: event.target.value });
            }} />
        </label>
      )}
      {(builtin || external) && (
        <div className="flex flex-wrap items-end gap-2">
          <label className="grid min-w-48 flex-1 gap-1">
            角色 / 风格
            <select className={fieldStyle} disabled={loading || !styles.length} value={tts.speakerId}
              onChange={(event) => onChange({ speakerId: Number(event.target.value) })}>
              {!hasSpeaker && <option value={tts.speakerId} disabled={styles.length > 0}>当前风格 ID {tts.speakerId}</option>}
              <VoiceOptions speakers={speakers} />
            </select>
          </label>
          <button type="button" className={fieldStyle} disabled={loading || (external && !externalUrl)}
            onClick={() => void refreshSpeakers(external ? externalUrl : null, builtin)}>
            {loading ? "正在读取…" : "刷新声线"}
          </button>
          {speakerStatus && <p role="status" className="w-full text-red-800">{speakerStatus}</p>}
        </div>
      )}
      {cloud && (
        <div className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
          <label className="grid gap-1">
            云端语音 Base URL
            <input className={fieldStyle} type="url" pattern="https?://.+" placeholder="留空复用主 LLM"
              value={tts.cloudBaseUrl ?? ""} onChange={(event) => onChange({ cloudBaseUrl: event.target.value })} />
          </label>
          <div className="flex items-end gap-2">
            <label className="grid min-w-0 flex-1 gap-1">
              云端语音 API Key
              <input className={fieldStyle} type={showKey ? "text" : "password"} autoComplete="off" placeholder="留空复用主 LLM"
                value={tts.cloudApiKey ?? ""} onChange={(event) => onChange({ cloudApiKey: event.target.value })} />
            </label>
            <button type="button" className={fieldStyle} aria-pressed={showKey} onClick={() => setShowKey(!showKey)}>
              {showKey ? "隐藏" : "显示"}密钥
            </button>
          </div>
          <label className="grid gap-1">
            云端语音 Model
            <input className={fieldStyle} placeholder="gpt-4o-mini-tts" spellCheck={false}
              value={tts.cloudModel ?? ""} onChange={(event) => onChange({ cloudModel: event.target.value })} />
          </label>
          <label className="grid gap-1">
            音色（可自定义）
            <input className={fieldStyle} list="cloud-tts-voices" placeholder="coral" spellCheck={false}
              value={tts.cloudVoice ?? ""} onChange={(event) => onChange({ cloudVoice: event.target.value })} />
          </label>
          <datalist id="cloud-tts-voices">{cloudVoices.map((voice) => <option key={voice} value={voice} />)}</datalist>
          <div className="flex flex-wrap items-center gap-2 sm:col-span-2">
            <button type="button" className={fieldStyle} disabled={previewing} onClick={() => void preview()}>试听一句</button>
            <span role="status">{previewStatus}</span>
          </div>
        </div>
      )}
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        {prosody.filter(({ key }) => !cloud || key === "speedScale").map(({ key, label, min, max }) => (
          <label key={key} className="grid gap-1">
            {label}
            <input className={fieldStyle} type="number" min={min} max={max} step="any" required value={tts[key] ?? ""}
              onChange={(event) => onChange({ [key]: event.target.value === "" ? null : event.target.valueAsNumber })} />
          </label>
        ))}
      </div>
      {builtin && (
        <>
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={tts.autoEmotionStyle} onChange={(event) => onChange({ autoEmotionStyle: event.target.checked })} />
            按对话情绪自动切换风格
          </label>
          <fieldset className="grid gap-2 rounded-lg border border-slate-200 p-3">
            <legend className="px-1 font-medium">语音切换规则</legend>
            <p className="text-slate-600">留空的条件匹配任意值，留空的语音项沿用默认设置。</p>
            <datalist id="tts-rule-scenes">{scenes.map((scene) => <option key={scene.id} value={scene.id}>{scene.titleZh}</option>)}</datalist>
            {tts.voiceRules.map((rule, index) => (
              <div key={index} role="group" aria-label={`语音规则 ${index + 1}`} className="grid gap-2 rounded border border-slate-200 p-2 sm:grid-cols-3">
                <label className="grid gap-1">
                  模式
                  <select className={fieldStyle} value={rule.mode ?? ""} onChange={(event) => changeRule(index, { mode: event.target.value || null })}>
                    <option value="">任意模式</option>
                    <option value="chat">对话</option>
                    <option value="explain">解说</option>
                    <option value="vocab">单词</option>
                    <option value="pattern">句型</option>
                    <option value="screenPeek">看屏</option>
                  </select>
                </label>
                <label className="grid gap-1">
                  场景
                  <input className={fieldStyle} list="tts-rule-scenes" value={rule.sceneId ?? ""}
                    placeholder="任意场景" onChange={(event) => changeRule(index, { sceneId: event.target.value || null })} />
                </label>
                <label className="grid gap-1">
                  情绪
                  <input className={fieldStyle} value={rule.emotion ?? ""}
                    placeholder="例如 happy" onChange={(event) => changeRule(index, { emotion: event.target.value || null })} />
                </label>
                <label className="grid gap-1 sm:col-span-3">
                  目标声线
                  <select className={fieldStyle} value={rule.speakerId ?? ""} onChange={(event) => changeRule(index, { speakerId: event.target.value ? Number(event.target.value) : null })}>
                    <option value="">沿用默认</option>
                    {rule.speakerId !== null && !styles.some(({ id }) => id === rule.speakerId) && <option value={rule.speakerId}>风格 ID {rule.speakerId}</option>}
                    <VoiceOptions speakers={speakers} />
                  </select>
                </label>
                {routingProsody.map(({ key, label, min, max, defaultValue }) => (
                    <label key={key} className="grid gap-1">
                      {label}
                      <input className={fieldStyle} type="number" min={min} max={max} step="any" value={rule[key] ?? ""} placeholder={String(tts[key] ?? defaultValue)}
                        onChange={(event) => changeRule(index, { [key]: event.target.value === "" ? null : event.target.valueAsNumber })} />
                    </label>
                ))}
                <button type="button" className={`${fieldStyle} justify-self-start text-red-800`} onClick={() => onChange({ voiceRules: tts.voiceRules.filter((_, i) => i !== index) })}>
                  删除规则
                </button>
              </div>
            ))}
            <button type="button" className={`${fieldStyle} justify-self-start`} onClick={() => onChange({ voiceRules: [...tts.voiceRules, emptyRule] })}>新增规则</button>
          </fieldset>
        </>
      )}
    </>
  );
}
