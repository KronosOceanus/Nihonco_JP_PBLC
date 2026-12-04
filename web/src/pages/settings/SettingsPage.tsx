import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef, useState, type FormEvent, type MouseEvent } from "react";
import type { AvatarFrameRates } from "../../avatar/controller";
import {
  commands,
  type AppConfig_Serialize,
  type AppHealth_Serialize,
  type AsrConfig_Serialize,
  type DroppedImportReport_Serialize,
  type LlmConfig,
  type ReasoningEffort,
  type MicKeepAliveMode,
  type MicStatusDto,
  type TtsConfig_Serialize,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { AivisSpeechResources, aivisModelDropId, isAivmxPath } from "./AivisSpeechPanel";
import { AvatarLibrary } from "./AvatarLibrary";
import { DataTools, RecentLogs } from "./DataTools";
import { MemorySettings } from "./MemorySettings";
import { fieldStyle, primaryButton } from "./PathPicker";
import { DetectModels, ProviderModelField, ReasoningEffortField, useProviderModels } from "./ProviderModels";
import { PetUiSettings } from "./PetUiSettings";
import { ResourceCenter } from "./ResourceCenter";
import { ScreenPeekSettings } from "./ScreenPeekSettings";
import { ShortcutSettings } from "./ShortcutSettings";
import { StudyProgress } from "./StudyProgress";
import { TtsSettingsFields } from "./TtsSettingsFields";
import { useVoiceAssets } from "./VoiceAssets";

const reazonVariants = [
  { variant: "int8", id: "reazonspeech-ja-int8", label: "轻量版（int8 · 约 160 MB）" },
  { variant: "fp32", id: "reazonspeech-ja-fp32", label: "全量版（fp32 · 约 600 MB）" },
] as const;

const micModes = {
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

const live2dFpsOptions = [30, 60, 90, 120, 144, 165, 240, 0];
const bailianAsrModel = "qwen-audio-3.0-asr-flash";
const asrEngines = {
  vulkan: "本地 Whisper · Vulkan", cuda: "本地 Whisper · CUDA", cpu: "本地 Whisper · CPU",
  cloud: "云端 AI", mock: "未就绪",
} satisfies Record<AppHealth_Serialize["asr"]["kind"], string>;
const sections = { general: "常规", progress: "学习进度", memory: "长期记忆", data: "导入与维护", logs: "日志" } as const;
type Section = keyof typeof sections;
const generalSections = [
  { id: "llm", label: "大语言模型" },
  { id: "avatar", label: "桌宠形象" },
  { id: "pet-ui", label: "桌宠互动" },
  { id: "shortcuts", label: "快捷键" },
  { id: "voice", label: "语音设置" },
  { id: "screen-peek", label: "屏幕陪伴" },
  { id: "network", label: "下载网络" },
  { id: "resources", label: "资源中心" },
] as const;

function scrollToGeneralSection(id: string) {
  document.getElementById(id)?.scrollIntoView({ behavior: "smooth", block: "start" });
}

function followSectionLink(event: MouseEvent<HTMLAnchorElement>) {
  event.preventDefault();
  scrollToGeneralSection(event.currentTarget.hash.slice(1));
}

function usesLlmForAsr(asr: AsrConfig_Serialize) {
  return !(asr.cloudBaseUrl?.trim() || asr.cloudApiKey?.trim());
}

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
  const apiKeyInput = useRef<HTMLInputElement>(null);
  const [status, setStatus] = useState("");
  const [frameRates, setFrameRates] = useState<AvatarFrameRates>();
  const [frameRateStatus, setFrameRateStatus] = useState("");
  const [saving, setSaving] = useState(false);
  const [voiceStatus, setVoiceStatus] = useState("");
  const [voicePackStatus, setVoicePackStatus] = useState("");
  const [micStatus, setMicStatus] = useState<MicStatusDto>();
  const [micStatusError, setMicStatusError] = useState("");
  const micStatusRevision = useRef(0);
  const [micMode, setMicMode] = useState<MicKeepAliveMode>("alwaysOn");
  const [releaseSeconds, setReleaseSeconds] = useState("");
  const [autoDowngrade, setAutoDowngrade] = useState(true);
  const [asrDraft, setAsrDraft] = useState<AsrConfig_Serialize>();
  const [reuseAsrLlm, setReuseAsrLlm] = useState(true);
  const [ttsDraft, setTtsDraft] = useState<TtsConfig_Serialize>();
  const [httpProxy, setHttpProxy] = useState("");
  const [githubProxyPrefix, setGithubProxyPrefix] = useState("");
  const [networkStatus, setNetworkStatus] = useState("");
  const [llmDraft, setLlmDraft] = useState({ baseUrl: "", apiKey: "", model: "", temperature: "", timeoutSecs: "", reasoningEffort: "auto" as ReasoningEffort });
  const [showApiKey, setShowApiKey] = useState(false);
  const [llmStatus, setLlmStatus] = useState<{ text: string; failed?: boolean }>({ text: "" });
  const [section, setSection] = useState<Section>("general");
  const scrollContainer = useRef<HTMLElement>(null);
  const generalNav = useRef<HTMLElement>(null);
  const [activeGeneralSection, setActiveGeneralSection] = useState<string>("llm");
  const configLoaded = config !== null;
  const [importRevision, setImportRevision] = useState(0);
  const [hideRevision, setHideRevision] = useState(0);
  const [dropDragging, setDropDragging] = useState(false);
  const [dropBusy, setDropBusy] = useState(false);
  const [dropReport, setDropReport] = useState<DroppedImportReport_Serialize | null>(null);
  const [dropError, setDropError] = useState("");
  const [avatarRefreshToken, setAvatarRefreshToken] = useState(0);

  const chatModels = useProviderModels("chat", llmDraft.baseUrl, llmDraft.apiKey, Number(llmDraft.timeoutSecs),
    (baseUrl) => setLlmDraft((draft) => ({ ...draft, baseUrl })));
  const patchAsr = (patch: Partial<AsrConfig_Serialize>) => setAsrDraft((previous) => previous && { ...previous, ...patch });
  const asrModels = useProviderModels("asr", reuseAsrLlm ? config?.llm.baseUrl ?? "" : asrDraft?.cloudBaseUrl ?? "",
    reuseAsrLlm ? config?.llm.apiKey ?? "" : asrDraft?.cloudApiKey ?? "", config?.llm.timeoutSecs ?? 30,
    reuseAsrLlm ? undefined : (cloudBaseUrl) => patchAsr({ cloudBaseUrl }));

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

  const resources = useVoiceAssets(refreshHealth);
  const refreshResources = useRef(resources.refresh);
  useEffect(() => { refreshResources.current = resources.refresh; }, [resources.refresh]);

  useEffect(() => {
    const container = scrollContainer.current;
    const nav = generalNav.current;
    if (section !== "general" || !container || !nav) return;

    const targets = generalSections.flatMap(({ id }) => {
      const target = document.getElementById(id);
      return target ? [target] : [];
    }).reverse();
    let frame: number | undefined;
    const update = () => {
      frame = undefined;
      const threshold = nav.getBoundingClientRect().bottom + 24;
      const current = targets.find((target) => target.getBoundingClientRect().top <= threshold);
      setActiveGeneralSection(current?.id ?? "llm");
    };
    const scheduleUpdate = () => { frame ??= requestAnimationFrame(update); };
    const observer = new ResizeObserver(scheduleUpdate);
    for (const element of [container, nav, ...targets]) observer.observe(element);
    container.addEventListener("scroll", scheduleUpdate, { passive: true });
    scheduleUpdate();
    return () => {
      if (frame !== undefined) cancelAnimationFrame(frame);
      observer.disconnect();
      container.removeEventListener("scroll", scheduleUpdate);
    };
  }, [section, configLoaded]);

  useEffect(() => {
    const nav = generalNav.current;
    const link = nav?.querySelector('[aria-current="location"]');
    if (!nav || !link) return;
    const { left, right } = nav.getBoundingClientRect();
    const linkBounds = link.getBoundingClientRect();
    if (linkBounds.left < left) nav.scrollLeft += linkBounds.left - left;
    if (linkBounds.right > right) nav.scrollLeft += linkBounds.right - right;
  }, [section, activeGeneralSection]);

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
      setMicMode(result.mic.mode);
      setReleaseSeconds(String(result.mic.releaseAfterSecs));
      setAutoDowngrade(result.mic.autoDowngradeBluetooth);
      setAsrDraft(result.asr);
      setReuseAsrLlm(usesLlmForAsr(result.asr));
      setTtsDraft(result.tts);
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
      if (!active || (payload !== "llm" && payload !== "resources")) return;
      setSection("general");
      requestAnimationFrame(() => {
        if (!active) return;
        scrollToGeneralSection(payload);
        if (payload === "llm") apiKeyInput.current?.focus({ preventScroll: true });
      });
    });
    const uiListener = listen("pet-ui-config-updated", () => {
      void commands.getConfig().then((latest) => {
        if (active) setConfig((current) => current && ({ ...current, petUi: latest.petUi, companionMode: latest.companionMode }));
      }).catch((failure) => { if (active) setStatus(errorMessage(failure)); });
    });
    const asrListener = listen("asr-engine-updated", () => {
      if (active) void refreshHealth();
    });
    void asrListener.catch((failure) => { if (active) setHealthError(errorMessage(failure)); });
    void uiListener.catch((failure) => { if (active) setStatus(errorMessage(failure)); });
    void sectionListener.catch((failure) => {
      if (active) setStatus(errorMessage(failure));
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
      void uiListener.then((unlisten) => unlisten(), () => undefined);
      void sectionListener.then((unlisten) => unlisten(), () => undefined);
      void asrListener.then((unlisten) => unlisten(), () => undefined);
      clearInterval(timer);
      window.removeEventListener("focus", refreshMicStatus);
    };
  }, [refreshHealth, refreshMicStatus]);

  useEffect(() => {
    let active = true;
    let importing = false;

    async function refreshAvatar() {
      try {
        const latest = await commands.getConfig();
        if (active) setConfig((current) => current ? { ...current, avatar: latest.avatar } : latest);
      } catch (failure) {
        if (active) setDropError(`无法刷新形象设置 · ${errorMessage(failure)}`);
      } finally {
        if (active) setAvatarRefreshToken((token) => token + 1);
      }
    }

    async function importDropped(paths: string[]) {
      importing = true;
      setDropBusy(true);
      setDropError("");
      try {
        const report = await commands.importDroppedResources(paths);
        if (!active) return;
        setDropReport(report);
        await Promise.all([
          report.updatedLive2d && refreshAvatar(),
          // The resource refresh also refreshes engine health.
          (report.reloadedTts || report.reloadedAsr) && refreshResources.current(),
        ]);
      } catch (failure) {
        if (active) setDropError(`拖拽导入失败 · ${errorMessage(failure)}`);
      } finally {
        importing = false;
        if (active) setDropBusy(false);
      }
    }

    async function listenForDrops() {
      let draggingResources = false;
      const resourcePaths = (paths: string[]) => document.getElementById(aivisModelDropId)
        ? paths.filter((path) => !isAivmxPath(path)) : paths;
      return getCurrentWebview().onDragDropEvent(({ payload }) => {
        if (!active) return;
        if (payload.type === "enter") {
          draggingResources = resourcePaths(payload.paths).length > 0;
          setDropDragging(draggingResources);
        } else if (payload.type === "over") {
          setDropDragging(draggingResources);
        } else {
          draggingResources = false;
          setDropDragging(false);
          if (payload.type === "drop" && !importing) {
            const paths = resourcePaths(payload.paths);
            if (paths.length) void importDropped(paths);
          }
        }
      });
    }

    const subscription = listenForDrops();
    void subscription.catch((failure) => {
      if (active) setDropError(`无法启用拖拽导入 · ${errorMessage(failure)}`);
    });
    return () => {
      active = false;
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, []);

  async function saveConfig(
    next: AppConfig_Serialize,
    scope: "tts" | "voice" | "network" | "screenPeek" | "petUi" | "companionMode",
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
      if (scope === "voice") void refreshMicStatus();
      if (scope === "voice" || scope === "tts") void refreshHealth();
      setSaving(false);
    }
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

  async function chooseReazon({ variant, id }: typeof reazonVariants[number]) {
    if (!config || saving) return;
    if (!resources.assets.some((asset) => asset.id === id && asset.status === "installed")) {
      const card = document.getElementById(id);
      if (card) {
        card.focus({ preventScroll: true });
        scrollToGeneralSection(id);
        card.animate([
          { boxShadow: "inset 0 0 0 2px #0f766e", backgroundColor: "#f0fdfa", offset: 0 },
          { boxShadow: "inset 0 0 0 2px #0f766e", backgroundColor: "#f0fdfa", offset: 0.7 },
          { boxShadow: "inset 0 0 0 0 transparent", backgroundColor: "transparent", offset: 1 },
        ], { duration: 2000 });
      } else {
        scrollToGeneralSection("resources");
      }
      return;
    }

    const saved = await saveConfig({
      ...config,
      asr: { ...config.asr, providerMode: "reazonSpeechLocal", language: "ja", reazonVariant: variant },
    }, "voice", setVoiceStatus);
    if (saved) patchAsr({ reazonVariant: saved.asr.reazonVariant });
  }

  async function saveVoice(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || !ttsDraft || !asrDraft || saving) return;
    const seconds = micMode === "timed" ? Number(releaseSeconds) : config.mic.releaseAfterSecs;
    if (!Number.isInteger(seconds) || seconds < 5 || seconds > 3600) {
      setVoiceStatus("请输入 5–3600 之间的整数秒数");
      return;
    }
    const cloudBaseUrl = reuseAsrLlm ? null : asrDraft.cloudBaseUrl?.trim() || null;
    const cloudApiKey = reuseAsrLlm ? null : asrDraft.cloudApiKey?.trim() || null;
    if (asrDraft.providerMode === "cloudAi" && !reuseAsrLlm && (!cloudBaseUrl || !cloudApiKey)) {
      setVoiceStatus("请填写独立的云端语音识别服务地址和密钥");
      return;
    }
    const saved = await saveConfig({
      ...config,
      asr: { ...asrDraft, cloudBaseUrl, cloudApiKey, cloudModel: asrDraft.cloudModel?.trim() || null },
      tts: {
        ...ttsDraft,
        externalUrl: ttsDraft.mode === "externalHttp" ? ttsDraft.externalUrl?.trim() || null : config.tts.externalUrl,
        cloudBaseUrl: ttsDraft.cloudBaseUrl?.trim() || null,
        cloudApiKey: ttsDraft.cloudApiKey?.trim() || null,
        cloudModel: ttsDraft.cloudModel?.trim() || null,
        cloudVoice: ttsDraft.cloudVoice?.trim() || null,
      },
      mic: { mode: micMode, releaseAfterSecs: seconds, autoDowngradeBluetooth: autoDowngrade },
    }, "voice", setVoiceStatus);
    if (saved) {
      setTtsDraft(saved.tts);
      setAsrDraft(saved.asr);
      setReuseAsrLlm(usesLlmForAsr(saved.asr));
      setMicMode(saved.mic.mode);
      setReleaseSeconds(String(saved.mic.releaseAfterSecs));
      setAutoDowngrade(saved.mic.autoDowngradeBluetooth);
    }
  }

  async function applyCurrentVoice() {
    if (!config || !ttsDraft || saving) return;
    const saved = await saveConfig({ ...config, tts: ttsDraft }, "tts", setVoicePackStatus);
    if (saved) {
      setTtsDraft(saved.tts);
      setVoicePackStatus("已应用并开始预热…");
    }
  }

  async function applyAivisVoice(patch: Partial<TtsConfig_Serialize>) {
    setSaving(true);
    setVoiceStatus("");
    setVoicePackStatus("");
    try {
      const latest = await commands.getConfig();
      const saved = await commands.updateConfig({ ...latest, tts: { ...latest.tts, ...patch } }, "tts");
      setConfig(saved);
      setTtsDraft((draft) => draft && {
        ...draft, mode: saved.tts.mode, externalUrl: saved.tts.externalUrl,
        aivis: saved.tts.aivis, speakerId: saved.tts.speakerId,
      });
    } finally {
      void refreshHealth();
      setSaving(false);
    }
  }

  function applyResourceConfig(saved: AppConfig_Serialize) {
    setConfig(saved);
    setAsrDraft((draft) => draft && config?.asr.reazonVariant !== saved.asr.reazonVariant
      ? { ...draft, reazonVariant: saved.asr.reazonVariant } : draft);
    setTtsDraft((draft) => {
      if (!draft) return draft;
      const changedVoice = config?.tts.speakerId !== saved.tts.speakerId || config?.tts.vvmFile !== saved.tts.vvmFile;
      const changedEngine = config?.tts.aivis.engineDir !== saved.tts.aivis.engineDir
        || config?.tts.aivis.autoStart !== saved.tts.aivis.autoStart;
      return {
        ...draft,
        ...(changedVoice ? { speakerId: saved.tts.speakerId, vvmFile: saved.tts.vvmFile } : {}),
        ...(changedEngine ? {
          aivis: { ...draft.aivis, engineDir: saved.tts.aivis.engineDir, autoStart: saved.tts.aivis.autoStart },
        } : {}),
      };
    });
  }

  async function saveAivisDirectory(engineDir: string) {
    const current = await commands.getConfig();
    const saved = await commands.updateConfig({
      ...current, tts: { ...current.tts, aivis: { ...current.tts.aivis, engineDir } },
    }, "aivisDirectory");
    applyResourceConfig(saved);
  }

  const patchTts = useCallback((patch: Partial<TtsConfig_Serialize>) => {
    setTtsDraft((previous) => previous && { ...previous, ...patch });
  }, []);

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
      reasoningEffort: llmDraft.reasoningEffort,
    };
    setSaving(true);
    setLlmStatus({ text: test ? "正在保存并测试连接…" : "" });
    let saved = false;
    try {
      let savedConfig = await commands.updateConfig({ ...config, llm }, "llm");
      setConfig(savedConfig);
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
      const resolved = result.resolvedBaseUrl;
      const hint = resolved && resolved !== llm.baseUrl ? ` · 已自动补齐为 ${resolved}` : "";
      if (resolved) {
        setLlmDraft((draft) => ({ ...draft, baseUrl: resolved }));
        if (resolved !== llm.baseUrl) {
          savedConfig = await commands.updateConfig({ ...savedConfig, llm: { ...savedConfig.llm, baseUrl: resolved } }, "llm");
          setConfig(savedConfig);
        }
      }
      setLlmStatus(result.ok
        ? { text: `连接成功 · ${result.latencyMs} ms · ${redactLlmDetails(result.model, llm)}${hint}` }
        : { text: `连接失败 · ${redactLlmDetails(result.message, llm)}${hint}`, failed: true });
    } catch (failure) {
      if (test && saved) setLlmVerified(false);
      setLlmStatus({ text: `${saved ? "测试失败" : "保存失败"} · ${redactLlmDetails(errorMessage(failure), llm)}`, failed: true });
    } finally {
      setSaving(false);
    }
  }

  const voiceDirty = !!config && !!ttsDraft && !!asrDraft && (
    JSON.stringify(ttsDraft) !== JSON.stringify(config.tts) ||
    JSON.stringify(asrDraft) !== JSON.stringify(config.asr) ||
    micMode !== config.mic.mode ||
    Number(releaseSeconds) !== config.mic.releaseAfterSecs ||
    autoDowngrade !== config.mic.autoDowngradeBluetooth ||
    reuseAsrLlm !== usesLlmForAsr(config.asr)
  );
  const voiceReady = !!health && health.asr.kind !== "mock" && health.ttsEngineId !== "mock-tts";
  const llmReady = !!health?.llmConfigured && llmVerified;
  const avatarReady = !!config && (config.avatar.mode === "sprite" ||
    (!!config.avatar.cubismCorePath && !!config.avatar.live2dModelPath));

  return (
    <main ref={scrollContainer} className="w-full h-full bg-[#f7f5f1] text-slate-900 px-6 pb-6 overflow-auto">
      {(dropDragging || dropBusy) && (
        <p role="status" className="pointer-events-none fixed inset-x-6 top-3 z-20 rounded-lg bg-teal-800 px-3 py-2 text-center text-sm font-medium text-white">
          {dropBusy ? "正在导入拖入的资源，请稍候…" : "松开鼠标即可自动识别并导入资源"}
        </p>
      )}
      <header className="my-6 flex items-center justify-between gap-4">
        <h1 className="text-xl font-bold">Nihonco 设置</h1>
        <button
          type="button"
          className="px-3 py-1.5 rounded-lg border border-slate-300 bg-white cursor-pointer"
          onClick={() => {
            setHideRevision((revision) => revision + 1);
            void commands.hideSettingsWindow().catch((failure) => setStatus(errorMessage(failure)));
          }}
        >
          隐藏设置
        </button>
      </header>
      <nav aria-label="设置分区" className="mb-5 flex flex-wrap gap-2 text-sm">
        {(Object.keys(sections) as Section[]).map((item) => (
          <button key={item} type="button" aria-pressed={section === item}
            className="rounded-lg border border-slate-300 bg-white px-3 py-1.5 aria-pressed:border-teal-800 aria-pressed:bg-teal-800 aria-pressed:text-white"
            onClick={() => setSection(item)}>{sections[item]}</button>
        ))}
      </nav>
      {section === "general" && (
        <nav ref={generalNav} aria-label="常规设置快捷导航"
          className="sticky top-0 z-10 mb-4 -mx-6 flex gap-1 overflow-x-auto border-b border-slate-300/70 bg-[#f7f5f1]/95 px-6 py-2 text-sm backdrop-blur-sm">
          {generalSections.map(({ id, label }) => (
            <a key={id} href={`#${id}`} onClick={followSectionLink} aria-current={activeGeneralSection === id ? "location" : undefined}
              className="shrink-0 rounded-md px-2.5 py-1.5 text-slate-700 hover:bg-white aria-[current=location]:bg-teal-800 aria-[current=location]:text-white">
              {label}
            </a>
          ))}
        </nav>
      )}
      {status && <p role="alert" className="mb-4 text-sm text-red-800">{status}</p>}
      {dropError && <p role="alert" className="mb-4 text-sm text-red-800">{dropError}</p>}

      <div hidden={section !== "general"}>
      {healthError && <p role="status" className="mb-4 text-sm text-red-800">读取引擎状态失败 · {healthError}</p>}
      {preparationNeeded && !(voiceReady && llmReady && avatarReady) && (
        <section aria-labelledby="preparation-heading" className="mb-6 rounded-xl border border-teal-200 bg-teal-50 p-4">
          <h2 id="preparation-heading" className="mb-2 font-semibold">新手准备清单</h2>
          <ol className="space-y-2 text-sm">
            {[
              { done: voiceReady, href: "#resources", label: "模型 / 声线就绪" },
              { done: llmReady, href: "#llm", label: "填写对话模型密钥并测试连接" },
              { done: avatarReady, href: "#avatar", label: "选配 Live2D 形象，默认立绘可直接开聊" },
            ].map(({ done, href, label }, index) => (
              <li key={href} className="flex items-baseline gap-2">
                <span aria-label={done ? "已完成" : "待完成"}>{done ? "✓" : "○"}</span>
                <a href={href} className="text-teal-900 underline underline-offset-2"
                  onClick={followSectionLink}>{index + 1}. {label}</a>
              </li>
            ))}
          </ol>
        </section>
      )}

      <section id="llm" className="mb-6 scroll-mt-16 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">对话大语言模型（LLM）</h2>
        <p className="mb-3 text-sm text-slate-600">负责理解你说的话，并生成桌宠的回复。</p>
        <form className="space-y-3" onSubmit={(event) => void saveLlm(event)}>
          <fieldset disabled={!config || saving} className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-sm">
            <label className="grid gap-1">
              服务地址（Base URL）
              <input className={fieldStyle} type="url" required spellCheck={false}
                value={llmDraft.baseUrl} onChange={(event) => setLlmDraft({ ...llmDraft, baseUrl: event.target.value })} />
            </label>
            <div className="flex flex-wrap items-end gap-2">
              <label className="grid gap-1 min-w-0 flex-1">
                服务密钥（API Key）
                <input ref={apiKeyInput} className={fieldStyle} type={showApiKey ? "text" : "password"} autoComplete="off" spellCheck={false}
                  value={llmDraft.apiKey} onChange={(event) => setLlmDraft({ ...llmDraft, apiKey: event.target.value })} />
              </label>
              <button type="button" className={fieldStyle} aria-pressed={showApiKey} onClick={() => setShowApiKey(!showApiKey)}>
                {showApiKey ? "隐藏" : "显示"}密钥
              </button>
            </div>
            <DetectModels state={chatModels} />
            <ProviderModelField label="对话模型" required value={llmDraft.model} state={chatModels}
              onChange={(model) => setLlmDraft({ ...llmDraft, model })} />
            <ReasoningEffortField value={llmDraft.reasoningEffort}
              onChange={(reasoningEffort) => setLlmDraft({ ...llmDraft, reasoningEffort })} />
            <div className="grid grid-cols-2 gap-2">
              <label className="grid gap-1">
                回答随机度（Temperature）
                <input className={fieldStyle} type="number" min={0} max={2} step="any" required
                  value={llmDraft.temperature} onChange={(event) => setLlmDraft({ ...llmDraft, temperature: event.target.value })} />
              </label>
              <label className="grid gap-1">
                请求超时（Timeout，秒）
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

      <section id="avatar" className="mb-6 scroll-mt-16 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">桌宠形象</h2>
        <p className="mb-3 text-sm text-slate-600">想让桌宠眨眼、动嘴或跟随光标，可导入 Live2D 动态形象和 Cubism Core 播放引擎。</p>
        <AvatarLibrary config={config} busy={saving || dropBusy} onBusy={setSaving} onConfig={setConfig}
          dragging={dropDragging} dropReport={dropReport} refreshToken={avatarRefreshToken} />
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

      {config && <PetUiSettings config={config} busy={saving} hideRevision={hideRevision} save={saveConfig} />}
      <ShortcutSettings config={config} busy={saving} onBusy={setSaving} onConfig={setConfig} />

      <section id="voice" className="mb-6 scroll-mt-16 rounded-xl bg-white p-4 border border-slate-200">
        <h2 className="font-semibold mb-3">语音设置</h2>
        <p className="mb-3 text-sm text-slate-600">语音识别把录音变成文字，语音合成把桌宠的回复读出来。</p>
        <form className="space-y-4 text-sm" onSubmit={(event) => void saveVoice(event)}>
          <div className={`rounded-lg border px-3 py-2 text-xs ${voiceDirty
            ? "border-amber-300 bg-amber-50 font-medium text-amber-950"
            : "border-teal-200 bg-teal-50 text-teal-950"}`}>
            <p>编辑语音字段后，请点击底部「应用语音设置」。启动 AivisSpeech 或点击已安装的 ReazonSpeech 版本会立即应用相应设置。</p>
            <p aria-live="polite">{voiceDirty && "检测到未保存的语音设置修改，请点击底部「应用语音设置」保存。"}</p>
          </div>
          <fieldset disabled={!config || saving} className="grid gap-3">
            {ttsDraft && config && <TtsSettingsFields tts={ttsDraft} llm={config.llm} resources={resources}
              onChange={patchTts} onApplyVoice={applyCurrentVoice} onApplyAivisVoice={applyAivisVoice}
              packStatus={voicePackStatus} />}
          </fieldset>
          {asrDraft && <fieldset disabled={saving} className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
            <legend className="px-1 font-medium">语音识别（ASR）</legend>
            <label className="grid gap-1">
              识别方式
              <select className={fieldStyle} value={asrDraft.providerMode}
                onChange={(event) => {
                  const providerMode = event.target.value as AsrConfig_Serialize["providerMode"];
                  patchAsr(providerMode === "reazonSpeechLocal" ? { providerMode, language: "ja" } : { providerMode });
                }}>
                <option value="reazonSpeechLocal">本地日语极速识别（ReazonSpeech · 推荐）</option>
                <option value="localWhisper">本地通用识别（Whisper · 备选对比）</option>
                <option value="cloudAi">云端 AI</option>
              </select>
            </label>
            {asrDraft.providerMode === "reazonSpeechLocal" ? <div className="grid content-start gap-1">
              <span>识别语言</span>
              <span>日语</span>
            </div> : <label className="grid gap-1">
              识别语言
              <select className={fieldStyle} value={asrDraft.language} onChange={(event) => patchAsr({ language: event.target.value })}>
                {asrDraft.language !== "ja" && asrDraft.language !== "zh" && <option value={asrDraft.language}>{asrDraft.language}</option>}
                <option value="ja">日语</option>
                <option value="zh">中文</option>
              </select>
            </label>}
            <p role="status" className="text-slate-600 sm:col-span-2">
              当前引擎 · {health
                ? (health.asr.kind === "cpu" && config?.asr.providerMode === "reazonSpeechLocal"
                  ? health.asr.deviceName : asrEngines[health.asr.kind])
                : healthError ? "读取失败" : "读取中…"}
              {health?.asr.fallbackReason && ` · ${health.asr.fallbackReason}`}
            </p>
            {asrDraft.providerMode === "reazonSpeechLocal" && <>
              <div className="grid gap-2 sm:col-span-2 sm:grid-cols-2" role="group" aria-label="ReazonSpeech 模型版本">
                {reazonVariants.map((item) => {
                  const installed = resources.assets.some((asset) => asset.id === item.id && asset.status === "installed");
                  const active = installed && config?.asr.providerMode === "reazonSpeechLocal" &&
                    config.asr.reazonVariant === item.variant;
                  return <button key={item.id} type="button" aria-pressed={active} disabled={!config}
                    className={`rounded-lg border px-3 py-2 text-left ${active
                      ? "border-teal-600 bg-teal-50 text-teal-950"
                      : "border-slate-300 bg-white text-slate-900 hover:border-teal-500"}`}
                    onClick={() => void chooseReazon(item)}>
                    <span className="block font-semibold">{item.label}</span>
                    <span className="block text-xs text-slate-600">
                      {active ? "当前版本" : installed ? "已安装 · 点击切换" : "未安装 · 前往下载"}
                    </span>
                  </button>;
                })}
              </div>
              <div className="space-y-1 sm:col-span-2">
                <label className="inline-flex cursor-pointer items-center gap-2">
                  <input type="checkbox" checked={asrDraft.reazonVadEnabled}
                    onChange={(event) => patchAsr({ reazonVadEnabled: event.target.checked })} />
                  抗噪人声分段（Silero VAD）
                </label>
                <p className="text-slate-600">过滤键盘和风扇底噪，在停顿处精准切段，防止吞掉前半句。</p>
                {resources.assets.some((item) => item.id === "silero-vad" && item.status === "installed")
                  ? <p className="text-slate-600">已就绪（约 1.8 MB）</p>
                  : <div className="flex flex-wrap items-center gap-2 text-slate-600">
                    <span>未下载（当前自动回退为基础音量分段）</span>
                    <button type="button" className="font-medium text-teal-800 underline"
                      onClick={() => {
                        document.getElementById("silero-vad")?.focus({ preventScroll: true });
                        scrollToGeneralSection("silero-vad");
                      }}>前往资源中心下载</button>
                  </div>}
              </div>
              {!resources.assets.some((item) => item.kind === "sherpaOnnxRuntime" && item.status === "installed") &&
                <p className="text-slate-600 sm:col-span-2">
                  启用 ReazonSpeech 还需要<a className="font-medium text-teal-800 underline" href="#sherpa-onnx-win-x64"
                    onClick={followSectionLink}>安装 sherpa-onnx 运行库</a>。
                </p>}
            </>}
            {asrDraft.providerMode === "cloudAi" && <>
              <div className="sm:col-span-2">
                <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
                  <input type="checkbox" checked={reuseAsrLlm} onChange={(event) => setReuseAsrLlm(event.target.checked)} />
                  复用主对话接口与密钥
                </label>
              </div>
              {!reuseAsrLlm && <>
                <label className="grid gap-1">
                  云端识别服务地址（Base URL）
                  <input className={fieldStyle} type="url" pattern="https?://.+" required spellCheck={false}
                    value={asrDraft.cloudBaseUrl ?? ""} onChange={(event) => patchAsr({ cloudBaseUrl: event.target.value })} />
                </label>
                <label className="grid gap-1">
                  云端识别服务密钥（API Key）
                  <input className={fieldStyle} type="password" autoComplete="off" required
                    value={asrDraft.cloudApiKey ?? ""} onChange={(event) => patchAsr({ cloudApiKey: event.target.value })} />
                </label>
              </>}
              <DetectModels state={asrModels} />
              <div className="space-y-2 sm:col-span-2">
                <ProviderModelField label="云端识别模型" placeholder="gpt-4o-mini-transcribe / whisper-large-v3-turbo / FunAudioLLM/SenseVoiceSmall"
                  value={asrDraft.cloudModel ?? ""} state={asrModels} onChange={(cloudModel) => patchAsr({ cloudModel })} />
                <button type="button" className={`${fieldStyle} bg-white text-teal-800 disabled:opacity-40`}
                  disabled={asrDraft.cloudModel === bailianAsrModel} onClick={() => patchAsr({ cloudModel: bailianAsrModel })}>
                  快捷填入百炼 {bailianAsrModel}
                </button>
              </div>
              <p className="text-slate-600 sm:col-span-2">
                标准 OpenAI 兼容接口使用 <code>/audio/transcriptions</code>，推荐 Groq、硅基流动或 OpenAI。
                阿里云百炼（<code>*.aliyuncs.com</code>）已自动适配原生同步识别接口，推荐使用 <code>{bailianAsrModel}</code>。
              </p>
            </>}
          </fieldset>}
          <fieldset className="grid gap-2" disabled={!config || saving}>
            <legend className="font-medium mb-1">启动语音</legend>
            <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
              <input type="checkbox" checked={ttsDraft?.preloadOnStartup ?? false} onChange={(event) => patchTts({ preloadOnStartup: event.target.checked })} />
              启动时预加载语音模型
            </label>
            <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
              <input type="checkbox" checked={ttsDraft?.startupGreeting ?? false} onChange={(event) => patchTts({ startupGreeting: event.target.checked })} />
              启动时播放开场问候
            </label>
          </fieldset>
          <details className="rounded-lg border border-slate-200 p-3">
            <summary className="cursor-pointer truncate font-medium">
              麦克风保活 · {micModes[micStatus?.effectiveMode ?? micMode].name} · 当前设备 {micStatus ? micStatus.deviceName ?? "未连接" : "读取中…"}
            </summary>
            <p className="my-2 text-slate-600">Windows 麦克风通道（WASAPI）负责采集声音。保活可以缩短下一次录音的等待时间。</p>
            <fieldset className="space-y-2" disabled={!config || saving}>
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
            <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
              <input type="checkbox" checked={autoDowngrade} onChange={(event) => setAutoDowngrade(event.target.checked)} />
              检测到蓝牙耳机时自动回退为仅录音时开麦
            </label>
          </fieldset>
          <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded bg-slate-50 p-2" aria-live="polite">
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
          </details>
          <button
            type="submit"
            className={voiceDirty ? `${primaryButton} ring-2 ring-amber-400` : primaryButton}
            disabled={!config || saving}
          >
            应用语音设置
          </button>
          <p role="status" className="text-slate-700">{voiceStatus}</p>
        </form>
      </section>

      {config && <ScreenPeekSettings initial={config.screenPeek} llm={config.llm} saving={saving}
        save={(screenPeek, report) => saveConfig({ ...config, screenPeek }, "screenPeek", report)} />}
      <section id="network" className="mb-6 scroll-mt-16 rounded-xl bg-white p-4 border border-slate-200">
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
      {/* Leave enough space for the last anchor to reach the sticky navigation. */}
      <div className="min-h-[calc(100dvh-5.5rem)] [&>#resources]:scroll-mt-16">
        <ResourceCenter resources={resources} dragging={dropDragging} dropBusy={dropBusy} dropReport={dropReport}
          onAssetDeleted={applyResourceConfig}
          aivis={config && <AivisSpeechResources directory={config.tts.aivis.engineDir}
            onDirectory={saveAivisDirectory} onDeleted={applyResourceConfig} />} />
      </div>
      </div>
      <div hidden={section !== "progress"}><StudyProgress active={section === "progress"} importRevision={importRevision} /></div>
      <div hidden={section !== "memory"}><MemorySettings active={section === "memory"} importRevision={importRevision} /></div>
      <div hidden={section !== "data"}><DataTools onImport={() => setImportRevision((value) => value + 1)} /></div>
      <div hidden={section !== "logs"}><RecentLogs active={section === "logs"} /></div>
    </main>
  );
}
