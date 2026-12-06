import { useEffect, useRef, useState, type FormEvent } from "react";
import { commands, type AppConfig_Serialize, type PersonaConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";

const defaultPersona: PersonaConfig_Serialize = {
  name: "Nihonco",
  readingKana: "にほんこ",
  firstPersonJa: "私",
  stylePrompt: "",
};
const limits = { name: 24, readingKana: 40, firstPersonJa: 12, stylePrompt: 300 };
const pronouns = ["私", "あたし", "僕", "俺"];
const styles = [
  { label: "傲娇", prompt: "表面有些不坦率，偶尔轻轻吐槽。关心对方时用简短自然的口语，认真求助时收起玩笑。" },
  { label: "温柔", prompt: "温和耐心，先回应对方的感受。语气像熟悉的朋友，鼓励时具体自然。" },
  { label: "元气", prompt: "开朗有活力，多用简短明快的口语。随话题调整情绪，避免每句都用感叹号。" },
];

const countChars = (text: string) => Array.from(text).length;
const trim = (text: string) => text.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
const kanaLetter = /[\u3041-\u3096\u309d-\u309f\u30a1-\u30fa\u30fc-\u30ff]/u;
const nonKana = /[^\u3041-\u3096\u309d-\u309f\u30a1-\u30ff \u3000]/u;

function isPureKana(text: string) {
  return kanaLetter.test(text) && !nonKana.test(text);
}

type Props = {
  config: AppConfig_Serialize;
  active: boolean;
  saving: boolean;
  save: (draft: PersonaConfig_Serialize, report: (status: string) => void) => Promise<AppConfig_Serialize | undefined>;
};

export function PersonaSettingsPanel({ config, active, saving, save }: Props) {
  const { name, readingKana, firstPersonJa, stylePrompt } = config.persona;
  const [draft, setDraft] = useState(config.persona);
  const [generating, setGenerating] = useState(false);
  const [readingStatus, setReadingStatus] = useState("");
  const [previewing, setPreviewing] = useState(false);
  const [previewStatus, setPreviewStatus] = useState("");
  const [saveStatus, setSaveStatus] = useState("");
  const previewRevision = useRef(0);
  const player = useRef<HTMLAudioElement | null>(null);

  useEffect(() => {
    setDraft({ name, readingKana, firstPersonJa, stylePrompt });
  }, [name, readingKana, firstPersonJa, stylePrompt]);

  useEffect(() => {
    if (!active) {
      setPreviewing(false);
      setPreviewStatus("");
    }
    return () => {
      previewRevision.current++;
      player.current?.pause();
      player.current = null;
    };
  }, [active]);

  const draftName = trim(draft.name);
  const needsReading = !isPureKana(draftName);
  const reading = trim(draft.readingKana) || (needsReading ? "" : draftName);
  const firstPerson = trim(draft.firstPersonJa) || defaultPersona.firstPersonJa;
  const style = trim(draft.stylePrompt.replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]/gu, ""));
  const styleChars = countChars(style);
  const nameError = !draftName ? "请输入角色名字" :
    countChars(draftName) > limits.name ? "角色名字最多 24 字" : "";
  const readingError = needsReading && !isPureKana(reading) ? "需填写纯假名读音（平假名或片假名）" :
    reading && !isPureKana(reading) ? "读音仅允许平假名或片假名" :
    countChars(reading) > limits.readingKana ? "日语读音最多 40 字" : "";
  const firstPersonError = countChars(firstPerson) > limits.firstPersonJa ? "日语自称最多 12 字" : "";
  const saveDisabled = Boolean(nameError || readingError || firstPersonError || styleChars > limits.stylePrompt);

  function patch(change: Partial<PersonaConfig_Serialize>) {
    setDraft((previous) => ({ ...previous, ...change }));
    setSaveStatus("");
  }

  async function generateReading() {
    if (nameError || generating || saving) return;
    setGenerating(true);
    setReadingStatus("正在生成日语读音…");
    try {
      const readingKana = await commands.generatePersonaReading(draftName);
      patch({ readingKana });
      setReadingStatus("已填入日语读音");
    } catch (failure) {
      setReadingStatus(errorMessage(failure));
    } finally {
      setGenerating(false);
    }
  }

  async function preview() {
    if (nameError || readingError || firstPersonError || previewing) return;
    const request = ++previewRevision.current;
    setPreviewing(true);
    setPreviewStatus("正在生成试听…");

    function finish(status: string) {
      if (previewRevision.current !== request) return;
      previewRevision.current++;
      player.current?.pause();
      player.current = null;
      setPreviewing(false);
      setPreviewStatus(status);
    }

    try {
      const wav = await commands.previewTts(config.tts, firstPerson + "は" + reading + "だよ！よろしくね。");
      if (previewRevision.current !== request) return;
      const audio = new Audio("data:audio/wav;base64," + wav);
      player.current = audio;
      audio.onended = () => finish("试听完成");
      audio.onerror = () => finish("无法播放试听音频");
      await audio.play();
      if (previewRevision.current === request) setPreviewStatus("正在播放试听…");
    } catch (failure) {
      finish(errorMessage(failure));
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saveDisabled || saving || generating) return;
    const saved = await save({ name: draftName, readingKana: reading, firstPersonJa: firstPerson, stylePrompt: style }, setSaveStatus);
    if (saved) {
      setDraft(saved.persona);
      setReadingStatus("");
    }
  }

  return (
    <form className="space-y-4 text-sm" onSubmit={(event) => void submit(event)}>
      <fieldset disabled={saving || generating} className="space-y-4">
        <div className="grid gap-1">
          <label htmlFor="persona-name" className="font-medium">角色名字</label>
          <input id="persona-name" className={fieldStyle} value={draft.name} aria-invalid={Boolean(nameError)}
            aria-describedby="persona-name-hint" onChange={(event) => {
              const nextName = event.target.value;
              patch({
                name: nextName,
                ...(trim(nextName) !== draftName && draft.readingKana === readingKana
                  ? { readingKana: "" }
                  : {}),
              });
              setReadingStatus("");
            }} />
          <p id="persona-name-hint" className={nameError ? "text-red-800" : "text-slate-600"}>{nameError || "最多 24 字"}</p>
        </div>
        <div className="grid gap-1">
          <label htmlFor="persona-reading" className="font-medium">日语假名读音</label>
          <div className="flex flex-wrap gap-2">
            <input id="persona-reading" className={fieldStyle + " flex-1"} value={draft.readingKana}
              aria-invalid={Boolean(readingError)} aria-describedby="persona-reading-hint"
              onChange={(event) => {
                patch({ readingKana: event.target.value });
                setReadingStatus("");
              }} />
            <button type="button" className={fieldStyle} disabled={Boolean(nameError) || generating}
              onClick={() => void generateReading()}>{generating ? "正在生成…" : "AI 生成日语读音"}</button>
          </div>
          <p id="persona-reading-hint" className={readingError ? "text-red-800" : "text-slate-600"}>
            {readingError || (needsReading ? "需填写纯假名读音（平假名或片假名），最多 40 字" : "最多 40 字，留空时使用名字的读音")}
          </p>
          <p role="status" className="text-slate-700">{readingStatus}</p>
        </div>
        <div className="grid gap-1">
          <label htmlFor="persona-first-person" className="font-medium">日语自称</label>
          <input id="persona-first-person" className={fieldStyle} value={draft.firstPersonJa}
            aria-invalid={Boolean(firstPersonError)} aria-describedby="persona-first-person-hint"
            onChange={(event) => patch({ firstPersonJa: event.target.value })} />
          <p id="persona-first-person-hint" className={firstPersonError ? "text-red-800" : "text-slate-600"}>
            {firstPersonError || "最多 12 字，留空时使用「私」"}
          </p>
          <div role="group" aria-label="自称快捷选项" className="flex flex-wrap gap-2">
            {pronouns.map((value) => (
              <button key={value} type="button" className={fieldStyle} aria-pressed={firstPerson === value}
                onClick={() => patch({ firstPersonJa: value })}>{value}</button>
            ))}
          </div>
        </div>
        <div className="grid gap-1">
          <label htmlFor="persona-style" className="font-medium">性格与说话风格</label>
          <textarea id="persona-style" className={fieldStyle} rows={4} value={draft.stylePrompt}
            aria-invalid={styleChars > limits.stylePrompt} aria-describedby="persona-style-hint persona-style-count"
            onChange={(event) => patch({ stylePrompt: event.target.value })} />
          <p id="persona-style-count" className={"text-right " + (styleChars > limits.stylePrompt ? "text-red-800" : "text-slate-600")}>
            {styleChars} / {limits.stylePrompt}
          </p>
          <div role="group" aria-label="性格参考模板" className="flex flex-wrap gap-2">
            {styles.map(({ label, prompt }) => (
              <button key={label} type="button" className={fieldStyle}
                onClick={() => patch({ stylePrompt: prompt })}>{label}</button>
            ))}
          </div>
          <p id="persona-style-hint" className="text-slate-600">学习模式下的对错判定、释义与纠错保持 100% 客观准确。</p>
        </div>
      </fieldset>
      <div className="flex flex-wrap gap-2">
        <button type="submit" className={primaryButton} disabled={saveDisabled || saving || generating}>保存并应用</button>
        <button type="button" className={fieldStyle}
          disabled={Boolean(nameError || readingError || firstPersonError) || previewing || generating}
          onClick={() => void preview()}>试听“你叫什么？”</button>
        <button type="button" className={fieldStyle} disabled={saving || generating} onClick={() => {
          patch(defaultPersona);
          setReadingStatus("");
        }}>恢复默认（Nihonco）</button>
      </div>
      <p role="status" className="text-slate-700">{previewStatus}</p>
      <p role="status" className="text-slate-700">{saveStatus}</p>
    </form>
  );
}
