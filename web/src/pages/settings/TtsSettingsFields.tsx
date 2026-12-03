import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type MouseEvent } from "react";
import { commands, type LlmConfig_Serialize, type ScenePresetDto, type SpeakerInfo, type TtsConfig_Serialize, type TtsProviderMode, type VoiceRouteRule_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle } from "./PathPicker";
import { DetectModels, ProviderModelField, useProviderModels } from "./ProviderModels";
import { AssetDownloadControls, type useVoiceAssets } from "./VoiceAssets";

const routingProsody = [
  { key: "speedScale", label: "语速", min: 0.5, max: 2, defaultValue: 1 },
  { key: "pitchScale", label: "音高", min: -0.15, max: 0.15, defaultValue: 0 },
  { key: "intonationScale", label: "抑扬", min: 0, max: 2, defaultValue: 1 },
] as const;
const prosody = [...routingProsody, { key: "volumeScale", label: "音量", min: 0, max: 2 }] as const;

const cloudVoices = ["coral", "nova", "shimmer", "sage", "alloy", "ballad", "verse", "ash", "echo", "onyx", "fable"];
const qwenVoices = [
  { id: "longanlingxin", label: "龙安灵心女声" },
  { id: "longanlufeng", label: "龙安鲁风男声" },
];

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

export function TtsSettingsFields({ tts, llm, resources, onChange, onResourcesClick }: {
  tts: TtsConfig_Serialize;
  llm: LlmConfig_Serialize;
  resources: ReturnType<typeof useVoiceAssets>;
  onChange: (patch: Partial<TtsConfig_Serialize>) => void;
  onResourcesClick: (event: MouseEvent<HTMLAnchorElement>) => void;
}) {
  const [speakers, setSpeakers] = useState<SpeakerInfo[]>([]);
  const [speakerStatus, setSpeakerStatus] = useState("");
  const [loading, setLoading] = useState(false);
  const revision = useRef(0);
  const [scenes, setScenes] = useState<ScenePresetDto[]>([]);
  const [showKey, setShowKey] = useState(false);
  const [previewing, setPreviewing] = useState(false);
  const [previewStatus, setPreviewStatus] = useState("");
  const player = useRef<HTMLAudioElement>(null);
  const previewRevision = useRef(0);
  const builtin = tts.mode === "voicevoxBuiltin";
  const external = tts.mode === "externalHttp";
  const cloud = tts.mode === "cloudAi";
  const externalUrl = tts.externalUrl?.trim() ?? "";
  const cloudBaseUrl = tts.cloudBaseUrl?.trim() || llm.baseUrl;
  const showQwenVoices = /aliyuncs\.com/i.test(cloudBaseUrl) || /qwen/i.test(tts.cloudModel ?? "");
  const models = useProviderModels("tts", cloudBaseUrl,
    tts.cloudApiKey?.trim() || llm.apiKey, llm.timeoutSecs, (cloudBaseUrl) => onChange({ cloudBaseUrl }));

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
      previewRevision.current++;
      player.current?.pause();
      player.current = null;
    };
  }, []);

  function changeMode(mode: TtsProviderMode) {
    clearSpeakers();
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
    const invalid = prosody.find(({ key, min, max }) => {
      if (cloud && key !== "speedScale") return false;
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

  function changeRule(index: number, patch: Partial<VoiceRouteRule_Serialize>) {
    onChange({ voiceRules: tts.voiceRules.map((rule, i) => i === index ? { ...rule, ...patch } : rule) });
  }

  const styles = speakers.flatMap((speaker) => speaker.styles);
  const hasSpeaker = styles.some(({ id }) => id === tts.speakerId);
  const personas = [...resources.personas].sort((a, b) => Number(b.featured) - Number(a.featured));
  const personasByName = new Map(personas.map((persona) => [persona.speakerName.normalize("NFKC"), persona]));
  const character = speakers.find(({ styles }) => styles.some(({ id }) => id === tts.speakerId));
  const selectedPersona = character && personasByName.get(character.name.normalize("NFKC"));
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
        <label className="grid gap-1">
          外部配音服务地址
          <input className={fieldStyle} type="url" required spellCheck={false} placeholder="http://127.0.0.1:50021"
            value={tts.externalUrl ?? ""} onChange={(event) => {
              clearSpeakers();
              onChange({ externalUrl: event.target.value });
            }} />
        </label>
      )}
      {builtin && (
        <div className="grid gap-3 sm:grid-cols-2">
          <label className="grid content-start gap-1">
            角色（名字 · 声线人设）
            <select className={fieldStyle} value={character?.styles[0].id ?? ""} disabled={!speakers.length}
              onChange={(event) => {
                const speaker = speakers.find(({ styles }) => styles[0].id === Number(event.target.value));
                const style = speaker?.styles.find(({ name }) => name === "ノーマル") ?? speaker?.styles[0];
                if (style) onChange({ speakerId: style.id });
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
            <a href="#resources" className={`${fieldStyle} justify-self-start text-teal-800`} onClick={onResourcesClick}>
              前往资源中心下载更多声线
            </a>
            <details className="rounded-lg border border-slate-200 p-3">
              <summary className="cursor-pointer font-medium">查看未下载的官方声线（{notDownloadedCount} 个）</summary>
              {packsToDownload.length ? <ul className="mt-2 space-y-2">
                {packsToDownload.map(({ item, voices }) => (
                  <li key={item.id} className="grid gap-2 rounded-lg border border-slate-200 p-3">
                    {voices.map(({ speakerName, personaZh, descriptionZh }) => (
                      <div key={speakerName}>
                        <p className="font-medium">{speakerName} · {personaZh}</p>
                        <p className="text-slate-600">{descriptionZh}</p>
                      </div>
                    ))}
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
          <label className="grid gap-1">
            云端语音服务地址（Base URL）
            <input className={fieldStyle} type="url" pattern="https?://.+" placeholder="留空沿用主对话设置"
              value={tts.cloudBaseUrl ?? ""} onChange={(event) => onChange({ cloudBaseUrl: event.target.value })} />
          </label>
          <div className="flex items-end gap-2">
            <label className="grid min-w-0 flex-1 gap-1">
              云端语音服务密钥（API Key）
              <input className={fieldStyle} type={showKey ? "text" : "password"} autoComplete="off" placeholder="留空沿用主对话设置"
                value={tts.cloudApiKey ?? ""} onChange={(event) => onChange({ cloudApiKey: event.target.value })} />
            </label>
            <button type="button" className={fieldStyle} aria-pressed={showKey} onClick={() => setShowKey(!showKey)}>
              {showKey ? "隐藏" : "显示"}密钥
            </button>
          </div>
          <DetectModels state={models} />
          <ProviderModelField label="云端语音模型" placeholder="gpt-4o-mini-tts" value={tts.cloudModel ?? ""}
            state={models} onChange={(cloudModel) => onChange({ cloudModel })} />
          <label className="grid gap-1">
            音色（可自定义）
            <input className={fieldStyle} list="cloud-tts-voices" placeholder="coral" spellCheck={false}
              value={tts.cloudVoice ?? ""} onChange={(event) => onChange({ cloudVoice: event.target.value })} />
          </label>
          <datalist id="cloud-tts-voices">{cloudVoices.map((voice) => <option key={voice} value={voice} />)}</datalist>
          {showQwenVoices && <div className="flex flex-wrap items-center gap-2 sm:col-span-2">
            <span className="text-slate-600">阿里云百炼常用音色</span>
            {qwenVoices.map(({ id, label }) => <button key={id} type="button" className={fieldStyle} title={id}
              onClick={() => onChange({ cloudVoice: id })}>{label}</button>)}
          </div>}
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
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={`${fieldStyle} disabled:opacity-40`}
          disabled={previewing || (builtin && !character)} onClick={() => void preview()}>试听当前声线</button>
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
