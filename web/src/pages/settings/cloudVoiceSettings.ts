import type { CloudVoiceMode, CloudVoiceProfile_Serialize, TtsConfig_Serialize } from "../../bindings";

const cloudVoiceSlotKeys: readonly (keyof TtsConfig_Serialize)[] = [
  "cloudVoiceMode", "cloudBaseUrl", "cloudApiKey", "cloudModel", "cloudVoice", "cloudInactiveVoice",
];

export function refreshVoiceDraft(
  previous: TtsConfig_Serialize,
  saved: TtsConfig_Serialize,
  draft: TtsConfig_Serialize,
): TtsConfig_Serialize {
  const merged = { ...saved };
  const edited = (key: keyof TtsConfig_Serialize) => JSON.stringify(draft[key]) !== JSON.stringify(previous[key]);
  const editedCloudSlot = cloudVoiceSlotKeys.some(edited);
  function preserveEdit<K extends keyof TtsConfig_Serialize>(key: K) {
    if (cloudVoiceSlotKeys.includes(key) ? editedCloudSlot : edited(key)) merged[key] = draft[key];
  }
  for (const key of Object.keys(saved) as (keyof TtsConfig_Serialize)[]) preserveEdit(key);
  return merged;
}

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
