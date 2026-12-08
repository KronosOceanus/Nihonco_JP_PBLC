import type { CloudVoiceMode, CloudVoiceProfile_Serialize, TtsConfig_Serialize } from "../../bindings";

export function cloudVoiceMode(tts: TtsConfig_Serialize): CloudVoiceMode {
  if (tts.cloudVoiceMode) return tts.cloudVoiceMode;
  const model = tts.cloudModel?.trim().toLowerCase() ?? "";
  const voice = tts.cloudVoice?.trim().toLowerCase() ?? "";
  const cloned = model.startsWith("qwen3-tts-vc-") || voice.startsWith("qwen-tts-vc-") || voice.startsWith("qwen3-tts-vc-") ||
    (!!model && voice.startsWith(model + "-") && /^[^-]+-.+/.test(voice.slice(model.length + 1)));
  return cloned ? "clone" : "preset";
}

export function switchCloudVoiceMode(tts: TtsConfig_Serialize, mode: CloudVoiceMode): Partial<TtsConfig_Serialize> {
  if (mode === cloudVoiceMode(tts)) return {};
  const { cloudBaseUrl, cloudApiKey, cloudModel, cloudVoice } = tts;
  const inactive: CloudVoiceProfile_Serialize = { cloudBaseUrl, cloudApiKey, cloudModel, cloudVoice };
  return {
    ...(tts.cloudInactiveVoice ?? { cloudBaseUrl: null, cloudApiKey: null, cloudModel: null, cloudVoice: null }),
    cloudVoiceMode: mode,
    cloudInactiveVoice: inactive,
  };
}

export function normalizedCloudVoice(profile: CloudVoiceProfile_Serialize): CloudVoiceProfile_Serialize {
  return {
    cloudBaseUrl: profile.cloudBaseUrl?.trim() || null,
    cloudApiKey: profile.cloudApiKey?.trim() || null,
    cloudModel: profile.cloudModel?.trim() || null,
    cloudVoice: profile.cloudVoice?.trim() || null,
  };
}
