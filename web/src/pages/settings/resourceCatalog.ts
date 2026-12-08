import type {
  AppConfig_Serialize,
  AssetManifestItem,
  BubbleConfig_Serialize,
} from "../../bindings";

export type ResourceRouteKey =
  | "network"
  | "asr-reazon"
  | "asr-reazon-fp32"
  | "asr-whisper"
  | "asr-wake"
  | "tts-voicevox"
  | "tts-aivis"
  | "tts-cuda";

export type AssetUiMeta = {
  shortName: string;
  badge?: { label: string; tone: "primary" | "neutral" };
  summary: string;
  supportsLocalImport: boolean;
  importExtensions?: string[];
  importFilterName?: string;
  openDirSubdir: string | null;
  deleteWarning?: string;
};

export const VVM_FILE_TO_ASSET_ID: Record<string, string> = {
  "15.vvm": "voicevox-15-sayo",
  "0.vvm": "voicevox-0-zundamon",
  "11.vvm": "voicevox-11-nurserobo",
  "18.vvm": "voicevox-18-tsurugi",
  "24.vvm": "voicevox-24-mitama",
};

export const ASSET_META: Record<string, AssetUiMeta> = {
  "sherpa-onnx-win-x64": {
    shortName: "sherpa-onnx 识别运行库",
    badge: { label: "底座", tone: "primary" },
    summary: "本地识别和语音唤醒都要用到",
    supportsLocalImport: true,
    openDirSubdir: null,
    deleteWarning: "ReazonSpeech 和离线语音唤醒都依赖它，删除后这两项将不可用。",
  },
  "reazonspeech-ja-int8": {
    shortName: "ReazonSpeech 轻量 INT8",
    badge: { label: "推荐", tone: "primary" },
    summary: "默认推荐，体积小、响应快（约 190 MB）",
    supportsLocalImport: false,
    openDirSubdir: null,
  },
  "silero-vad": {
    shortName: "Silero VAD 人声分段",
    badge: { label: "推荐", tone: "primary" },
    summary: "用于 Reazon 按键语音输入的离线人声分段",
    supportsLocalImport: true,
    openDirSubdir: null,
  },
  "reazon-punct-ja": {
    shortName: "日语标点增强模型",
    badge: { label: "可选", tone: "neutral" },
    summary: "增强句中停顿自动补读点（约 44 MB），不装也能正常识别",
    supportsLocalImport: false,
    openDirSubdir: null,
  },
  "reazonspeech-ja-fp32": {
    shortName: "ReazonSpeech 全量 FP32",
    badge: { label: "进阶", tone: "neutral" },
    summary: "进阶可选，识别更稳，体积较大（约 650 MB）",
    supportsLocalImport: false,
    openDirSubdir: null,
  },
  "kws-ja-phoneme": {
    shortName: "日语假名唤醒模型",
    summary: "离线识别日语唤醒词",
    supportsLocalImport: false,
    openDirSubdir: null,
  },
  "kws-zh-pinyin": {
    shortName: "中文拼音唤醒模型",
    summary: "离线识别中文唤醒词",
    supportsLocalImport: true,
    openDirSubdir: null,
  },
  "whisper-ggml-small-q5_1": {
    shortName: "Whisper 轻量 small-q5_1",
    summary: "支持中日混说",
    supportsLocalImport: true,
    openDirSubdir: null,
  },
  "whisper-ggml-large-v3-turbo-q5_0": {
    shortName: "Whisper 全量 large-v3-turbo",
    badge: { label: "进阶", tone: "neutral" },
    summary: "识别更准，适合口音和混说",
    supportsLocalImport: true,
    openDirSubdir: null,
  },
  "open-jtalk-dict": {
    shortName: "Open JTalk 读音词典",
    badge: { label: "底座", tone: "primary" },
    summary: "VOICEVOX 读日语必需",
    supportsLocalImport: true,
    openDirSubdir: "assets",
    deleteWarning: "VOICEVOX 内置配音依赖此词典，删除后内置配音将不可用。",
  },
  "voicevox-15-sayo": {
    shortName: "小夜 / SAYO · 青山龍星",
    summary: "15.vvm 角色语音包",
    supportsLocalImport: true,
    openDirSubdir: "vvms",
  },
  "voicevox-0-zundamon": {
    shortName: "ずんだもん · 四国めたん · 春日部つむぎ · 雨晴はう",
    summary: "0.vvm 角色语音包",
    supportsLocalImport: true,
    openDirSubdir: "vvms",
  },
  "voicevox-11-nurserobo": {
    shortName: "ナースロボ＿タイプＴ",
    summary: "11.vvm 角色语音包",
    supportsLocalImport: true,
    openDirSubdir: "vvms",
  },
  "voicevox-18-tsurugi": {
    shortName: "中部つるぎ",
    summary: "18.vvm 角色语音包",
    supportsLocalImport: true,
    openDirSubdir: "vvms",
  },
  "voicevox-24-mitama": {
    shortName: "暁記ミタマ · 夜語トバリ",
    summary: "24.vvm 角色语音包",
    supportsLocalImport: true,
    openDirSubdir: "vvms",
  },
  "aivis-cuda128-pack": {
    shortName: "NVIDIA CUDA 12.8 加速包",
    badge: { label: "进阶", tone: "neutral" },
    summary: "需搭配 CUDA 版 AivisSpeech 引擎使用，无 N 卡可不装",
    supportsLocalImport: false,
    openDirSubdir: "assets",
  },
  "lindera-ipadic": {
    shortName: "轻量 IPADIC",
    badge: { label: "默认", tone: "primary" },
    summary: "口语读音稳、冷启动 16 ms、内存极低",
    supportsLocalImport: true,
    importExtensions: ["zip", "gz"],
    importFilterName: "IPADIC 词典压缩包",
    openDirSubdir: "assets",
    deleteWarning: "删除后，若未安装其他词典，气泡与查词将暂不显示振假名。",
  },
  "sudachidict-core": {
    shortName: "现代 SudachiDict Core",
    summary: "新词、复合词覆盖更全",
    supportsLocalImport: true,
    importExtensions: ["zip"],
    importFilterName: "SudachiDict 压缩包",
    openDirSubdir: "assets",
    deleteWarning: "删除后若当前选中 SudachiDict，会自动回退至已安装的 IPADIC。",
  },
};

export const ANCHOR_ANCESTORS: Record<string, readonly ResourceRouteKey[]> = {
  network: ["network"],
  "sherpa-onnx-win-x64": ["asr-reazon"],
  "reazonspeech-ja-int8": ["asr-reazon"],
  "silero-vad": ["asr-reazon"],
  "reazon-punct-ja": ["asr-reazon"],
  "reazonspeech-ja-fp32": ["asr-reazon", "asr-reazon-fp32"],
  "whisper-ggml-small-q5_1": ["asr-whisper"],
  "whisper-ggml-large-v3-turbo-q5_0": ["asr-whisper"],
  "kws-ja-phoneme": ["asr-wake"],
  "kws-zh-pinyin": ["asr-wake"],
  "open-jtalk-dict": ["tts-voicevox"],
  "voicevox-15-sayo": ["tts-voicevox"],
  "voicevox-0-zundamon": ["tts-voicevox"],
  "voicevox-11-nurserobo": ["tts-voicevox"],
  "voicevox-18-tsurugi": ["tts-voicevox"],
  "voicevox-24-mitama": ["tts-voicevox"],
  "aivis-resources": ["tts-aivis"],
  "aivis-cuda128-pack": ["tts-aivis", "tts-cuda"],
};

export function resolveWhisperAssetId(modelId?: string | null): string | null {
  const normalized = (modelId ?? "").trim().replace(/^whisper-/, "").replace(/\.bin$/i, "");
  if (normalized === "ggml-small-q5_1") return "whisper-ggml-small-q5_1";
  if (normalized === "ggml-large-v3-turbo-q5_0") return "whisper-ggml-large-v3-turbo-q5_0";
  return null;
}

export function resolveVoicevoxAssetId(vvmFile?: string | null): string | null {
  const name = (vvmFile ?? "").trim();
  return VVM_FILE_TO_ASSET_ID[name] ?? null;
}

export function formatApproxSize(bytes: number | null | undefined): string {
  const value = bytes ?? 0;
  if (value <= 0) return "未知大小";
  if (value >= 1_000_000_000) return `约 ${(value / 1_000_000_000).toFixed(2)} GB`;
  if (value >= 10_000_000) return `约 ${Math.round(value / 1_000_000)} MB`;
  return `约 ${(value / 1_000_000).toFixed(1)} MB`;
}

export function formatMiddleEllipsis(path: string, maxLen = 54): string {
  if (path.length <= maxLen) return path;
  const head = Math.max(12, Math.floor(maxLen * 0.35));
  const tail = Math.max(16, maxLen - head - 1);
  return `${path.slice(0, head)}…${path.slice(-tail)}`;
}

export function isNetworkErrorMessage(message?: string): boolean {
  if (!message) return false;
  return /超时|timeout|连接|connect|dns|tls|ssl|network|http\s*5\d\d|http\s*40[348]|proxy|代理|github/i.test(message);
}

export function summarizeDownloadError(raw: string): string {
  if (/timeout|超时/i.test(raw)) return "下载失败：连接超时";
  if (/dns|resolve|connect|连接|tls|ssl/i.test(raw)) return "下载失败：无法连接下载源";
  if (/sha-?256|校验|checksum|mismatch/i.test(raw)) return "下载失败：文件校验不匹配";
  if (/http\s*(\d{3})/i.test(raw)) {
    const code = /http\s*(\d{3})/i.exec(raw)?.[1];
    return `下载失败：HTTP ${code}`;
  }
  return raw.length > 48 ? `${raw.slice(0, 48)}…` : raw;
}

export function backgroundUsageLabels(bubble: BubbleConfig_Serialize | undefined, imageId: string): string[] {
  if (!bubble) return [];
  if (bubble.shareBackgroundImage) {
    return bubble.sharedBackground.imageId === imageId ? ["共用背景"] : [];
  }
  const labels: string[] = [];
  if (bubble.chatBackground.imageId === imageId) labels.push("对话气泡");
  if (bubble.vocabBackground.imageId === imageId) labels.push("单词卡");
  if (bubble.patternBackground.imageId === imageId) labels.push("句型卡");
  return labels;
}

export type ChecklistItem = {
  id: string;
  anchorId: string;
  label: string;
  installed: boolean;
  recommended?: boolean;
  autoDownloadable: boolean;
  requiresTerms?: boolean;
  sizeBytes: number;
  note?: string;
};

export type ChecklistGroup = {
  key: string;
  title: string;
  cloudNote?: string;
  items: ChecklistItem[];
};

export function computeReadinessChecklist(
  config: AppConfig_Serialize | undefined,
  assets: readonly AssetManifestItem[],
): {
  groups: ChecklistGroup[];
  missingAuto: ChecklistItem[];
  missingManual: ChecklistItem[];
  allCloudVoice: boolean;
  totalMissingCount: number;
} {
  const byId = new Map(assets.map((item) => [item.id, item]));
  const makeAssetItem = (
    assetId: string,
    opts?: { recommended?: boolean; note?: string; autoDownloadable?: boolean },
  ): ChecklistItem | null => {
    const asset = byId.get(assetId);
    if (!asset) return null;
    const meta = ASSET_META[assetId];
    return {
      id: assetId,
      anchorId: assetId,
      label: meta?.shortName ?? asset.name,
      installed: asset.status === "installed",
      recommended: opts?.recommended,
      autoDownloadable: (opts?.autoDownloadable ?? true) && !asset.requiresTermsAccept && Boolean(asset.sha256 || asset.kind === "cudaPack"),
      requiresTerms: asset.requiresTermsAccept,
      sizeBytes: asset.sizeBytes ?? 0,
      note: opts?.note,
    };
  };

  const groups: ChecklistGroup[] = [];
  if (!config) {
    return { groups, missingAuto: [], missingManual: [], allCloudVoice: false, totalMissingCount: 0 };
  }

  // 1. ASR
  const asrItems: ChecklistItem[] = [];
  const addedAsr = new Set<string>();
  const pushAsr = (item: ChecklistItem | null) => {
    if (item && !addedAsr.has(item.id)) {
      addedAsr.add(item.id);
      asrItems.push(item);
    }
  };
  if (config.asr.providerMode === "reazonSpeechLocal") {
    pushAsr(makeAssetItem("sherpa-onnx-win-x64"));
    const reazonId = config.asr.reazonVariant === "fp32" ? "reazonspeech-ja-fp32" : "reazonspeech-ja-int8";
    pushAsr(makeAssetItem(reazonId));
    if (config.asr.reazonVadEnabled) {
      pushAsr(makeAssetItem("silero-vad", { recommended: true }));
    }
    groups.push({
      key: "asr",
      title: `语音识别 · 本地 ReazonSpeech ${config.asr.reazonVariant === "fp32" ? "全量" : "轻量"}`,
      items: asrItems,
    });
  } else if (config.asr.providerMode === "localWhisper") {
    const whisperId = resolveWhisperAssetId(config.asr.modelId);
    if (whisperId) {
      pushAsr(makeAssetItem(whisperId));
    } else {
      const anyWhisper = assets.some((a) => a.kind === "whisperModel" && a.status === "installed");
      pushAsr({
        id: "whisper-ggml-small-q5_1",
        anchorId: "whisper-ggml-small-q5_1",
        label: "Whisper 离线模型",
        installed: anyWhisper,
        autoDownloadable: true,
        sizeBytes: byId.get("whisper-ggml-small-q5_1")?.sizeBytes ?? 0,
      });
    }
    groups.push({ key: "asr", title: "语音识别 · 本地 Whisper", items: asrItems });
  } else {
    groups.push({ key: "asr", title: "语音识别", cloudNote: "云端，无需下载", items: [] });
  }

  // Wake word
  if (config.wakeWord.enabled) {
    const wakeItems: ChecklistItem[] = [];
    const sherpa = makeAssetItem("sherpa-onnx-win-x64");
    if (sherpa && !addedAsr.has(sherpa.id)) wakeItems.push(sherpa);
    if (config.wakeWord.jaEnabled) {
      const ja = makeAssetItem("kws-ja-phoneme");
      if (ja) wakeItems.push(ja);
    }
    if (config.wakeWord.zhEnabled) {
      const zh = makeAssetItem("kws-zh-pinyin");
      if (zh) wakeItems.push(zh);
    }
    if (wakeItems.length > 0) {
      groups.push({ key: "wake", title: "语音唤醒", items: wakeItems });
    }
  }

  // 2. TTS
  if (config.tts.mode === "voicevoxBuiltin") {
    const ttsItems: ChecklistItem[] = [];
    const openJtalk = makeAssetItem("open-jtalk-dict");
    if (openJtalk) ttsItems.push(openJtalk);
    const vvmId = resolveVoicevoxAssetId(config.tts.vvmFile);
    if (vvmId) {
      const pack = makeAssetItem(vvmId, { autoDownloadable: false });
      if (pack) ttsItems.push(pack);
    } else {
      const anyPack = assets.some((a) => a.kind === "voicevoxVvm" && a.status === "installed");
      ttsItems.push({
        id: "voicevox-any",
        anchorId: "voicevox-15-sayo",
        label: "至少 1 个角色语音包",
        installed: anyPack,
        autoDownloadable: false,
        sizeBytes: 0,
      });
    }
    groups.push({ key: "tts", title: "本地配音 · VOICEVOX", items: ttsItems });
  } else if (config.tts.mode === "externalHttp") {
    const aivisUrl = `http://127.0.0.1:${config.tts.aivis.port}`;
    const ext = (config.tts.externalUrl ?? "").trim().replace(/\/$/, "").replace("://localhost:", "://127.0.0.1:");
    const isAivis = Boolean(config.tts.aivis.engineDir?.trim()) || ext === aivisUrl || config.onboarding.selectedProfile === "heavy";
    if (isAivis) {
      groups.push({
        key: "tts",
        title: "本地配音 · AivisSpeech",
        items: [{
          id: "aivis-engine",
          anchorId: "aivis-resources",
          label: "AivisSpeech 便携引擎",
          installed: Boolean(config.tts.aivis.engineDir?.trim()),
          autoDownloadable: false,
          sizeBytes: 0,
        }],
      });
    } else {
      groups.push({
        key: "tts",
        title: "配音 · 外部 HTTP 服务",
        cloudNote: "外部自建服务，无需在此下载",
        items: [],
      });
    }
  } else {
    groups.push({ key: "tts", title: "配音", cloudNote: "云端，无需下载", items: [] });
  }

  // 3. Dictionary
  const dictEngine = config.petUi.jpDictionaryEngine ?? "ipadic";
  const dictId = dictEngine === "sudachiCore" ? "sudachidict-core" : "lindera-ipadic";
  const ipadicInstalled = byId.get("lindera-ipadic")?.status === "installed";
  const dictItem = makeAssetItem(dictId, {
    note: dictEngine === "sudachiCore" && byId.get("sudachidict-core")?.status !== "installed" && ipadicInstalled
      ? "暂时使用 IPADIC"
      : undefined,
  });
  groups.push({
    key: "dict",
    title: `注音词典 · ${dictEngine === "sudachiCore" ? "SudachiDict" : "IPADIC"}`,
    items: dictItem ? [dictItem] : [],
  });

  const allItems = groups.flatMap((g) => g.items);
  const missing = allItems.filter((item) => !item.installed);
  const missingAuto = missing.filter((item) => item.autoDownloadable);
  const missingManual = missing.filter((item) => !item.autoDownloadable);
  const allCloudVoice = config.asr.providerMode === "cloudAi" && config.tts.mode === "cloudAi" && !config.wakeWord.enabled;
  return {
    groups,
    missingAuto,
    missingManual,
    allCloudVoice,
    totalMissingCount: missing.length,
  };
}
