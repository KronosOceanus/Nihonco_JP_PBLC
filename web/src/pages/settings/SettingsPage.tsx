import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import type { AvatarFrameRates } from "../../avatar/controller";
import {
  commands,
  type AppConfig_Serialize,
  type AppHealth_Serialize,
  type LlmConfig,
  type MicKeepAliveMode,
  type MicStatusDto,
  type SpeakerInfo,
  type TtsProviderMode,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { ResourceCenter } from "./ResourceCenter";

const micModes = {
  alwaysOn: {
    name: "常开麦",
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

const jlptLevels = ["N5", "N4", "N3", "N2", "N1"];
const live2dFpsOptions = [30, 60, 90, 120, 144, 165, 240, 0];
const fieldStyle = "min-w-0 rounded border border-slate-300 px-2 py-1";
const primaryButton = "rounded-lg bg-teal-800 px-3 py-1.5 text-white disabled:opacity-40 cursor-pointer";

function redactLlmDetails(message: string, config: LlmConfig): string {
  for (const secret of [config.baseUrl, config.apiKey]) {
    if (secret) message = message.replaceAll(secret, "••••");
  }
  return message;
}

export function SettingsPage() {
  const [config, setConfig] = useState<AppConfig_Serialize | null>(null);
  const [health, setHealth] = useState<AppHealth_Serialize>();
  const [healthError, setHealthError] = useState("");
  const [preparationNeeded, setPreparationNeeded] = useState(false);
  const [llmVerified, setLlmVerified] = useState(false);
  const healthRevision = useRef(0);
  const llmSection = useRef<HTMLElement>(null);
  const apiKeyInput = useRef<HTMLInputElement>(null);
  const [mode, setMode] = useState<"sprite" | "live2d">("sprite");
  const [corePath, setCorePath] = useState("");
  const [modelPath, setModelPath] = useState("");
  const [status, setStatus] = useState("");
  const [frameRates, setFrameRates] = useState<AvatarFrameRates>();
  const [frameRateStatus, setFrameRateStatus] = useState("");
  const [saving, setSaving] = useState(false);
  const [voiceStatus, setVoiceStatus] = useState("");
  const [micStatus, setMicStatus] = useState<MicStatusDto>();
  const [micStatusError, setMicStatusError] = useState("");
  const micStatusRevision = useRef(0);
  const [micMode, setMicMode] = useState<MicKeepAliveMode>("alwaysOn");
  const [releaseSeconds, setReleaseSeconds] = useState("");
  const [autoDowngrade, setAutoDowngrade] = useState(true);
  const [preloadOnStartup, setPreloadOnStartup] = useState(false);
  const [startupGreeting, setStartupGreeting] = useState(false);
  const [asrLanguage, setAsrLanguage] = useState("ja");
  const [speedScale, setSpeedScale] = useState("1");
  const [ttsMode, setTtsMode] = useState<TtsProviderMode>("voicevoxBuiltin");
  const [externalUrl, setExternalUrl] = useState("");
  const [speakerId, setSpeakerId] = useState<number>();
  const [speakers, setSpeakers] = useState<SpeakerInfo[]>();
  const [speakerStatus, setSpeakerStatus] = useState("");
  const [loadingSpeakers, setLoadingSpeakers] = useState(false);
  const speakerRevision = useRef(0);
  const [httpProxy, setHttpProxy] = useState("");
  const [githubProxyPrefix, setGithubProxyPrefix] = useState("");
  const [networkStatus, setNetworkStatus] = useState("");
  const [llmDraft, setLlmDraft] = useState({ baseUrl: "", apiKey: "", model: "", temperature: "", timeoutSecs: "" });
  const [showApiKey, setShowApiKey] = useState(false);
  const [llmStatus, setLlmStatus] = useState<{ text: string; failed?: boolean }>({ text: "" });
  const [jlptTarget, setJlptTarget] = useState("");
  const [profileReady, setProfileReady] = useState(false);
  const [profileStatus, setProfileStatus] = useState("");

  const refreshHealth = useCallback(async () => {
    const revision = ++healthRevision.current;
    try {
      const result = await commands.getAppHealth();
      if (healthRevision.current !== revision) return;
      setHealth(result);
      setHealthError("");
      if (!result.llmConfigured || result.asr.kind === "mock" || result.ttsEngineId === "mock-tts") {
        setPreparationNeeded(true);
      }
    } catch (failure) {
      if (healthRevision.current === revision) setHealthError(errorMessage(failure));
    }
  }, []);

  const refreshMicStatus = useCallback(async () => {
    const revision = ++micStatusRevision.current;
    try {
      const status = await commands.getMicStatus();
      if (micStatusRevision.current !== revision) return;
      setMicStatus(status);
      setMicStatusError("");
    } catch (failure) {
      if (micStatusRevision.current === revision) setMicStatusError(errorMessage(failure));
    }
  }, []);

  useEffect(() => {
    let active = true;
    commands.getConfig().then((result) => {
      if (!active) return;
      setConfig(result);
      setMode(result.avatar.mode);
      setCorePath(result.avatar.cubismCorePath ?? "");
      setModelPath(result.avatar.live2dModelPath ?? "");
      setMicMode(result.mic.mode);
      setReleaseSeconds(String(result.mic.releaseAfterSecs));
      setAutoDowngrade(result.mic.autoDowngradeBluetooth);
      setPreloadOnStartup(result.tts.preloadOnStartup);
      setStartupGreeting(result.tts.startupGreeting);
      setAsrLanguage(result.asr.language);
      setSpeedScale(String(result.tts.speedScale ?? 1));
      setTtsMode(result.tts.mode);
      setExternalUrl(result.tts.externalUrl ?? "");
      setSpeakerId(result.tts.speakerId);
      setHttpProxy(result.network.httpProxy ?? "");
      setGithubProxyPrefix(result.network.githubProxyPrefix ?? "");
      setLlmDraft({
        ...result.llm,
        temperature: String(result.llm.temperature ?? 0.7),
        timeoutSecs: String(result.llm.timeoutSecs),
      });
    }).catch((failure) => {
      if (active) setStatus(errorMessage(failure));
    });

    commands.getAvatarFrameRates().then((rates) => {
      if (active) setFrameRates(rates);
    }).catch((failure) => {
      if (active) setFrameRateStatus(errorMessage(failure));
    });

    const sectionListener = listen<string>("settings-section-requested", ({ payload }) => {
      if (!active || payload !== "llm") return;
      llmSection.current?.scrollIntoView({ block: "start" });
      apiKeyInput.current?.focus({ preventScroll: true });
    });
    void sectionListener.catch((failure) => {
      if (active) setStatus(errorMessage(failure));
    });
    commands.getMemoryProfile().then((profile) => {
      if (!active) return;
      setJlptTarget(profile.jlptTarget ?? "");
      setProfileReady(true);
    }).catch((failure) => {
      if (active) setProfileStatus(errorMessage(failure));
    });
    void refreshMicStatus();
    void refreshHealth();
    window.addEventListener("focus", refreshMicStatus);
    const timer = window.setInterval(() => {
      if (document.hasFocus()) void refreshMicStatus();
    }, 1200);
    return () => {
      active = false;
      micStatusRevision.current++;
      healthRevision.current++;
      speakerRevision.current++;
      void sectionListener.then((unlisten) => unlisten(), () => undefined);
      clearInterval(timer);
      window.removeEventListener("focus", refreshMicStatus);
    };
  }, [refreshHealth, refreshMicStatus]);

  async function saveConfig(
    next: AppConfig_Serialize,
    scope: "avatar" | "voice" | "network",
    report: (status: string) => void,
  ) {
    setSaving(true);
    report("");
    try {
      const saved = await commands.updateConfig(next, scope);
      setConfig(saved);
      report("已保存并应用");
      return saved;
    } catch (failure) {
      report(errorMessage(failure));
    } finally {
      if (scope === "voice") {
        void refreshMicStatus();
        void refreshHealth();
      }
      setSaving(false);
    }
  }

  async function saveAvatar(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || saving) return;
    const core = corePath.trim();
    const model = modelPath.trim();
    if (mode === "live2d") {
      const absoluteWindowsPath = /^(?:[a-z]:[\\/]|\\\\)/i;
      if (!absoluteWindowsPath.test(core) || !/\.js$/i.test(core) ||
          !absoluteWindowsPath.test(model) || !/\.model3\.json$/i.test(model)) {
        setStatus("请填写 Cubism Core .js 和模型 .model3.json 的完整 Windows 路径");
        return;
      }
    }
    await saveConfig({
      ...config,
      avatar: {
        ...config.avatar,
        mode,
        cubismCorePath: core || null,
        live2dModelPath: model || null,
      },
    }, "avatar", setStatus);
  }

  async function saveFrameRates(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!frameRates || saving) return;
    setSaving(true);
    setFrameRateStatus("");
    try {
      setFrameRates(await commands.saveAvatarFrameRates(...frameRates));
      setFrameRateStatus("已保存并应用");
    } catch (failure) {
      setFrameRateStatus(errorMessage(failure));
    } finally {
      setSaving(false);
    }
  }

  async function saveVoice(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || saving) return;
    const seconds = micMode === "timed" ? Number(releaseSeconds) : config.mic.releaseAfterSecs;
    if (!Number.isInteger(seconds) || seconds < 5 || seconds > 3600) {
      setVoiceStatus("请输入 5–3600 之间的整数秒数");
      return;
    }
    const speed = Number(speedScale);
    if (!Number.isFinite(speed) || speed < 0.5 || speed > 2) {
      setVoiceStatus("请输入 0.5–2.0 之间的语速倍率");
      return;
    }
    const saved = await saveConfig({
      ...config,
      asr: { ...config.asr, language: asrLanguage },
      tts: {
        ...config.tts,
        mode: ttsMode,
        externalUrl: ttsMode === "externalHttp" ? externalUrl.trim() : config.tts.externalUrl,
        speakerId: speakerId ?? config.tts.speakerId,
        preloadOnStartup,
        startupGreeting,
        speedScale: speed,
      },
      mic: { mode: micMode, releaseAfterSecs: seconds, autoDowngradeBluetooth: autoDowngrade },
    }, "voice", setVoiceStatus);
    if (saved) setSpeakerId(saved.tts.speakerId);
  }

  function clearSpeakers() {
    speakerRevision.current++;
    setSpeakers(undefined);
    setSpeakerStatus("");
    setLoadingSpeakers(false);
    setSpeakerId(undefined);
  }

  async function refreshSpeakers() {
    const revision = ++speakerRevision.current;
    setLoadingSpeakers(true);
    setSpeakerStatus("");
    try {
      const url = externalUrl.trim();
      const live = config?.tts.mode === "externalHttp" && config.tts.externalUrl === url;
      const result = await commands.listTtsSpeakers(live ? null : url);
      if (speakerRevision.current !== revision) return;
      setSpeakers(result);
      const styles = result.flatMap((speaker) => speaker.styles);
      setSpeakerId((current) => {
        const preferred = current ?? (live ? config.tts.speakerId : undefined);
        return styles.some((style) => style.id === preferred) ? preferred : styles[0]?.id;
      });
      if (!styles.length) setSpeakerStatus("外部 TTS 服务没有可用说话人");
    } catch (failure) {
      if (speakerRevision.current === revision) setSpeakerStatus(errorMessage(failure));
    } finally {
      if (speakerRevision.current === revision) setLoadingSpeakers(false);
    }
  }

  async function saveNetwork(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || saving) return;
    await saveConfig({
      ...config,
      network: {
        ...config.network,
        httpProxy: httpProxy.trim() || null,
        githubProxyPrefix: githubProxyPrefix.trim() || null,
      },
    }, "network", setNetworkStatus);
  }

  async function saveLlm(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || saving) return;
    const test = (event.nativeEvent as SubmitEvent).submitter?.getAttribute("value") === "test";
    const llm: LlmConfig = {
      baseUrl: llmDraft.baseUrl.trim(),
      apiKey: llmDraft.apiKey.trim(),
      model: llmDraft.model.trim(),
      temperature: Number(llmDraft.temperature),
      timeoutSecs: Number(llmDraft.timeoutSecs),
    };
    setSaving(true);
    setLlmStatus({ text: test ? "正在保存并测试连接…" : "" });
    let saved = false;
    try {
      setConfig(await commands.updateConfig({ ...config, llm }, "llm"));
      saved = true;
      if (llm.baseUrl !== config.llm.baseUrl || llm.apiKey !== config.llm.apiKey || llm.model !== config.llm.model) {
        setLlmVerified(false);
      }
      void refreshHealth();
      if (!test) {
        setLlmStatus({ text: "已保存并应用" });
        return;
      }
      const result = await commands.testLlmConnection();
      setLlmVerified(result.ok);
      setLlmStatus(result.ok
        ? { text: `连接成功 · ${result.latencyMs} ms · ${redactLlmDetails(result.model, llm)}` }
        : { text: `连接失败 · ${redactLlmDetails(result.message, llm)}`, failed: true });
    } catch (failure) {
      if (test && saved) setLlmVerified(false);
      setLlmStatus({ text: `${saved ? "测试失败" : "保存失败"} · ${redactLlmDetails(errorMessage(failure), llm)}`, failed: true });
    } finally {
      setSaving(false);
    }
  }

  async function saveProfile(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving || !profileReady || !jlptLevels.includes(jlptTarget)) return;
    setSaving(true);
    setProfileStatus("");
    try {
      const profile = await commands.getMemoryProfile();
      await commands.saveMemoryProfile({ ...profile, jlptTarget, updatedAtMs: Date.now() });
      setProfileStatus("已保存并应用");
    } catch (failure) {
      setProfileStatus(errorMessage(failure));
    } finally {
      setSaving(false);
    }
  }

  const voiceReady = !!health && health.asr.kind !== "mock" && health.ttsEngineId !== "mock-tts";
  const llmReady = !!health?.llmConfigured && llmVerified;
  const avatarReady = !!config && (config.avatar.mode === "sprite" ||
    (!!config.avatar.cubismCorePath && !!config.avatar.live2dModelPath));

  return (
    <main className="w-full h-full bg-[#f7f5f1] text-slate-900 p-6 overflow-auto">
      <header className="mb-6 flex items-center justify-between gap-4">
        <h1 className="text-xl font-bold">Nihonco 设置</h1>
        <button
          type="button"
          className="px-3 py-1.5 rounded-lg border border-slate-300 bg-white cursor-pointer"
          onClick={() => void commands.hideSettingsWindow().catch((failure) => setStatus(errorMessage(failure)))}
        >
          隐藏设置
        </button>
      </header>

      {healthError && <p role="status" className="mb-4 text-sm text-red-800">读取引擎状态失败 · {healthError}</p>}
      {preparationNeeded && !(voiceReady && llmReady && avatarReady) && (
        <section aria-labelledby="preparation-heading" className="mb-6 rounded-xl border border-teal-200 bg-teal-50 p-4">
          <h2 id="preparation-heading" className="mb-2 font-semibold">新手准备清单</h2>
          <ol className="space-y-2 text-sm">
            {[
              { done: voiceReady, href: "#resources", label: "模型 / 声线就绪" },
              { done: llmReady, href: "#llm", label: "填写 LLM API Key 并测试连接" },
              { done: avatarReady, href: "#avatar", label: "选配 Live2D 形象，默认立绘可直接开聊" },
            ].map(({ done, href, label }, index) => (
              <li key={href} className="flex items-baseline gap-2">
                <span aria-label={done ? "已完成" : "待完成"}>{done ? "✓" : "○"}</span>
                <a href={href} className="text-teal-900 underline underline-offset-2"
                  onClick={(event) => {
                    event.preventDefault();
                    document.getElementById(href.slice(1))?.scrollIntoView({ block: "start" });
                  }}>{index + 1}. {label}</a>
              </li>
            ))}
          </ol>
        </section>
      )}

      <section id="llm" ref={llmSection} className="mb-6 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">大模型（LLM）设置</h2>
        <form className="space-y-3" onSubmit={(event) => void saveLlm(event)}>
          <fieldset disabled={!config || saving} className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-sm">
            <label className="grid gap-1">
              Base URL
              <input className={fieldStyle} type="url" required spellCheck={false}
                value={llmDraft.baseUrl} onChange={(event) => setLlmDraft({ ...llmDraft, baseUrl: event.target.value })} />
            </label>
            <div className="flex flex-wrap items-end gap-2">
              <label className="grid gap-1 min-w-0 flex-1">
                API Key
                <input ref={apiKeyInput} className={fieldStyle} type={showApiKey ? "text" : "password"} autoComplete="off" spellCheck={false}
                  value={llmDraft.apiKey} onChange={(event) => setLlmDraft({ ...llmDraft, apiKey: event.target.value })} />
              </label>
              <button type="button" className={fieldStyle} aria-pressed={showApiKey} onClick={() => setShowApiKey(!showApiKey)}>
                {showApiKey ? "隐藏" : "显示"}密钥
              </button>
            </div>
            <label className="grid gap-1">
              Model
              <input className={fieldStyle} required spellCheck={false}
                value={llmDraft.model} onChange={(event) => setLlmDraft({ ...llmDraft, model: event.target.value })} />
            </label>
            <div className="grid grid-cols-2 gap-2">
              <label className="grid gap-1">
                Temperature
                <input className={fieldStyle} type="number" min={0} max={2} step="any" required
                  value={llmDraft.temperature} onChange={(event) => setLlmDraft({ ...llmDraft, temperature: event.target.value })} />
              </label>
              <label className="grid gap-1">
                Timeout（秒）
                <input className={fieldStyle} type="number" min={1} max={600} step={1} required
                  value={llmDraft.timeoutSecs} onChange={(event) => setLlmDraft({ ...llmDraft, timeoutSecs: event.target.value })} />
              </label>
            </div>
          </fieldset>
          <div className="flex flex-wrap gap-2">
            <button type="submit" className={primaryButton} disabled={!config || saving}>保存大模型设置</button>
            <button type="submit" value="test" className={fieldStyle} disabled={!config || saving} title="保存当前配置后测试">
              测试连接
            </button>
          </div>
          <p role="status" className={`text-sm ${llmStatus.failed ? "text-red-800" : "text-slate-700"}`}>{llmStatus.text}</p>
        </form>
      </section>

      <section id="avatar" className="mb-6 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">桌宠形象</h2>
        <form className="space-y-3" onSubmit={(event) => void saveAvatar(event)}>
          <label className="flex items-center gap-3 text-sm">
            渲染器
            <select
              className="rounded border border-slate-300 px-2 py-1"
              value={mode}
              onChange={(event) => setMode(event.target.value === "live2d" ? "live2d" : "sprite")}
            >
              <option value="sprite">内置立绘</option>
              <option value="live2d">本地 Live2D</option>
            </select>
          </label>
          {mode === "live2d" && (
            <>
              <label className="grid gap-1 text-sm">
                官方 Cubism Core 脚本
                <input
                  className="rounded border border-slate-300 px-2 py-1"
                  value={corePath}
                  onChange={(event) => setCorePath(event.target.value)}
                  placeholder="C:\\Live2D\\Core\\live2dcubismcore.min.js"
                  spellCheck={false}
                  required
                />
              </label>
              <label className="grid gap-1 text-sm">
                本地模型文件
                <input
                  className="rounded border border-slate-300 px-2 py-1"
                  value={modelPath}
                  onChange={(event) => setModelPath(event.target.value)}
                  placeholder="C:\\Live2D\\Hiyori\\Hiyori.model3.json"
                  spellCheck={false}
                  required
                />
              </label>
            </>
          )}
          <button
            type="submit"
            className="rounded-lg bg-teal-800 px-3 py-1.5 text-white disabled:opacity-40 cursor-pointer"
            disabled={!config || saving}
          >
            应用形象
          </button>
          <p role="status" className="text-sm text-slate-700">{status}</p>
        </form>
        <form className="mt-4 space-y-2 border-t border-slate-200 pt-4 text-sm" onSubmit={(event) => void saveFrameRates(event)}>
          <fieldset disabled={!frameRates || saving} className="space-y-2">
            <legend className="font-medium mb-2">Live2D 帧率</legend>
            <div className="flex flex-wrap gap-3">
              {(["活跃时帧率", "非活跃时帧率"] as const).map((label, index) => (
                <label key={label} className="grid gap-1">
                  {label}
                  <select className={fieldStyle} value={frameRates?.[index] ?? ""} onChange={(event) => {
                    if (!frameRates) return;
                    const fps = Number(event.target.value);
                    setFrameRates(index === 0 ? [fps, frameRates[1]] : [frameRates[0], fps]);
                  }}>
                    {!frameRates && <option value="">读取中…</option>}
                    {live2dFpsOptions.map((fps) => (
                      <option key={fps} value={fps}>{fps ? `${fps} FPS` : "跟随屏幕刷新率"}</option>
                    ))}
                  </select>
                </label>
              ))}
            </div>
            <p className="text-slate-600">移动光标、拖动或播报时使用活跃帧率。两栏选择相同档位即可固定帧率。</p>
          </fieldset>
          <button type="submit" className={primaryButton} disabled={!frameRates || saving}>保存帧率</button>
          <p role="status" className="text-slate-700">{frameRateStatus}</p>
        </form>
      </section>

      <section className="mb-6 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">语音设置</h2>
        <form className="space-y-4 text-sm" onSubmit={(event) => void saveVoice(event)}>
          <fieldset disabled={!config || saving} className="grid gap-3">
            <label className="grid gap-1">
              TTS 引擎
              <select className={fieldStyle} value={ttsMode} onChange={(event) => {
                setTtsMode(event.target.value as TtsProviderMode);
                clearSpeakers();
              }}>
                <option value="voicevoxBuiltin">内置 VOICEVOX（推荐，零后台进程）</option>
                <option value="externalHttp">外部 VOICEVOX / AivisSpeech HTTP URL</option>
              </select>
            </label>
            {ttsMode === "externalHttp" && (
              <>
                <label className="grid gap-1">
                  外部 TTS URL
                  <input className={fieldStyle} type="url" required spellCheck={false}
                    placeholder="http://127.0.0.1:10101 或 http://127.0.0.1:50021"
                    value={externalUrl} onChange={(event) => {
                      setExternalUrl(event.target.value);
                      clearSpeakers();
                    }} />
                </label>
                <div className="flex flex-wrap items-end gap-2">
                  <label className="grid min-w-48 flex-1 gap-1">
                    说话人 / 风格
                    <select className={fieldStyle} disabled={loadingSpeakers || !speakers?.length}
                      value={speakerId ?? ""} onChange={(event) => setSpeakerId(Number(event.target.value))}>
                      {!speakers?.length && <option value={speakerId ?? ""}>
                        {speakerId === undefined ? "刷新后选择" : `当前风格 ID ${speakerId}`}
                      </option>}
                      {speakers?.map((speaker) => (
                        <optgroup key={speaker.uuid} label={speaker.name}>
                          {speaker.styles.map((style) => <option key={style.id} value={style.id}>{style.name}</option>)}
                        </optgroup>
                      ))}
                    </select>
                  </label>
                  <button type="button" className={fieldStyle} disabled={!externalUrl.trim() || loadingSpeakers}
                    onClick={() => void refreshSpeakers()}>{loadingSpeakers ? "正在读取…" : "刷新说话人"}</button>
                </div>
                {speakerStatus && <p role="status" className="text-red-800">{speakerStatus}</p>}
              </>
            )}
          </fieldset>
          <fieldset disabled={!config || saving} className="flex flex-wrap gap-4">
            <label className="grid gap-1">
              ASR 识别语言
              <select className={fieldStyle} value={asrLanguage} onChange={(event) => setAsrLanguage(event.target.value)}>
                {asrLanguage !== "ja" && asrLanguage !== "zh" && <option value={asrLanguage}>{asrLanguage}</option>}
                <option value="ja">日语</option>
                <option value="zh">中文</option>
              </select>
            </label>
            <label className="grid gap-1">
              TTS 语速倍率
              <input className={fieldStyle} type="number" min={0.5} max={2} step="any" required
                value={speedScale} onChange={(event) => setSpeedScale(event.target.value)} />
            </label>
          </fieldset>
          <fieldset className="space-y-2" disabled={!config || saving}>
            <legend className="font-medium mb-1">启动语音</legend>
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={preloadOnStartup} onChange={(event) => setPreloadOnStartup(event.target.checked)} />
              启动时预加载语音模型
            </label>
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={startupGreeting} onChange={(event) => setStartupGreeting(event.target.checked)} />
              启动时播放开场问候
            </label>
          </fieldset>
          <fieldset className="space-y-2" disabled={!config || saving}>
            <legend className="font-medium mb-1">麦克风保活</legend>
            {(Object.keys(micModes) as MicKeepAliveMode[]).map((key) => {
              const mode = micModes[key];
              return (
                <label key={key} className="flex items-start gap-2 rounded border border-slate-200 p-2">
                  <input
                    className="mt-1"
                    name="mic-mode"
                    type="radio"
                    checked={micMode === key}
                    onChange={() => setMicMode(key)}
                  />
                  <span className="grid gap-1">
                    <span className="font-medium">{mode.name}</span>
                    <span>利 · {mode.benefit}</span>
                    <span>弊 · {mode.drawback}</span>
                  </span>
                </label>
              );
            })}
            {micMode === "timed" && (
              <label className="flex items-center gap-2">
                释放延迟（5–3600 秒）
                <input
                  className="w-24 rounded border border-slate-300 px-2 py-1"
                  type="number"
                  min={5}
                  max={3600}
                  required
                  value={releaseSeconds}
                  onChange={(event) => setReleaseSeconds(event.target.value)}
                />
              </label>
            )}
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={autoDowngrade} onChange={(event) => setAutoDowngrade(event.target.checked)} />
              检测到蓝牙耳机时自动回退为仅录音时开麦
            </label>
          </fieldset>
          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded bg-slate-50 p-2" aria-live="polite">
            <dt>默认麦克风</dt>
            <dd>{micStatus ? micStatus.deviceName ?? "未连接" : "读取中…"}</dd>
            <dt>蓝牙通话麦</dt>
            <dd>{micStatus?.deviceName ? (micStatus.isBluetooth ? "是" : "否") : "待检测"}</dd>
            <dt>实际生效模式</dt>
            <dd>{micStatus ? micModes[micStatus.effectiveMode].name : "读取中…"}</dd>
            <dt>采集状态</dt>
            <dd>{micStatus ? micStatus.recording ? "录音中" : micStatus.streamOpen ? "设备保活中" : "设备已释放" : "读取中…"}</dd>
          </dl>
          {micStatusError && <p role="status" className="text-red-800">{micStatusError}</p>}
          <button
            type="submit"
            className="rounded-lg bg-teal-800 px-3 py-1.5 text-white disabled:opacity-40 cursor-pointer"
            disabled={!config || saving}
          >
            应用语音设置
          </button>
          <p role="status" className="text-slate-700">{voiceStatus}</p>
        </form>
      </section>

      <section className="mb-6 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">学习设置</h2>
        <form className="space-y-2 text-sm" onSubmit={(event) => void saveProfile(event)}>
          <div className="flex flex-wrap items-center gap-3">
            <label className="flex items-center gap-2">
              目标 JLPT 等级
              <select className={fieldStyle} value={jlptTarget} disabled={!profileReady || saving}
                onChange={(event) => setJlptTarget(event.target.value)}>
                {!jlptLevels.includes(jlptTarget) && <option value={jlptTarget} disabled>请选择</option>}
                {jlptLevels.map((level) => <option key={level} value={level}>{level}</option>)}
              </select>
            </label>
            <button type="submit" className={primaryButton}
              disabled={!profileReady || saving || !jlptLevels.includes(jlptTarget)}>保存学习目标</button>
          </div>
          <p role="status" className="text-slate-700">{profileStatus}</p>
        </form>
      </section>

      <section className="mb-6 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">下载网络设置</h2>
        <form className="space-y-3 text-sm" onSubmit={(event) => void saveNetwork(event)}>
          <fieldset disabled={!config || saving} className="grid gap-3 sm:grid-cols-2">
            <label className="grid gap-1">
              网络代理
              <input className={fieldStyle} type="url" autoComplete="off" spellCheck={false}
                value={httpProxy} onChange={(event) => setHttpProxy(event.target.value)}
                placeholder="http://127.0.0.1:7890" />
            </label>
            <label className="grid gap-1">
              GitHub 加速前缀
              <input className={fieldStyle} type="url" spellCheck={false}
                value={githubProxyPrefix} onChange={(event) => setGithubProxyPrefix(event.target.value)}
                placeholder="https://mirror.example/" />
            </label>
          </fieldset>
          <button type="submit" className={primaryButton} disabled={!config || saving}>保存网络设置</button>
          <p role="status" className="text-slate-700">{networkStatus}</p>
        </form>
      </section>
      <ResourceCenter refreshHealth={refreshHealth} />
    </main>
  );
}
