import type {
  AppConfig_Serialize, AssetManifestItem, OnboardingProfile,
} from "../../bindings";

export type LightAsrChoice = "reazonInt8" | "whisperSmall";
export type HeavyAsrChoice = "reazonFp32" | "whisperLargeTurbo";
export type OnboardingAsrChoice = LightAsrChoice | HeavyAsrChoice;

const reazonSupportAssets = ["sherpa-onnx-win-x64", "silero-vad"];
const lightweightAssets = ["voicevox-15-sayo", "open-jtalk-dict", "lindera-ipadic"];

export function getOnboardingAssetIds(profile: OnboardingProfile, asrChoice?: OnboardingAsrChoice): string[] {
  switch (profile) {
    case "cloud":
      return [];
    case "lightweight":
      return asrChoice === "whisperSmall"
        ? [...lightweightAssets, "whisper-ggml-small-q5_1"]
        : [...lightweightAssets, "reazonspeech-ja-int8", ...reazonSupportAssets];
    case "heavy":
      return asrChoice === "whisperLargeTurbo"
        ? ["lindera-ipadic", "whisper-ggml-large-v3-turbo-q5_0"]
        : ["lindera-ipadic", "reazonspeech-ja-fp32", ...reazonSupportAssets];
  }
}

export function getOnboardingAssets<T extends Pick<AssetManifestItem, "id" | "status">>(
  profile: OnboardingProfile, asrChoice: OnboardingAsrChoice | undefined, assets: readonly T[],
) {
  const byId = new Map(assets.map((asset) => [asset.id, asset]));
  const installed: T[] = [];
  const missing: T[] = [];
  for (const id of getOnboardingAssetIds(profile, asrChoice)) {
    const asset = byId.get(id);
    if (!asset) continue;
    (asset.status === "installed" ? installed : missing).push(asset);
  }
  return { installed, missing };
}

export function shouldAutoOpenOnboarding({ config, assets, assetsScanned }: {
  config: AppConfig_Serialize | null;
  assets: readonly Pick<AssetManifestItem, "kind" | "status">[];
  assetsScanned: boolean;
}) {
  if (!config || !assetsScanned || config.onboarding.status !== "pending") return false;
  if (config.onboarding.selectedProfile !== null) return true;
  if (config.llm.apiKey.trim() || config.tts.aivis.engineDir?.trim()) return false;
  return !assets.some(({ kind, status }) => status === "installed" &&
    (kind === "reazonSpeechModel" || kind === "whisperModel" || kind === "voicevoxVvm" || kind === "openJtalkDict"));
}

export function initialAppliedOnboarding(
  config: AppConfig_Serialize,
): { profile: OnboardingProfile; asrChoice?: OnboardingAsrChoice } | null {
  const profile = config.onboarding.selectedProfile;
  if (!profile) return null;
  if (profile === "cloud") {
    return config.tts.mode === "cloudAi" && config.asr.providerMode === "cloudAi" ? { profile } : null;
  }
  if (profile === "lightweight") {
    if (config.tts.mode !== "voicevoxBuiltin") return null;
    if (config.asr.providerMode === "localWhisper" && config.asr.modelId === "ggml-small-q5_1") {
      return { profile, asrChoice: "whisperSmall" };
    }
    if (config.asr.providerMode === "reazonSpeechLocal" && config.asr.reazonVariant === "int8") {
      return { profile, asrChoice: "reazonInt8" };
    }
    return null;
  }
  if (config.tts.mode !== "externalHttp" || config.tts.externalUrl !== `http://127.0.0.1:${config.tts.aivis.port}`) {
    return null;
  }
  if (config.asr.providerMode === "localWhisper" && config.asr.modelId === "ggml-large-v3-turbo-q5_0") {
    return { profile, asrChoice: "whisperLargeTurbo" };
  }
  if (config.asr.providerMode === "reazonSpeechLocal" && config.asr.reazonVariant === "fp32") {
    return { profile, asrChoice: "reazonFp32" };
  }
  return null;
}

export function onboardingSelectionMatchesApplied(
  profile: OnboardingProfile, asrChoice: OnboardingAsrChoice | undefined,
  applied: { profile: OnboardingProfile; asrChoice?: OnboardingAsrChoice } | null,
): boolean {
  return applied !== null && applied.profile === profile && applied.asrChoice === asrChoice;
}

export function buildOnboardingVoicePatch(
  currentConfig: AppConfig_Serialize, profile: OnboardingProfile, asrChoice?: OnboardingAsrChoice,
): Pick<AppConfig_Serialize, "tts" | "asr"> {
  const { tts, asr } = currentConfig;
  switch (profile) {
    case "cloud":
      return {
        tts: { ...tts, mode: "cloudAi" },
        asr: { ...asr, providerMode: "cloudAi", language: "auto" },
      };
    case "lightweight":
      return {
        tts: { ...tts, mode: "voicevoxBuiltin" },
        asr: asrChoice === "whisperSmall"
          ? { ...asr, providerMode: "localWhisper", modelId: "ggml-small-q5_1", language: "auto" }
          : { ...asr, providerMode: "reazonSpeechLocal", reazonVariant: "int8", language: "ja" },
      };
    case "heavy":
      return {
        tts: {
          ...tts,
          mode: "externalHttp",
          externalUrl: `http://127.0.0.1:${tts.aivis.port}`,
        },
        asr: asrChoice === "whisperLargeTurbo"
          ? { ...asr, providerMode: "localWhisper", modelId: "ggml-large-v3-turbo-q5_0", language: "auto" }
          : { ...asr, providerMode: "reazonSpeechLocal", reazonVariant: "fp32", language: "ja" },
      };
  }
}
