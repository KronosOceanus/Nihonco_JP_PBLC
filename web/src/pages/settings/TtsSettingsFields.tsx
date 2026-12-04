import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type LlmConfig_Serialize, type ScenePresetDto, type SpeakerInfo, type TtsConfig_Serialize, type TtsProviderMode, type VoiceRouteRule_Serialize, type VoiceSampleProgress } from "../../bindings";
import { errorMessage } from "../../errors";
import { aivisDefaultUrl, AivisSpeechPanel } from "./AivisSpeechPanel";
import { fieldStyle } from "./PathPicker";
import { DetectModels, ProviderModelField, useProviderModels } from "./ProviderModels";
import { AssetDownloadControls, type useVoiceAssets } from "./VoiceAssets";
import { cloneConnectionError, hasClonedVoice, VoiceClonePanel } from "./VoiceClonePanel";

const routingProsody = [
  { key: "speedScale", label: "语速", min: 0.5, max: 2, defaultValue: 1 },
  { key: "pitchScale", label: "音高", min: -0.15, max: 0.15, defaultValue: 0 },
  { key: "intonationScale", label: "抑扬", min: 0, max: 2, defaultValue: 1 },
] as const;
const prosody = [...routingProsody, { key: "volumeScale", label: "音量", min: 0, max: 2 }] as const;

const cloudVoices = ["coral", "nova", "shimmer", "sage", "alloy", "ballad", "verse", "ash", "echo", "onyx", "fable"];
type CloudVoiceMode = "preset" | "clone";
type CloudVoiceDraft = Pick<TtsConfig_Serialize, "cloudBaseUrl" | "cloudApiKey" | "cloudModel" | "cloudVoice">;
const cloudVoiceModes = [
  { id: "preset", label: "预设音色（龙安灵心 / Qwen-TTS / OpenAI 兼容）" },
  { id: "clone", label: "百炼声音复刻（克隆专属声线）" },
] as const;
const cloudProsody = [
  routingProsody[0],
  { key: "cloudPitchScale", label: "音高", min: 0.5, max: 2 },
] as const;

const qwenTtsVoices = [
  { id: "Cherry", label: "芊悦 · 阳光亲切" },
  { id: "Serena", label: "苏瑶 · 温柔女声" },
  { id: "Chelsie", label: "千雪 · 二次元女友" },
  { id: "Momo", label: "茉兔 · 活泼撒娇" },
  { id: "Vivian", label: "十三 · 个性女声" },
  { id: "Moon", label: "月白 · 率性男声" },
  { id: "Ethan", label: "晨煦 · 阳光男声" },
];

const qwenAudioVoices = [
  { id: "longanlingxin", label: "龙安灵心 · 温柔知心" },
  { id: "longanlufeng", label: "龙安鲁风 · 明亮开朗" },
];

const cosyVoiceJaVoices = [
  { id: "loongtomoka_v2", label: "Tomoka · 日语女声" },
  { id: "loongtomoya_v2", label: "Tomoya · 日语男声" },
];
const officialSamplesPage = "https://voicevox.hiroshiba.jp/";

type SamplePlayback = {
  speakerName: string;
  phase: "loading" | "playing" | "error" | "done";
  progress?: VoiceSampleProgress;
  message?: string;
};

const emptyRule: VoiceRouteRule_Serialize = {
  mode: null, sceneId: null, emotion: null, speakerId: null, cloudVoice: null, emotionHint: null,
  speedScale: null, pitchScale: null, intonationScale: null,
};

function VoiceOptions({ speakers, styleLabel }: {
  speakers: SpeakerInfo[];
  styleLabel?: (speakerName: string, styleName: string) => string;
}) {
  return speakers.map((speaker, index) => (
    <optgroup key={`${speaker.uuid}-${index}`} label={speaker.name}>
      {speaker.styles.map((style) => <option key={style.id} value={style.id}>
        {styleLabel?.(speaker.name, style.name) ?? style.name}
      </option>)}
    </optgroup>
  ));
}

export function TtsSettingsFields({ tts, llm, resources, onChange, onApplyVoice, onDeletePack, packStatus }: {
  tts: TtsConfig_Serialize;
  llm: LlmConfig_Serialize;
  resources: ReturnType<typeof useVoiceAssets>;
  onChange: (patch: Partial<TtsConfig_Serialize>) => void;
  onApplyVoice: () => Promise<void>;
  onDeletePack: (assetId: string) => Promise<void>;
  packStatus: string;
}) {
  const [speakers, setSpeakers] = useState<SpeakerInfo[]>([]);
  const [speakerStatus, setSpeakerStatus] = useState("");
  const [loading, setLoading] = useState(false);
  const revision = useRef(0);
  const [scenes, setScenes] = useState<ScenePresetDto[]>([]);
  const [showKey, setShowKey] = useState(false);
  const [previewing, setPreviewing] = useState(false);
  const [previewStatus, setPreviewStatus] = useState("");
  const [confirmPack, setConfirmPack] = useState<string>();
  const [sample, setSample] = useState<SamplePlayback>();
  const samplePlayer = useRef<HTMLAudioElement>(null);
  const sampleRequest = useRef(0);
  const sampleActive = useRef(false);
  const player = useRef<HTMLAudioElement>(null);
  const previewRevision = useRef(0);
  const builtin = tts.mode === "voicevoxBuiltin";
  const external = tts.mode === "externalHttp";
  const cloud = tts.mode === "cloudAi";
  const [cloudVoiceMode, setCloudVoiceMode] = useState<CloudVoiceMode>(() => hasClonedVoice(tts) ? "clone" : "preset");
  const cloudVoiceDrafts = useRef<Partial<Record<CloudVoiceMode, CloudVoiceDraft>>>({});
  const [unselectedClone, setUnselectedClone] = useState<CloudVoiceDraft>();
  const cloning = cloud && cloudVoiceMode === "clone";
  const cloudTts = cloning && unselectedClone ? { ...tts, ...unselectedClone } : tts;
  const externalUrl = tts.externalUrl?.trim() ?? "";
  const cloudBaseUrl = cloudTts.cloudBaseUrl?.trim() || llm.baseUrl;
  const cloudApiKey = cloudTts.cloudApiKey?.trim() || llm.apiKey;
  const clonePreviewBlocked = cloning && (!cloudTts.cloudVoice || !!cloneConnectionError(cloudBaseUrl, cloudApiKey));
  const cloudModel = tts.cloudModel?.trim().toLowerCase() ?? "";
  const qwenAudio = cloudModel.startsWith("qwen-audio-3.");
  const cosyVoice = cloudModel.startsWith("cosyvoice");
  const showQwenVoices = qwenAudio || cosyVoice || /^(qwen3-tts|qwen-tts)/i.test(cloudModel) ||
    (!cloudModel && /aliyuncs\.com/i.test(cloudBaseUrl));
  const qwenVoices = qwenAudio ? qwenAudioVoices : cosyVoice ? cosyVoiceJaVoices : qwenTtsVoices;
  const currentProsody = cloud ? cloudProsody : prosody;
  const models = useProviderModels("tts", cloning ? "" : cloudBaseUrl,
    cloning ? "" : cloudApiKey, llm.timeoutSecs, (cloudBaseUrl) => onChange({ cloudBaseUrl }));

  function changeCloudVoiceMode(mode: CloudVoiceMode) {
    if (mode === cloudVoiceMode) return;
    const { cloudBaseUrl, cloudApiKey, cloudModel, cloudVoice } = cloudTts;
    cloudVoiceDrafts.current[cloudVoiceMode] = { cloudBaseUrl, cloudApiKey, cloudModel, cloudVoice };
    const next = cloudVoiceDrafts.current[mode] ?? {
      cloudBaseUrl: mode === "clone" ? cloudBaseUrl : null,
      cloudApiKey: mode === "clone" ? cloudApiKey : null,
      cloudModel: null, cloudVoice: null,
    };
    if (mode === "clone" && !next.cloudVoice) {
      setUnselectedClone(next);
    } else {
      setUnselectedClone(undefined);
      onChange(next);
    }
    setCloudVoiceMode(mode);
    player.current?.pause();
    setPreviewStatus("");
  }

  function changeCloudVoice(patch: Partial<CloudVoiceDraft>) {
    if (cloning && unselectedClone) {
      const next = { ...unselectedClone, ...patch };
      if (!next.cloudVoice) {
        setUnselectedClone(next);
        return;
      }
      setUnselectedClone(undefined);
      onChange(next);
      return;
    }
    onChange(patch);
  }

  const refreshSpeakers = useCallback(async (url: string | null, builtin: boolean) => {
    const current = ++revision.current;
    setLoading(true);
    setSpeakerStatus("");
    try {
      const catalog = await commands.listTtsSpeakers(url, builtin);
      if (current !== revision.current) return;
      const list = builtin ? catalog.filter(({ uuid, styles }) => uuid !== "mock-sayo-uuid" && styles.length > 0) : catalog;
      setSpeakers(list);
      if (!list.some(({ styles }) => styles.length)) setSpeakerStatus("暂无可用说话人风格");
    } catch (failure) {
      if (current === revision.current) {
        setSpeakers([]);
        setSpeakerStatus(errorMessage(failure));
      }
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
      previewRevision.current++;
      player.current?.pause();
      player.current = null;
    };
  }, []);

  useEffect(() => {
    if (!builtin) return;
    const subscription = listen<VoiceSampleProgress>("voice-sample-progress", ({ payload }) => {
      setSample((current) => current?.speakerName === payload.speakerName && current.phase === "loading"
        ? { ...current, progress: payload }
        : current);
    });
    return () => {
      sampleRequest.current++;
      sampleActive.current = false;
      samplePlayer.current?.pause();
      samplePlayer.current = null;
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, [builtin]);

  function changeMode(mode: TtsProviderMode) {
    clearSpeakers();
    setPreviewStatus("");
    setSample(undefined);
    setConfirmPack(undefined);
    onChange({ mode });
  }

  function clearSpeakers() {
    revision.current++;
    setSpeakers([]);
    setSpeakerStatus("");
    setLoading(false);
  }

  async function preview() {
    const invalid = currentProsody.find(({ key, min, max }) => {
      const value = tts[key];
      return value === null || !Number.isFinite(value) || value < min || value > max;
    });
    if (invalid) {
      setPreviewStatus(`请输入 ${invalid.min}–${invalid.max} 之间的${invalid.label}倍率`);
      return;
    }
    const request = ++previewRevision.current;
    setPreviewing(true);
    setPreviewStatus("正在生成试听…");
    function finish(status: string) {
      if (request !== previewRevision.current) return;
      previewRevision.current++;
      player.current?.pause();
      player.current = null;
      setPreviewStatus(status);
      setPreviewing(false);
    }
    try {
      const wav = await commands.previewTts(tts, null);
      if (request !== previewRevision.current) return;
      const audio = new Audio(`data:audio/wav;base64,${wav}`);
      player.current = audio;
      audio.onended = () => finish("试听完成");
      audio.onerror = () => finish("无法播放试听音频");
      await audio.play();
      if (request === previewRevision.current) setPreviewStatus("正在播放试听…");
    } catch (failure) {
      finish(errorMessage(failure));
    }
  }

  function endSample(speakerName: string, message: string, phase: "done" | "error" = "done") {
    sampleRequest.current++;
    sampleActive.current = false;
    samplePlayer.current?.pause();
    samplePlayer.current = null;
    setSample({ speakerName, phase, message });
  }

  async function playSample(speakerName: string) {
    if (sampleActive.current || previewing) return;
    const request = ++sampleRequest.current;
    sampleActive.current = true;
    setSample({ speakerName, phase: "loading" });
    try {
      const audioData = await commands.fetchVoicePersonaSample(speakerName);
      if (request !== sampleRequest.current) return;
      const audio = new Audio(`data:${audioData.mime};base64,${audioData.dataBase64}`);
      samplePlayer.current = audio;
      audio.onended = () => {
        if (request === sampleRequest.current) endSample(speakerName, "试听完成");
      };
      audio.onerror = () => {
        if (request === sampleRequest.current) endSample(speakerName, "无法播放官方试听音频", "error");
      };
      await audio.play();
      if (request === sampleRequest.current) setSample({ speakerName, phase: "playing", message: "正在播放试听…" });
    } catch (failure) {
      if (request === sampleRequest.current) {
        endSample(speakerName, `无法播放官方试听 · ${errorMessage(failure)}`, "error");
      }
    }
  }

  function changeRule(index: number, patch: Partial<VoiceRouteRule_Serialize>) {
    onChange({ voiceRules: tts.voiceRules.map((rule, i) => i === index ? { ...rule, ...patch } : rule) });
  }

  const styles = speakers.flatMap((speaker) => speaker.styles);
  const hasSpeaker = styles.some(({ id }) => id === tts.speakerId);
  const personas = [...resources.personas].sort((a, b) => Number(b.featured) - Number(a.featured));
  const personasByName = new Map(personas.map((persona) => [persona.speakerName.normalize("NFKC"), persona]));
  const character = speakers.find(({ styles }) => styles.some(({ id }) => id === tts.speakerId));
  const selectedPersona = character && personasByName.get(character.name.normalize("NFKC"));
  const pack = resources.assets.find((asset) => asset.id === selectedPersona?.assetId && asset.status === "installed");
  const packCharacters = personas.filter(({ assetId }) => assetId === pack?.id).map(({ speakerName }) => speakerName);
  const nextStyle = external && !hasSpeaker ? styles[0]?.id : undefined;
  useEffect(() => {
    if (nextStyle !== undefined) onChange({ speakerId: nextStyle });
  }, [nextStyle, onChange]);

  function styleLabel(speakerName: string, styleName: string) {
    return personasByName.get(speakerName.normalize("NFKC"))?.styleNamesZh
      ?.find(({ styleJp }) => styleJp === styleName)?.styleZh ?? styleName;
  }

  const availableNames = new Set(speakers.map(({ name }) => name.normalize("NFKC")));
  const installedPacks = new Set(resources.assets.filter(({ status }) => status === "installed").map(({ id }) => id));
  const voicesOutsideCatalog = personas.filter(({ speakerName }) => !availableNames.has(speakerName.normalize("NFKC")));
  const installedWithoutStyles = voicesOutsideCatalog.filter(({ assetId }) => installedPacks.has(assetId));
  const packsToDownload = resources.assets.flatMap((item) => {
    if (item.kind !== "voicevoxVvm" || item.status === "installed") return [];
    const voices = voicesOutsideCatalog.filter(({ assetId }) => assetId === item.id);
    return voices.length ? [{ item, voices }] : [];
  });
  const notDownloadedCount = packsToDownload.reduce((count, { voices }) => count + voices.length, 0);
  const checkingBuiltinCatalog = loading || (!speakers.length && !speakerStatus);

  return (
    <>
      <label className="grid gap-1">
        语音合成方式（TTS）
        <select className={fieldStyle} value={tts.mode} disabled={previewing} onChange={(event) => changeMode(event.target.value as TtsProviderMode)}>
          <option value="voicevoxBuiltin">本地角色配音（VOICEVOX）</option>
          <option value="cloudAi">云端情感配音（Cloud AI）</option>
          <option value="externalHttp">连接外部配音服务（HTTP）</option>
        </select>
      </label>
      <p className="text-slate-600">把桌宠的文字回复读出声，可选本机配音、云端配音或已有的外部服务。</p>
      {external && (
        <>
          <label className="grid gap-1">
            外部配音服务地址
            <input className={fieldStyle} type="url" required spellCheck={false} placeholder="http://127.0.0.1:50021"
              value={tts.externalUrl ?? ""} onChange={(event) => {
                clearSpeakers();
                onChange({ externalUrl: event.target.value });
              }} />
          </label>
          <div className="flex flex-wrap gap-2">
            <button type="button" className={fieldStyle} onClick={() => {
              clearSpeakers();
              onChange({ externalUrl: aivisDefaultUrl });
            }}>填入 AivisSpeech (127.0.0.1:10101)</button>
            <button type="button" className={fieldStyle} onClick={() => {
              clearSpeakers();
              onChange({ externalUrl: "http://127.0.0.1:50021" });
            }}>填入 VOICEVOX (127.0.0.1:50021)</button>
          </div>
          <AivisSpeechPanel config={tts.aivis} externalUrl={externalUrl} onChange={(patch) => {
            if (patch.externalUrl !== undefined && patch.externalUrl !== tts.externalUrl) clearSpeakers();
            onChange(patch);
          }} refreshSpeakers={refreshSpeakers} />
        </>
      )}
      {builtin && (
        <div className="grid gap-3 sm:grid-cols-2">
          <label className="grid content-start gap-1">
            角色（名字 · 声线人设）
            <select className={fieldStyle} value={character?.styles[0].id ?? ""} disabled={!speakers.length}
              onChange={(event) => {
                const speaker = speakers.find(({ styles }) => styles[0].id === Number(event.target.value));
                const style = speaker?.styles.find(({ name }) => name === "ノーマル") ?? speaker?.styles[0];
                if (speaker && style) {
                  const persona = personasByName.get(speaker.name.normalize("NFKC"));
                  setConfirmPack(undefined);
                  onChange({ speakerId: style.id, ...(persona ? { vvmFile: persona.vvmFile } : {}) });
                }
              }}>
              {!character && <option value="" disabled>{checkingBuiltinCatalog ? "正在读取角色…" : "请选择可用角色"}</option>}
              {speakers.map(({ name, styles }) => {
                const persona = personasByName.get(name.normalize("NFKC"));
                return <option key={styles[0].id} value={styles[0].id}>{name}{persona && ` · ${persona.personaZh}`}</option>;
              })}
              {installedWithoutStyles.map(({ speakerName, personaZh }) => (
                <option key={speakerName} value={speakerName} disabled>{speakerName} · {personaZh}（暂不可用）</option>
              ))}
            </select>
            {selectedPersona && <span className="text-xs text-slate-600">{selectedPersona.descriptionZh}</span>}
          </label>
          <label className="grid content-start gap-1">
            默认对话风格
            <select className={fieldStyle} disabled={!character} value={character ? tts.speakerId : ""}
              onChange={(event) => onChange({ speakerId: Number(event.target.value) })}>
              {!character && <option value="">{checkingBuiltinCatalog ? "正在读取…" : "请先选择角色"}</option>}
              {character?.styles.map(({ id, name }) => <option key={id} value={id}>{styleLabel(character.name, name)}</option>)}
            </select>
          </label>
          {speakerStatus && <p role="status" className="text-red-800 sm:col-span-2">{speakerStatus}</p>}
          {!checkingBuiltinCatalog && !character && (
            <p role="status" className="text-amber-900 sm:col-span-2">
              当前设置的风格（ID {tts.speakerId}）暂不可用。请选择可用角色，或下载对应语音包后重试。
            </p>
          )}
          <div className="grid gap-2 sm:col-span-2">
            <div className="flex flex-wrap gap-2">
              <button type="button" className={`${fieldStyle} text-teal-800 disabled:opacity-40`}
                disabled={!character || loading} onClick={() => void onApplyVoice()}>应用当前声线</button>
              <button type="button" className={`${fieldStyle} text-red-800 disabled:opacity-40`}
                disabled={!pack || loading || resources.downloads[pack.id]?.running}
                onClick={() => setConfirmPack(pack?.id)}>删除当前语音包</button>
            </div>
            {packStatus && <p role="status" className="text-slate-700">{packStatus}</p>}
            {pack && confirmPack === pack.id && <div role="alertdialog" aria-label="确认删除语音包"
              className="grid gap-2 rounded-lg border border-red-200 bg-red-50 p-3">
              <p>删除 <strong>{selectedPersona?.vvmFile}</strong> 将一并移除 {packCharacters.join("、")} 并释放磁盘空间。</p>
              <div className="flex gap-2">
                <button type="button" className={`${fieldStyle} text-red-800`} onClick={() => {
                  setConfirmPack(undefined);
                  void onDeletePack(pack.id);
                }}>确认删除</button>
                <button type="button" className={fieldStyle} onClick={() => setConfirmPack(undefined)}>取消</button>
              </div>
            </div>}
            <details className="rounded-lg border border-slate-200 p-3">
              <summary className="cursor-pointer font-medium">查看未下载的官方声线（{notDownloadedCount} 个）</summary>
              {packsToDownload.length ? <ul className="mt-2 space-y-2">
                {packsToDownload.map(({ item, voices }) => (
                  <li key={item.id} className="grid gap-2 rounded-lg border border-slate-200 p-3">
                    {voices.map(({ speakerName, personaZh, descriptionZh, styleNamesZh = [] }) => {
                      const status = sample?.speakerName === speakerName ? sample : undefined;
                      const progress = status?.progress;
                      const fraction = progress?.totalBytes ? progress.downloadedBytes / progress.totalBytes : null;
                      return (
                      <div key={speakerName}>
                        <p className="font-medium">{speakerName} · {personaZh}</p>
                        <p className="text-slate-600">{descriptionZh}</p>
                        <ul className="my-1 flex flex-wrap gap-1" aria-label="角色风格">
                          {styleNamesZh.map(({ styleJp, styleZh }) => <li key={styleJp}
                            className="rounded-full bg-slate-100 px-2 py-0.5 text-xs text-slate-700">{styleZh}</li>)}
                        </ul>
                        <div className="flex flex-wrap items-center gap-2">
                          <button type="button" className={`${fieldStyle} disabled:opacity-40`}
                            disabled={previewing || sample?.phase === "loading" || (sample?.phase === "playing" && !status)}
                            onClick={() => status?.phase === "playing"
                              ? endSample(speakerName, "试听已停止")
                              : void playSample(speakerName)}>
                            {status?.phase === "playing" ? "停止试听" : "官方试听"}
                          </button>
                          {status?.phase === "loading" && <span role="status" className="inline-flex items-center gap-2">
                            <span aria-hidden="true" className="size-3 animate-spin rounded-full border-2 border-teal-700 border-r-transparent" />
                            正在拉取试听…{fraction !== null && ` ${Math.floor(fraction * 100)}%`}
                          </span>}
                          {status?.phase === "loading" && fraction !== null && <progress max={1} value={fraction}
                            className="w-24 accent-teal-800" aria-label={`${speakerName} 试听下载进度`} />}
                          {status?.message && <span role="status" className={status.phase === "error" ? "text-red-800" : "text-slate-700"}>
                            {status.message}
                          </span>}
                          {status?.phase === "error" && <button type="button" className={`${fieldStyle} text-teal-800`}
                            onClick={() => void openUrl(officialSamplesPage).catch((failure) =>
                              endSample(speakerName, errorMessage(failure), "error"))}>在浏览器打开官网试听</button>}
                        </div>
                      </div>
                    );
                    })}
                    <AssetDownloadControls item={item} resources={resources} label="下载语音包" />
                  </li>
                ))}
              </ul> : <p className="mt-2 text-slate-600">{resources.scanStatus || "暂无未下载的官方声线。"}</p>}
            </details>
          </div>
        </div>
      )}
      {external && (
        <div className="flex flex-wrap items-end gap-2">
          <label className="grid min-w-48 flex-1 gap-1">
            角色 / 风格
            <select className={fieldStyle} disabled={loading || !styles.length} value={tts.speakerId}
              onChange={(event) => onChange({ speakerId: Number(event.target.value) })}>
              {!hasSpeaker && <option value={tts.speakerId} disabled={styles.length > 0}>当前风格 ID {tts.speakerId}</option>}
              <VoiceOptions speakers={speakers} />
            </select>
          </label>
          <button type="button" className={fieldStyle} disabled={loading || !externalUrl}
            onClick={() => void refreshSpeakers(externalUrl, false)}>
            {loading ? "正在读取…" : "刷新声线"}
          </button>
          {speakerStatus && <p role="status" className="w-full text-red-800">{speakerStatus}</p>}
        </div>
      )}
      {cloud && (
        <div className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
          <div role="group" aria-label="云端语音子模式" className="flex flex-wrap gap-2 sm:col-span-2">
            {cloudVoiceModes.map(({ id, label }) => <button key={id} type="button" aria-pressed={cloudVoiceMode === id}
              className={`${fieldStyle} ${cloudVoiceMode === id ? "border-teal-700 bg-teal-50 font-medium text-teal-900" : "bg-white"}`}
              disabled={previewing} onClick={() => changeCloudVoiceMode(id)}>{label}</button>)}
          </div>
          <label className="grid gap-1">
            云端语音服务地址（Base URL）
            <input className={fieldStyle} type="url" pattern="https?://.+" placeholder="留空沿用主对话设置"
              value={cloudTts.cloudBaseUrl ?? ""} onChange={(event) => changeCloudVoice({ cloudBaseUrl: event.target.value })} />
          </label>
          <div className="flex items-end gap-2">
            <label className="grid min-w-0 flex-1 gap-1">
              云端语音服务密钥（API Key）
              <input className={fieldStyle} type={showKey ? "text" : "password"} autoComplete="off" placeholder="留空沿用主对话设置"
                value={cloudTts.cloudApiKey ?? ""} onChange={(event) => changeCloudVoice({ cloudApiKey: event.target.value })} />
            </label>
            <button type="button" className={fieldStyle} aria-pressed={showKey} onClick={() => setShowKey(!showKey)}>
              {showKey ? "隐藏" : "显示"}密钥
            </button>
          </div>
          {cloning ? <VoiceClonePanel tts={cloudTts} llm={llm} onChange={changeCloudVoice} /> : (
            <>
              <DetectModels state={models} />
              <ProviderModelField label="云端语音模型" placeholder="gpt-4o-mini-tts" value={tts.cloudModel ?? ""}
                state={models} onChange={(cloudModel) => onChange({ cloudModel })} />
              <label className="grid gap-1">
                音色（可自定义）
                <input className={fieldStyle} list="cloud-tts-voices" placeholder={showQwenVoices ? (qwenAudio ? "longanlingxin" : "Cherry") : "coral"} spellCheck={false}
                  value={tts.cloudVoice ?? ""} onChange={(event) => onChange({ cloudVoice: event.target.value })} />
              </label>
              <datalist id="cloud-tts-voices">{(showQwenVoices ? qwenVoices.map(({ id }) => id) : cloudVoices).map((voice) => <option key={voice} value={voice} />)}</datalist>
              {showQwenVoices && <div className="flex flex-wrap items-center gap-2 sm:col-span-2">
                <span className="text-slate-600">
                  {qwenAudio ? "百炼 Qwen-Audio 可用音色" : cosyVoice ? "百炼 CosyVoice 日语音色" : "百炼 Qwen-TTS 日语音色"}
                </span>
                {qwenVoices.map(({ id, label }) => <button key={id} type="button" className={fieldStyle} title={id} aria-pressed={tts.cloudVoice === id}
                  onClick={() => onChange({ cloudVoice: id, ...(!cloudModel ? { cloudModel: "qwen3-tts-flash" } : {}) })}>{label}</button>)}
                {qwenAudio && <p className="w-full text-xs text-slate-600">
                  龙安系列主要标注普通话和英语，日语场景建议优先切换为 qwen3-tts-flash 系列音色。
                </p>}
              </div>}
            </>
          )}
        </div>
      )}
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        {currentProsody.map(({ key, label, min, max }) => (
          <label key={key} className="grid gap-1">
            {label}
            <input className={fieldStyle} type="number" min={min} max={max} step="any" required value={tts[key] ?? ""}
              onChange={(event) => onChange({ [key]: event.target.value === "" ? null : event.target.valueAsNumber })} />
          </label>
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={`${fieldStyle} disabled:opacity-40`}
          disabled={previewing || clonePreviewBlocked || sample?.phase === "loading" || sample?.phase === "playing" || (builtin && !character)} onClick={() => void preview()}>试听当前声线</button>
        <span role="status">{previewStatus}</span>
      </div>
      {builtin && (
        <>
          <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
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
                    <VoiceOptions speakers={speakers} styleLabel={styleLabel} />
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
