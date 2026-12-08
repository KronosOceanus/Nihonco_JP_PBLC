import type { TtsConfig_Serialize } from "../../bindings";

const qwen3 = [
  ["Cherry", "芊悦 · 阳光亲切"], ["Serena", "苏瑶 · 温柔女声"], ["Chelsie", "千雪 · 二次元"],
  ["Momo", "茉兔 · 活泼撒娇"], ["Vivian", "十三 · 率性女声"], ["Moon", "月白 · 率性男声"],
  ["Ethan", "晨煦 · 阳光男声"],
];
const qwenAudio = [["longanlingxin", "龙安灵心 · 温柔知心"], ["longanlufeng", "龙安鲁风 · 明亮开朗"]];
const cosyVoice = [["loongtomoka_v2", "Tomoka · 日语女声"], ["loongtomoya_v2", "Tomoya · 日语男声"]];
const openAi = ["coral", "nova", "shimmer", "sage", "alloy", "ballad", "verse", "ash", "echo", "onyx", "fable"]
  .map((voice) => [voice, voice]);
const presetGroups = [
  { models: /^qwen3-tts-flash(?:-realtime)?$/, voices: qwen3 },
  { models: /^qwen-audio-3\.[01]-tts-(?:flash|plus)$/, voices: qwenAudio, note: "龙安系统音色主要面向中文和英文，日语效果可按需试听。" },
  { models: /^cosyvoice-(?:v2|v3-flash)$/, voices: cosyVoice },
  { models: /^(?:gpt-4o-mini-tts|tts-1|tts-1-hd)$/, voices: openAi },
];

export function CloudVoicePresetField({ tts, onChange, fieldStyle }: {
  tts: Pick<TtsConfig_Serialize, "cloudModel" | "cloudVoice">;
  onChange: (patch: Pick<TtsConfig_Serialize, "cloudVoice">) => void;
  fieldStyle: string;
}) {
  const preset = presetGroups.find(({ models }) => models.test(tts.cloudModel?.trim() ?? ""));
  const listId = "cloud-tts-voice-presets";
  return <div className="grid gap-1">
    <label htmlFor="cloud-tts-voice-input" className="w-fit justify-self-start">音色（可自定义）</label>
    <input id="cloud-tts-voice-input" className={fieldStyle} list={preset ? listId : undefined}
      placeholder={preset ? "例如 " + preset.voices[0][0] : "输入该模型支持的音色名"} spellCheck={false}
      value={tts.cloudVoice ?? ""} onChange={(event) => onChange({ cloudVoice: event.target.value })} />
    {preset && <>
      <datalist id={listId}>
        {preset.voices.map(([id, label]) => <option key={id} value={id} label={label} />)}
      </datalist>
      <div className="flex flex-wrap gap-2">
        {preset.voices.map(([id, label]) => <button key={id} type="button" title={id} aria-pressed={tts.cloudVoice === id}
          className={fieldStyle + " w-fit justify-self-start" + (tts.cloudVoice === id ? " border-teal-700 bg-teal-50 font-medium text-teal-900" : " bg-white")}
          onClick={() => onChange({ cloudVoice: id })}>{label}</button>)}
      </div>
      {preset.note && <p className="text-xs text-slate-600">{preset.note}</p>}
    </>}
  </div>;
}
