import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { commands, type AppConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { wakeStatusText, type WakeHit, type WakeStatus } from "../wakeStatus";
import { fieldStyle } from "./PathPicker";
import { StickySaveBar } from "./StickySaveBar";

type Config = AppConfig_Serialize["wakeWord"];
type Entry = Config["jaKeywords"][number];
type Language = "ja" | "zh";

function KeywordRow({ entry, language, change, remove }: {
  entry: Entry; language: Language; change: (entry: Entry) => void; remove: () => void;
}) {
  const threshold = entry.threshold ?? 0.25;
  const [preview, setPreview] = useState("");
  useEffect(() => {
    let live = true;
    const timer = setTimeout(() => {
      void commands.testWakePhraseG2p(language, entry.reading).then(r => {
        if (live) setPreview(r.ok ? r.formattedLine : r.error ?? "");
      }, e => { if (live) setPreview(errorMessage(e)); });
    }, 150);
    return () => { live = false; clearTimeout(timer); };
  }, [entry.reading, language]);
  return <div className="grid gap-2 rounded border border-slate-200 p-3">
    <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer"><input type="checkbox" checked={entry.enabled} onChange={e => change({ ...entry, enabled: e.target.checked })} /> 启用词条</label>
    <label className="inline-flex w-fit justify-self-start items-center gap-2">{language === "ja" ? "假名读音" : "拼音读音"} <input required className={fieldStyle} value={entry.reading}
      placeholder={language === "ja" ? "にほんこちゃん" : "xiao3 ri4 he2"}
      onChange={e => change({ ...entry, reading: e.target.value, label: e.target.value.trim() })} /></label>
    <output className="font-mono text-xs">{preview}</output>
    <label className="inline-flex w-fit justify-self-start flex-wrap items-center gap-2">触发阈值 {threshold.toFixed(2)} · 数值越低越灵敏，越高越防误触 <input type="range" min="0.05" max="0.95" step="0.01" value={threshold}
      onChange={e => change({ ...entry, threshold: Number(e.target.value) })} /></label>
    <button type="button" className="justify-self-start underline" onClick={remove}>移除词条</button>
  </div>;
}

export function WakeWordSettings({ config, busy, save, resources }: {
  config: Config; busy: boolean; resources: () => void;
  save: (draft: Config, report: (s: string) => void) => Promise<void>;
}) {
  const [draft, setDraft] = useState(config);
  const [status, setStatus] = useState<WakeStatus>();
  const [message, report] = useState("");
  const [lastHit, setLastHit] = useState("");
  const dirty = JSON.stringify(draft) !== JSON.stringify(config);
  useEffect(() => setDraft(config), [config]);
  useEffect(() => {
    let live = true, revision = 0;
    const listeners = [
      listen<WakeStatus>("wake-status-changed", ({ payload }) => { if (live) { ++revision; setStatus(payload); } }),
      listen<WakeHit>("wake-word-triggered", ({ payload }) => { if (live) setLastHit(new Date().toLocaleTimeString() + " · " + payload.label); }),
    ];
    void Promise.all(listeners).then(async () => {
      const before = revision, value = await commands.getWakeStatus();
      if (live && before === revision) setStatus(value);
    }).catch(e => { if (live) report(errorMessage(e)); });
    return () => { live = false; listeners.forEach(l => void l.then(f => f(), console.error)); };
  }, []);
  const toggle = (key: "enabled" | "jaEnabled" | "zhEnabled" | "followPersonaReading" | "jaReazonVerify" | "chimeEnabled" | "bargeInEnabled", label: string) =>
    <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer"><input type="checkbox" checked={draft[key]} onChange={e => setDraft({ ...draft, [key]: e.target.checked })} /> {label}</label>;
  function languagePanel(language: Language) {
    const ja = language === "ja", key = ja ? "jaKeywords" : "zhKeywords";
    const rows = draft[key];
    const change = (next: Entry[]) => setDraft({ ...draft, [key]: next });
    return <fieldset className="grid gap-2 border-t py-3">
      <legend className="font-medium">{ja ? "日语唤醒" : "中文唤醒"}</legend>
      {toggle(ja ? "jaEnabled" : "zhEnabled", ja ? "启用日语（推荐）" : "同时使用中文唤醒")}
      {ja && toggle("followPersonaReading", "跟随角色假名读音")}
      {rows.map((entry, i) => <KeywordRow key={entry.id} entry={entry} language={language}
        change={value => change(rows.map((row, j) => i === j ? value : row))}
        remove={() => change(rows.filter((_, j) => i !== j))} />)}
      <button type="button" className="justify-self-start underline" onClick={() => change([...rows, {
        id: crypto.randomUUID(), enabled: true, label: "", reading: "", score: ja ? 1.5 : 1, threshold: 0.25,
      }])}>添加词条</button>
      {ja && toggle("jaReazonVerify", "对含「にほん」的唤醒词启用 ReazonSpeech 二次核验，防止「日本語」误唤醒")}
      {status && !(ja ? status.jaReady : status.zhReady) && <button type="button" onClick={resources} className="justify-self-start text-teal-800 underline">
        到资源中心安装{ja ? "日语" : "中文"}模型和 sherpa-onnx 运行库</button>}
    </fieldset>;
  }
  return <form className="my-3 rounded-xl border border-slate-200 bg-white p-4 text-sm" onSubmit={e => {
    e.preventDefault();
    const normalized = {
      ...draft,
      jaKeywords: draft.jaKeywords.map(entry => ({ ...entry, label: entry.label.trim() || entry.reading.trim() })),
      zhKeywords: draft.zhKeywords.map(entry => ({ ...entry, label: entry.label.trim() || entry.reading.trim() })),
    };
    void save(normalized, report);
  }}>
    <h3 className="mb-3 font-semibold">语音唤醒</h3>
    <fieldset disabled={busy} className="grid gap-3">
      {toggle("enabled", "开启语音唤醒")}
      <p role="status">{wakeStatusText(status)}</p>
      {languagePanel("ja")}{languagePanel("zh")}
      {toggle("chimeEnabled", "唤醒语音回应不可用时播放短提示音")}
      {toggle("bargeInEnabled", "实验性大声打断")}
      <label className="inline-flex w-fit justify-self-start items-center gap-2">打断门限 <select className={fieldStyle} value={draft.bargeInDeltaDb} disabled={!draft.bargeInEnabled}
        onChange={e => setDraft({ ...draft, bargeInDeltaDb: Number(e.target.value) })}>
        <option value="6">6 dB 较灵敏</option><option value="9">9 dB 默认</option><option value="12">12 dB 保守</option>
      </select></label>
      <p className="text-xs">耳机最稳，外放参考失锁时自动退回半双工。</p>
      <p aria-live="polite">最近试喊：{lastHit || "等待命中"}</p>
    </fieldset>
    <div className="mt-3">
      <StickySaveBar
        dirty={dirty}
        saving={busy}
        disabled={busy}
        saveLabel="保存并应用"
        onDiscard={() => { setDraft(config); report(""); }}
        status={message}
      />
    </div>
  </form>;
}
