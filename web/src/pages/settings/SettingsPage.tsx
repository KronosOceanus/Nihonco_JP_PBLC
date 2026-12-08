import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef, useState, type FormEvent, type MouseEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
import type { AvatarFrameRates } from "../../avatar/controller";
import {
  commands,
  type AppConfig_Serialize,
  type AppHealth_Serialize,
  type AsrConfig_Serialize,
  type DroppedImportReport_Serialize,
  type LlmConfig,
  type MicKeepAliveMode,
  type MicStatusDto,
  type OnboardingProfile,
  type TtsConfig_Serialize,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { AivisSpeechResources, aivisModelDropId, isAivmxPath } from "./AivisSpeechPanel";
import { AsrSettingsFields, MicKeepAliveFields, type ReazonVariant, type WhisperVariant } from "./AsrSettingsFields";
import { DataTools, RecentLogs } from "./DataTools";
import { LlmSettingsPanel, type LlmDraft } from "./LlmSettingsPanel";
import { MemorySettings } from "./MemorySettings";
import { buildOnboardingVoicePatch, shouldAutoOpenOnboarding, type OnboardingAsrChoice } from "./onboardingModel";
import { OnboardingWizard } from "./OnboardingWizard";
import { fieldStyle, primaryButton } from "./PathPicker";
import { useProviderModels } from "./ProviderModels";
import { CharacterSettingsPanel } from "./CharacterSettingsPanel";
import { PetUiSettings } from "./PetUiSettings";
import { ResourceCenter } from "./ResourceCenter";
import { ScreenPeekSettings } from "./ScreenPeekSettings";
import { SettingsSidebar } from "./SettingsSidebar";
import { ShortcutSettings } from "./ShortcutSettings";
import { StickySaveBar } from "./StickySaveBar";
import { StudyProgress } from "./StudyProgress";
import { normalizedCloudVoice, refreshVoiceDraft } from "./cloudVoiceSettings";
import { TtsSettingsFields } from "./TtsSettingsFields";
import { useVoiceAssets } from "./VoiceAssets";
import {
  PageHeader, SettingsNavProvider, SubTabs, resourceTargetForMessage, revealTarget, settingsPages,
  type SettingsNavigate, type SettingsPageId,
} from "./settingsNav";

const live2dFpsOptions = [30, 60, 90, 120, 144, 165, 240, 0];

import { VoiceCommandsSettings } from "./VoiceCommandsSettings";
import { WakeWordSettings } from "./WakeWordSettings";
import { VoiceSessionSettings } from "./VoiceSessionSettings";

const subtabOptions = {
  voice: [{ id: "tts", label: "配音合成（TTS）" }, { id: "asr", label: "语音识别与麦克风" }, { id: "handsfree", label: "自由对话与口令" }],
  learning: [{ id: "progress", label: "学习进度" }, { id: "memory", label: "长期记忆" }],
  data: [{ id: "tools", label: "导入与维护" }, { id: "logs", label: "最近日志" }],
} as const;
type SubtabGroup = keyof typeof subtabOptions;
type Subtabs = { [Group in SubtabGroup]: typeof subtabOptions[Group][number]["id"] };
const subtabKey = <Group extends SubtabGroup>(group: Group, tab: Subtabs[Group]) => `${group}:${tab}`;

function usesLlmForAsr(asr: AsrConfig_Serialize) {
  return asr.cloudReuseLlm ?? !(asr.cloudBaseUrl?.trim() || asr.cloudApiKey?.trim());
}

function redactLlmDetails(message: string, config: LlmConfig): string {
  for (const secret of [config.baseUrl, config.apiKey]) {
    if (secret) message = message.replaceAll(secret, "••••");
  }
  return message;
}

function SettingsSection({ id, page, children }: { id: SettingsPageId; page: SettingsPageId; children: ReactNode }) {
  const meta = settingsPages.find((item) => item.id === id)!;
  return <div data-settings-page={id} hidden={page !== id}>
    <PageHeader title={meta.title} description={meta.description} />
    <div className="space-y-5">{children}</div>
  </div>;
}

export function SettingsPage() {
  const [config, setConfig] = useState<AppConfig_Serialize | null>(null);
  const [health, setHealth] = useState<AppHealth_Serialize>();
  const [healthError, setHealthError] = useState("");
  const [preparationNeeded, setPreparationNeeded] = useState(false);
  const [onboardingOpen, setOnboardingOpen] = useState<boolean | null>(null);
  const [onboardingStatus, setOnboardingStatus] = useState("");
  const [llmVerified, setLlmVerified] = useState(false);
  const healthRevision = useRef(0);
  const apiKeyInput = useRef<HTMLInputElement>(null);
  const [status, setStatus] = useState("");
  const [frameRates, setFrameRates] = useState<AvatarFrameRates>();
  const [savedFrameRates, setSavedFrameRates] = useState<AvatarFrameRates>();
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
  const reuseAsrLlm = asrDraft ? usesLlmForAsr(asrDraft) : true;
  const [ttsDraft, setTtsDraft] = useState<TtsConfig_Serialize>();
  const voiceBaseline = useRef<AppConfig_Serialize | null>(null);
  useEffect(() => {
    if (!config) return;
    const previous = voiceBaseline.current;
    voiceBaseline.current = config;
    if (previous?.activeCharacterId !== config.activeCharacterId) {
      setTtsDraft(config.tts);
    } else if (previous.tts !== config.tts) {
      setTtsDraft((draft) => draft ? refreshVoiceDraft(previous.tts, config.tts, draft) : config.tts);
    }
  }, [config]);
  const [httpProxy, setHttpProxy] = useState("");
  const [githubProxyPrefix, setGithubProxyPrefix] = useState("");
  const [llmDraft, setLlmDraft] = useState<LlmDraft>({ baseUrl: "", apiKey: "", model: "", temperature: "", timeoutSecs: "", reasoningEffort: "auto" });
  const [showApiKey, setShowApiKey] = useState(false);
  const [llmStatus, setLlmStatus] = useState<{ text: string; failed?: boolean }>({ text: "" });
  const [page, setPage] = useState<SettingsPageId>("llm");
  const [subtabs, setSubtabs] = useState<Subtabs>({ voice: "tts", learning: "progress", data: "tools" });
  const [pendingTarget, setPendingTarget] = useState<{ id: string; focus?: HTMLElement | null }>();
  const scrollContainer = useRef<HTMLElement>(null);
  const invalidRevealed = useRef(false);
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
  const asrModels = useProviderModels("asr", (reuseAsrLlm ? undefined : asrDraft?.cloudBaseUrl?.trim()) || config?.llm.baseUrl || "",
    reuseAsrLlm ? "" : asrDraft?.cloudApiKey ?? "", config?.llm.timeoutSecs ?? 30,
    !reuseAsrLlm && asrDraft?.cloudBaseUrl?.trim() ? (cloudBaseUrl) => patchAsr({ cloudBaseUrl }) : undefined, config?.llm);

  const refreshHealth = useCallback(async () => {
    const revision = ++healthRevision.current;
    try {
      const result = await commands.getAppHealth();
      if (healthRevision.current !== revision) return;
      setHealth(result);
      setHealthError("");
      if (!result.llmConfigured || result.asr.kind === "mock" || result.ttsEngineId === "mock-tts" || result.ttsEngineId === "cloud-tts-unavailable") {
        setPreparationNeeded(true);
      }
    } catch (failure) {
      if (healthRevision.current === revision) setHealthError(errorMessage(failure));
    }
  }, []);

  const resources = useVoiceAssets(refreshHealth);
  const { assets, assetsScanned } = resources;
  useEffect(() => {
    if (config && assetsScanned) {
      setOnboardingOpen((open) => open ?? shouldAutoOpenOnboarding({ config, assets, assetsScanned }));
    }
  }, [config, assets, assetsScanned]);
  const refreshResources = useRef(resources.refresh);
  useEffect(() => { refreshResources.current = resources.refresh; }, [resources.refresh]);

  /** Reveals the page and sub-tab that own a sub-tab panel element. */
  const selectSubtabFor = useCallback((element: Element) => {
    const key = element.closest<HTMLElement>("[data-subtab]")?.dataset.subtab;
    if (!key) return;
    const [group, tab] = key.split(":") as [SubtabGroup, string];
    setSubtabs((current) => current[group] === tab ? current : { ...current, [group]: tab });
  }, []);

  // Every page stays mounted (only `hidden`), so cross-page jumps can resolve targets before switching.
  const navigate = useCallback<SettingsNavigate>((targetId, options) => {
    window.dispatchEvent(new CustomEvent("nihonco-reveal-resource", { detail: targetId }));
    const element = document.getElementById(targetId);
    if (!element) return;
    const owner = element.closest<HTMLElement>("[data-settings-page]")?.dataset.settingsPage as SettingsPageId | undefined;
    if (owner) setPage(owner === "avatar" ? "persona" : owner);
    selectSubtabFor(element);
    setPendingTarget({ id: targetId, focus: options?.focus });
  }, [selectSubtabFor]);

  useEffect(() => {
    if (!pendingTarget) return;
    // Wait for the newly revealed page to be laid out before scrolling.
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => {
        const element = document.getElementById(pendingTarget.id);
        if (element) revealTarget(element, pendingTarget.focus);
      });
    });
    return () => cancelAnimationFrame(frame);
  }, [pendingTarget]);

  function selectPage(next: SettingsPageId) {
    setPendingTarget(undefined);
    if (next !== page) scrollContainer.current?.scrollTo({ top: 0 });
    setPage(next);
  }

  function openOnboarding() {
    if (!config) return;
    setOnboardingStatus("");
    setOnboardingOpen(true);
    setPage("llm");
    setPendingTarget({ id: "onboarding" });
  }

  function selectSubtab<Group extends SubtabGroup>(group: Group, tab: Subtabs[Group]) {
    setSubtabs((current) => ({ ...current, [group]: tab }));
  }

  function followSectionLink(event: MouseEvent<HTMLAnchorElement>) {
    event.preventDefault();
    navigate(event.currentTarget.hash.slice(1));
  }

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
      if (active) {
        setFrameRates(rates);
        setSavedFrameRates(rates);
      }
    }).catch((failure) => {
      if (active) setFrameRateStatus(errorMessage(failure));
    });

    const sectionListener = listen<string>("settings-section-requested", ({ payload }) => {
      if (!active || (payload !== "llm" && payload !== "resources")) return;
      navigate(payload, payload === "llm" ? { focus: apiKeyInput.current } : undefined);
    });
    const uiListener = listen("pet-ui-config-updated", () => {
      void commands.getConfig().then((latest) => {
        if (active) setConfig((current) => current && ({ ...current, petUi: latest.petUi, companionMode: latest.companionMode }));
      }).catch((failure) => { if (active) setStatus(errorMessage(failure)); });
    });
    const characterListener = listen("pet-config-updated", () => {
      void commands.getConfig().then((latest) => { if (active) setConfig(latest); })
        .catch((failure) => { if (active) setStatus(errorMessage(failure)); });
    });
    void characterListener.catch((failure) => { if (active) setStatus(errorMessage(failure)); });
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
      void characterListener.then((unlisten) => unlisten(), () => undefined);
      clearInterval(timer);
      window.removeEventListener("focus", refreshMicStatus);
    };
  }, [refreshHealth, refreshMicStatus, navigate]);

  const importDroppedRef = useRef<(paths: string[], installBundledCore: boolean) => Promise<void>>(async () => undefined);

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

    async function importDropped(paths: string[], installBundledCore: boolean) {
      if (importing) return;
      importing = true;
      setDropBusy(true);
      setDropError("");
      try {
        const report = await commands.importDroppedResources(paths, installBundledCore);
        if (!active) return;
        setDropReport(report);
        await Promise.all([
          report.updatedLive2d && refreshAvatar(),
          // The resource refresh also refreshes engine health.
          report.items.some(item => item.ok && (item.kind === "whisperModel" || item.kind === "voicevoxVvm")) && refreshResources.current(),
        ]);
      } catch (failure) {
        if (active) setDropError(`拖拽导入失败 · ${errorMessage(failure)}`);
      } finally {
        importing = false;
        if (active) setDropBusy(false);
      }
    }
    importDroppedRef.current = importDropped;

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
            if (paths.length) {
              const { x, y } = payload.position;
              const element = document.elementFromPoint(x / window.devicePixelRatio, y / window.devicePixelRatio);
              void importDropped(paths, Boolean(element?.closest("[data-install-cubism-core]")));
            }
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
    scope: "tts" | "wakeWord" | "voiceCommands" | "voiceSession" | "voice" | "onboarding" | "onboardingVoice" | "network" | "screenPeek" | "companionMode" | "memory" | "persona",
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
      const voiceChanged = scope === "voice" || scope === "onboardingVoice";
      if (voiceChanged) void refreshMicStatus();
      if (voiceChanged || scope === "tts") void refreshHealth();
      setSaving(false);
    }
  }

  function syncVoiceDrafts(saved: AppConfig_Serialize) {
    setTtsDraft(saved.tts);
    setAsrDraft(saved.asr);
  }

  async function applyOnboarding(profile: OnboardingProfile, asrChoice?: OnboardingAsrChoice): Promise<boolean> {
    if (!config || saving) return false;
    const saved = await saveConfig({
      ...config,
      ...buildOnboardingVoicePatch(config, profile, asrChoice),
      onboarding: { status: "pending", selectedProfile: profile },
    }, "onboardingVoice", setOnboardingStatus);
    if (saved) syncVoiceDrafts(saved);
    return Boolean(saved);
  }

  async function finishOnboarding(status: "completed" | "skipped") {
    if (!config || saving) return;
    const saved = await saveConfig({
      ...config, onboarding: { ...config.onboarding, status },
    }, "onboarding", setOnboardingStatus);
    if (saved) setOnboardingOpen(false);
  }

  async function saveFrameRates(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!frameRates || saving) return;
    setSaving(true);
    setFrameRateStatus("");
    try {
      const saved = await commands.saveAvatarFrameRates(...frameRates);
      setFrameRates(saved);
      setSavedFrameRates(saved);
      setFrameRateStatus("已保存并应用");
    } catch (failure) {
      setFrameRateStatus(errorMessage(failure));
    } finally {
      setSaving(false);
    }
  }

  async function chooseReazon({ variant, id }: ReazonVariant) {
    if (!config || saving) return;
    if (!resources.assets.some((asset) => asset.id === id && asset.status === "installed")) {
      navigate(document.getElementById(id) ? id : "resources");
      return;
    }

    const saved = await saveConfig({
      ...config,
      asr: { ...config.asr, providerMode: "reazonSpeechLocal", language: "ja", reazonVariant: variant },
    }, "voice", setVoiceStatus);
    if (saved) patchAsr({ reazonVariant: saved.asr.reazonVariant });
  }

  async function chooseWhisper({ modelId, id }: WhisperVariant) {
    if (!config || saving) return;
    if (!resources.assets.some((asset) => asset.id === id && asset.status === "installed")) {
      navigate(document.getElementById(id) ? id : "resources");
      return;
    }

    const saved = await saveConfig({
      ...config,
      asr: { ...config.asr, providerMode: "localWhisper", modelId },
    }, "voice", setVoiceStatus);
    if (saved) patchAsr({ modelId: saved.asr.modelId });
  }

  async function saveVoice(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!config || !ttsDraft || !asrDraft || saving) return;
    const seconds = micMode === "timed" ? Number(releaseSeconds) : config.mic.releaseAfterSecs;
    if (!Number.isInteger(seconds) || seconds < 5 || seconds > 3600) {
      setVoiceStatus("请输入 5–3600 之间的整数秒数");
      return;
    }
    const saved = await saveConfig({
      ...config,
      asr: asrDraft,
      tts: {
        ...ttsDraft,
        externalUrl: ttsDraft.mode === "externalHttp" ? ttsDraft.externalUrl?.trim() || null : config.tts.externalUrl,
        ...normalizedCloudVoice(ttsDraft),
        cloudInactiveVoice: ttsDraft.cloudInactiveVoice && normalizedCloudVoice(ttsDraft.cloudInactiveVoice),
      },
      mic: { mode: micMode, releaseAfterSecs: seconds, autoDowngradeBluetooth: autoDowngrade },
    }, "voice", setVoiceStatus);
    if (saved) {
      syncVoiceDrafts(saved);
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

  async function applyAivisVoice(patch: Pick<TtsConfig_Serialize, "mode" | "externalUrl" | "speakerId">) {
    setSaving(true);
    setVoiceStatus("");
    setVoicePackStatus("");
    try {
      const latest = await commands.getConfig();
      const saved = await commands.updateConfig({ ...latest, tts: { ...latest.tts, ...patch } }, "aivisVoice");
      const selection = { mode: saved.tts.mode, externalUrl: saved.tts.externalUrl, speakerId: saved.tts.speakerId };
      setConfig((current) => current ? { ...current, tts: { ...current.tts, ...selection } } : saved);
      setTtsDraft((draft) => draft && { ...draft, ...selection });
    } finally {
      void refreshHealth();
      setSaving(false);
    }
  }

  function applyResourceConfig(saved: AppConfig_Serialize) {
    setConfig(saved);
    const changedReazon = config?.asr.reazonVariant !== saved.asr.reazonVariant;
    const changedWhisper = config?.asr.modelId !== saved.asr.modelId;
    if (changedReazon || changedWhisper) {
      setAsrDraft((draft) => draft && {
        ...draft,
        reazonVariant: changedReazon ? saved.asr.reazonVariant : draft.reazonVariant,
        modelId: changedWhisper ? saved.asr.modelId : draft.modelId,
      });
    }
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
    autoDowngrade !== config.mic.autoDowngradeBluetooth
  );
  const voiceReady = !!health && health.asr.kind !== "mock" && health.ttsEngineId !== "mock-tts"
    && health.ttsEngineId !== "cloud-tts-unavailable";
  const llmReady = !!health?.llmConfigured && llmVerified;
  const avatarReady = !!config && (config.avatar.mode === "sprite" ||
    (!!config.avatar.cubismCorePath && !!config.avatar.live2dModelPath));

  const preparationItems = [
    { done: voiceReady, href: "#resources", label: "模型 / 声线就绪" },
    { done: llmReady, href: "#llm", label: "填写对话模型密钥并测试连接" },
    { done: avatarReady, href: "#avatar", label: "选配 Live2D 形象，默认立绘可直接开聊" },
  ];
  const showPreparation = !onboardingOpen && preparationNeeded && !(voiceReady && llmReady && avatarReady);
  const preparationDone = preparationItems.filter(({ done }) => done).length;

  const darkMode = config?.petUi.darkMode ?? false;
  useEffect(() => {
    document.documentElement.classList.toggle("settings-dark", darkMode);
    return () => { document.documentElement.classList.remove("settings-dark"); };
  }, [darkMode]);

  async function toggleDarkMode() {
    if (!config || saving) return;
    setSaving(true);
    try {
      const saved = await commands.patchPetUi({ darkMode: !darkMode }, null);
      setConfig(saved);
    } catch (failure) {
      setStatus(errorMessage(failure));
    } finally {
      setSaving(false);
    }
  }

  function hideSettings() {
    setHideRevision((revision) => revision + 1);
    void commands.hideSettingsWindow().catch((failure) => setStatus(errorMessage(failure)));
  }

  /** Hidden sub-tabs and closed <details> cannot receive focus, so reveal the first invalid field before the browser reports it. */
  function revealInvalidField(event: FormEvent<HTMLFormElement>) {
    if (invalidRevealed.current) return;
    invalidRevealed.current = true;
    setTimeout(() => { invalidRevealed.current = false; });
    const field = event.target as HTMLElement;
    flushSync(() => selectSubtabFor(field));
    for (let details = field.closest("details"); details; details = details.parentElement?.closest("details") ?? null) {
      details.open = true;
    }
  }

  const frameRatesDirty = Boolean(
    frameRates && savedFrameRates && (frameRates[0] !== savedFrameRates[0] || frameRates[1] !== savedFrameRates[1]),
  );

  return (
    <SettingsNavProvider value={navigate}>
      <div className={`flex h-full w-full flex-col bg-[#f7f5f1] text-slate-900 md:flex-row ${darkMode ? "settings-dark" : ""}`}>
        {(dropDragging || dropBusy) && (
          <p role="status" className="pointer-events-none fixed inset-x-6 top-3 z-30 rounded-lg bg-teal-800 px-3 py-2 text-center text-sm font-medium text-white shadow-lg">
            {dropBusy ? "正在导入拖入的资源，请稍候…" : "松开鼠标即可自动识别并导入资源"}
          </p>
        )}
        <SettingsSidebar page={page} onSelect={selectPage} onHide={hideSettings}
          darkMode={darkMode} onToggleDarkMode={() => void toggleDarkMode()}
          badges={{
            llm: showPreparation && <span className="rounded-full bg-teal-100 px-1.5 text-[11px] font-medium text-teal-900">
              {preparationDone}/3<span className="sr-only"> 项准备已完成</span>
            </span>,
            voice: voiceDirty && <span className="inline-flex items-center">
              <span aria-hidden="true" className="size-2 rounded-full bg-amber-500" />
              <span className="sr-only">有未保存修改</span>
            </span>,
          }}
          summary={(showPreparation || voiceDirty || saving) && <div className="grid justify-items-start gap-1 text-xs">
            {showPreparation && <button type="button" className="text-left text-teal-900 underline-offset-2 hover:underline"
              onClick={() => navigate("preparation")}>新手准备 · 已完成 {preparationDone}/3</button>}
            {voiceDirty && <button type="button" className="text-left font-medium text-amber-900 underline-offset-2 hover:underline"
              onClick={() => selectPage("voice")}>语音设置有未保存修改</button>}
            {saving && <p className="text-slate-600">正在保存…</p>}
          </div>} />

        <main ref={scrollContainer} className="min-h-0 min-w-0 flex-1 overflow-auto">
          <div className="mx-auto max-w-3xl px-6 pt-6 pb-10">
            {status && <p role="alert" className="mb-4 text-sm text-red-800">{status}</p>}
            {dropError && <p role="alert" className="mb-4 text-sm text-red-800">{dropError}</p>}
            {healthError && <p role="status" className="mb-4 text-sm text-red-800">读取引擎状态失败 · {healthError}</p>}

            <SettingsSection id="llm" page={page}>
              {config && (onboardingOpen
                ? <OnboardingWizard config={config} resources={resources} saving={saving} status={onboardingStatus}
                  onApply={(profile, choice) => applyOnboarding(profile, choice)}
                  onFinish={(status) => void finishOnboarding(status)} onCollapse={() => setOnboardingOpen(false)}
                  onFillApiKey={() => navigate("llm", { focus: apiKeyInput.current })} />
                : <div className="rounded-xl border border-slate-200 bg-white px-4 py-2">
                  <button type="button" className="text-sm font-medium text-teal-900 underline underline-offset-2"
                    onClick={openOnboarding}>重新打开新手引导</button>
                </div>)}
              <LlmSettingsPanel draft={llmDraft} saved={config?.llm} setDraft={setLlmDraft} disabled={!config || saving} models={chatModels}
                apiKeyInput={apiKeyInput} showApiKey={showApiKey} setShowApiKey={setShowApiKey} status={llmStatus}
                onSubmit={(event) => void saveLlm(event)} />
              {showPreparation && (
                <section id="preparation" tabIndex={-1} aria-labelledby="preparation-heading"
                  className="scroll-mt-6 rounded-xl border border-teal-200 bg-teal-50 p-4 outline-none">
                  <h3 id="preparation-heading" className="mb-2 font-semibold">新手准备清单 · {preparationDone}/3</h3>
                  <ol className="space-y-2 text-sm">
                    {preparationItems.map(({ done, href, label }, index) => (
                      <li key={href} className="flex items-baseline gap-2">
                        <span aria-label={done ? "已完成" : "待完成"}>{done ? "✓" : "○"}</span>
                        <a href={href} className="text-teal-900 underline underline-offset-2"
                          onClick={followSectionLink}>{index + 1}. {label}</a>
                      </li>
                    ))}
                  </ol>
                </section>
              )}
            </SettingsSection>

            <SettingsSection id="voice" page={page}>
              <SubTabs label="语音设置分类" tabs={subtabOptions.voice} value={subtabs.voice}
                onChange={(tab) => selectSubtab("voice", tab)} />
              <div data-subtab={subtabKey("voice", "handsfree")} hidden={subtabs.voice !== "handsfree"}>
                {config && <VoiceSessionSettings config={config} busy={saving} onSave={async (voiceSession, report) => {
                  await saveConfig({ ...config, voiceSession }, "voiceSession", report);
                }} />}
                {config && <WakeWordSettings config={config.wakeWord} busy={saving} resources={() => navigate("resources-asr")}
                  save={async (wakeWord, report) => { await saveConfig({ ...config, wakeWord }, "wakeWord", report); }} />}
                {config && <VoiceCommandsSettings config={config} busy={saving} active={page === "voice" && subtabs.voice === "handsfree"} hideRevision={hideRevision}
                  onSave={(voiceCommands, report) => saveConfig({ ...config, voiceCommands }, "voiceCommands", report)} />}
              </div>
              <form hidden={subtabs.voice === "handsfree"} id="voice-settings" className="space-y-4 text-sm" onSubmit={(event) => void saveVoice(event)}
                onInvalidCapture={revealInvalidField}>
                <p className="rounded-lg border border-teal-200 bg-teal-50 px-3 py-2 text-xs text-teal-950">
                  配音与识别的修改会一并保存：编辑后请点击下方「应用语音设置」。启动 AivisSpeech 或点击已安装的 ReazonSpeech 版本会立即应用相应设置。
                </p>
                <div id="voice-tts" data-subtab={subtabKey("voice", "tts")} hidden={subtabs.voice !== "tts"}>
                  <div className="space-y-4">
                    <section aria-labelledby="tts-heading" className="rounded-xl border border-slate-200 bg-white p-4">
                      <h3 id="tts-heading" className="mb-3 font-semibold">配音合成（TTS）</h3>
                      <fieldset disabled={!config || saving} className="grid gap-3">
                        {ttsDraft && config && <TtsSettingsFields tts={ttsDraft} llm={config.llm} resources={resources}
                          onChange={patchTts} onApplyVoice={applyCurrentVoice} onApplyAivisVoice={applyAivisVoice}
                          packStatus={voicePackStatus} />}
                      </fieldset>
                    </section>
                    <fieldset className="grid gap-2 rounded-xl border border-slate-200 bg-white p-4" disabled={!config || saving}>
                      <legend className="px-1 font-medium">启动语音</legend>
                      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
                        <input type="checkbox" checked={ttsDraft?.preloadOnStartup ?? false} onChange={(event) => patchTts({ preloadOnStartup: event.target.checked })} />
                        启动时预加载语音模型
                      </label>
                      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
                        <input type="checkbox" checked={ttsDraft?.startupGreeting ?? false} onChange={(event) => patchTts({ startupGreeting: event.target.checked })} />
                        启动时播放开场问候
                      </label>
                    </fieldset>
                  </div>
                </div>
                <div id="voice-asr" data-subtab={subtabKey("voice", "asr")} hidden={subtabs.voice !== "asr"}>
                  <div className="space-y-4">
                    {asrDraft && <AsrSettingsFields asr={asrDraft} patch={patchAsr} config={config} health={health}
                      healthError={healthError} resources={resources} saving={saving} reuseLlm={reuseAsrLlm}
                      models={asrModels} onChooseReazon={(item) => void chooseReazon(item)}
                      onChooseWhisper={(item) => void chooseWhisper(item)} />}
                    <MicKeepAliveFields mode={micMode} setMode={setMicMode} releaseSeconds={releaseSeconds}
                      setReleaseSeconds={setReleaseSeconds} autoDowngrade={autoDowngrade} setAutoDowngrade={setAutoDowngrade}
                      status={micStatus} statusError={micStatusError} disabled={!config || saving} />
                  </div>
                </div>
                <div className={voiceDirty ? "sticky bottom-3 z-10" : undefined}>
                  <div className={`flex flex-wrap items-center justify-between gap-x-4 gap-y-2 rounded-xl border px-4 py-3 ${voiceDirty
                    ? "border-amber-300 bg-amber-50/95 shadow-lg backdrop-blur-sm"
                    : "border-slate-200 bg-white"}`}>
                    <div className="min-w-0">
                      <p aria-live="polite" className="font-medium text-amber-950">{voiceDirty && "有未保存的语音设置修改"}</p>
                      {!voiceDirty && <p className="text-slate-600">配音合成与语音识别的设置会一并应用。</p>}
                      <div className="flex flex-wrap items-center gap-2">
                        <p role="status" className="text-slate-700">{voiceStatus}</p>
                        {voiceStatus.includes("资源中心") && (
                          <button type="button" className="w-fit font-medium text-teal-800 underline"
                            onClick={() => navigate(resourceTargetForMessage(voiceStatus))}>前往资源中心</button>
                        )}
                      </div>
                    </div>
                    <button type="submit" className={voiceDirty ? `${primaryButton} ring-2 ring-amber-400` : primaryButton}
                      disabled={!config || saving}>
                      应用语音设置
                    </button>
                  </div>
                </div>
              </form>
            </SettingsSection>

            <SettingsSection id="persona" page={page}>
              {config ? <CharacterSettingsPanel config={config} saving={saving} setConfig={setConfig} setSaving={setSaving}
                dropDragging={dropDragging} dropReport={dropReport} avatarRefreshToken={avatarRefreshToken} />
                : <p role="status" className="text-sm text-slate-600">正在读取配置…</p>}
              <form className="space-y-3 rounded-xl border border-slate-200 bg-white p-5 text-sm" onSubmit={(event) => void saveFrameRates(event)}>
                <fieldset disabled={!frameRates || saving} className="space-y-2">
                  <legend className="mb-2 font-semibold">全局 Live2D 帧率</legend>
                  <div className="flex flex-wrap gap-3">
                    {(["活跃时帧率", "非活跃时帧率"] as const).map((label, index) => (
                      <label key={label} className="grid gap-1">{label}
                        <select className={fieldStyle} value={frameRates?.[index] ?? ""} onChange={(event) => {
                          if (!frameRates) return;
                          const fps = Number(event.target.value);
                          setFrameRates(index === 0 ? [fps, frameRates[1]] : [frameRates[0], fps]);
                        }}>
                          {!frameRates && <option value="">读取中…</option>}
                          {live2dFpsOptions.map((fps) => <option key={fps} value={fps}>{fps ? `${fps} FPS` : "跟随屏幕刷新率"}</option>)}
                        </select>
                      </label>
                    ))}
                  </div>
                  <p className="text-slate-600">FPS 与 Cubism Core 路径属于全局引擎设置，不随角色切换。</p>
                </fieldset>
                <StickySaveBar
                  dirty={frameRatesDirty}
                  saving={saving}
                  disabled={!frameRates || saving}
                  saveLabel="保存帧率"
                  inset="p5"
                  onDiscard={() => { if (savedFrameRates) setFrameRates(savedFrameRates); setFrameRateStatus(""); }}
                  status={frameRateStatus}
                />
              </form>
            </SettingsSection>

            <SettingsSection id="pet-ui" page={page}>
              <nav
                aria-label="外观与交互快捷导航"
                className="sticky top-0 z-20 -mx-1 flex flex-wrap items-center gap-1.5 rounded-xl border border-slate-200 bg-white/95 px-3 py-2 text-xs shadow-sm backdrop-blur-sm"
              >
                {([
                  ["pet-ui-companion", "陪伴模式"],
                  ["pet-ui-menu", "底部菜单"],
                  ["pet-ui-bubble", "对话框外观与交互"],
                  ["pet-ui-backgrounds", "自定义背景"],
                  ["pet-ui-reading-assist", "AI 振假名纠偏"],
                  ["shortcuts", "全局快捷键"],
                ] as const).map(([targetId, label]) => (
                  <button
                    key={targetId}
                    type="button"
                    className="inline-flex w-fit cursor-pointer items-center rounded-full border border-slate-200 bg-slate-50 px-2.5 py-1 font-medium text-slate-700 transition-colors hover:border-teal-300 hover:bg-teal-50 hover:text-teal-800 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-700"
                    onClick={() => {
                      const target = document.getElementById(targetId);
                      if (!target) return;
                      const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
                      target.scrollIntoView({ behavior: reduced ? "auto" : "smooth", block: "start" });
                    }}
                  >
                    {label}
                  </button>
                ))}
              </nav>
              {config && <PetUiSettings config={config} active={page === "pet-ui"} busy={saving} hideRevision={hideRevision} save={saveConfig} onConfig={setConfig} />}
              <ShortcutSettings config={config} busy={saving} onBusy={setSaving} onConfig={setConfig} />
            </SettingsSection>

            <SettingsSection id="screen-peek" page={page}>
              {config ? <ScreenPeekSettings initial={config.screenPeek} llm={config.llm} saving={saving}
                save={(screenPeek, report) => saveConfig({ ...config, screenPeek }, "screenPeek", report)} />
                : <p role="status" className="text-sm text-slate-600">正在读取配置…</p>}
            </SettingsSection>

            <SettingsSection id="resources" page={page}>
              <ResourceCenter
                config={config}
                resources={resources}
                dragging={dropDragging}
                dropBusy={dropBusy}
                dropReport={dropReport}
                httpProxy={httpProxy}
                setHttpProxy={setHttpProxy}
                githubProxyPrefix={githubProxyPrefix}
                setGithubProxyPrefix={setGithubProxyPrefix}
                onAssetDeleted={applyResourceConfig}
                onNetworkSaved={(updated) => setConfig(updated)}
                onImportPaths={(paths, installBundledCore) => importDroppedRef.current(paths, installBundledCore)}
                onClearDropReport={() => setDropReport(null)}
                onOpenOnboarding={openOnboarding}
                aivis={config && <AivisSpeechResources directory={config.tts.aivis.engineDir}
                  onDirectory={saveAivisDirectory} onDeleted={applyResourceConfig} />}
              />
            </SettingsSection>

            <SettingsSection id="learning" page={page}>
              <SubTabs label="学习与记忆分类" tabs={subtabOptions.learning} value={subtabs.learning}
                onChange={(tab) => selectSubtab("learning", tab)} />
              <div data-subtab={subtabKey("learning", "progress")} hidden={subtabs.learning !== "progress"}>
                <StudyProgress active={page === "learning" && subtabs.learning === "progress"} importRevision={importRevision} />
              </div>
              <div data-subtab={subtabKey("learning", "memory")} hidden={subtabs.learning !== "memory"}>
                <MemorySettings key={config?.activeCharacterId} active={page === "learning" && subtabs.learning === "memory"} importRevision={importRevision}
                  autoExtractMemory={config?.autoExtractMemory} configSaving={saving}
                  characterName={config?.characters.find((character) => character.id === config.activeCharacterId)?.persona.name ?? "默认角色"}
                  characterId={config?.activeCharacterId ?? "default"}
                  onAutoExtractChange={async (enabled, report) => {
                    if (!config || saving) return;
                    await saveConfig({ ...config, autoExtractMemory: enabled }, "memory", report);
                  }} />
              </div>
            </SettingsSection>

            <SettingsSection id="data" page={page}>
              <SubTabs label="数据与日志分类" tabs={subtabOptions.data} value={subtabs.data}
                onChange={(tab) => selectSubtab("data", tab)} />
              <div data-subtab={subtabKey("data", "tools")} hidden={subtabs.data !== "tools"}>
                <DataTools onImport={() => setImportRevision((value) => value + 1)} onOpenOnboarding={openOnboarding} />
              </div>
              <div data-subtab={subtabKey("data", "logs")} hidden={subtabs.data !== "logs"}>
                <RecentLogs active={page === "data" && subtabs.data === "logs"} />
              </div>
            </SettingsSection>
          </div>
        </main>
      </div>
    </SettingsNavProvider>
  );
}
