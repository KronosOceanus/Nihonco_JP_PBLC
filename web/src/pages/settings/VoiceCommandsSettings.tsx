import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { commands, type AppConfig_Serialize, type AvatarCapabilitiesDto, type SmtcSessionInfo,
  type VoiceCommandAction, type VoiceCommandBinding_Serialize as Binding, type VoiceCommandsConfig_Serialize as Config } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";

const labels: Record<VoiceCommandAction["kind"], string> = {
  mediaNext: "下一首", mediaPrev: "上一首", mediaPause: "暂停", mediaPlay: "继续播放", mediaNowPlaying: "查询当前曲目",
  openVocab: "单词模式", openPattern: "句型模式", openSettings: "打开设置", peekScreen: "看看屏幕", hideBubble: "隐藏气泡",
  zoomIn: "放大", zoomOut: "缩小", resetZoom: "恢复大小", setExpression: "切换表情", playMotion: "播放动作",
  stopContinuous: "结束连续对话", hardMute: "彻底闭麦",
};

const actionGroups: { label: string; kinds: VoiceCommandAction["kind"][] }[] = [
  { label: "媒体播控", kinds: ["mediaNext", "mediaPrev", "mediaPause", "mediaPlay", "mediaNowPlaying"] },
  { label: "桌宠与学习模式", kinds: ["openVocab", "openPattern", "openSettings", "peekScreen", "zoomIn", "zoomOut", "resetZoom"] },
  { label: "表情与动作", kinds: ["setExpression", "playMotion"] },
  { label: "会话控制", kinds: ["hideBubble", "stopContinuous", "hardMute"] },
];

export function VoiceCommandsSettings({ config, busy, active, hideRevision, onSave }: {
  config: AppConfig_Serialize; busy: boolean; active: boolean; hideRevision: number;
  onSave: (value: Config, report: (message: string) => void) => Promise<AppConfig_Serialize | undefined>;
}) {
  const [draft, setDraft] = useState(config.voiceCommands);
  const [sessions, setSessions] = useState<SmtcSessionInfo[]>([]);
  const [caps, setCaps] = useState<AvatarCapabilitiesDto>({ mode: "", motionGroups: [], expressionNames: [] });
  const [kind, setKind] = useState<VoiceCommandAction["kind"]>("setExpression");
  const [target, setTarget] = useState("");
  const [sample, setSample] = useState("");
  const [status, setStatus] = useState("");
  const [saveStatus, setSaveStatus] = useState<{ draft: string; message: string }>();
  const [recordingId, setRecordingId] = useState("");
  const [waiting, setWaiting] = useState(false);
  const [transcribed, setTranscribed] = useState<{ id: string; text: string }>();
  const recording = useRef<{ id: string; started: Promise<unknown>; stopping: boolean } | null>(null);
  const sessionRevision = useRef(0);
  const targets = kind === "setExpression" ? caps.expressionNames : kind === "playMotion" ? caps.motionGroups : [];
  const selected = targets.includes(target) ? target : targets[0] ?? "";
  const needsTarget = kind === "setExpression" || kind === "playMotion";
  const saved = JSON.stringify(config.voiceCommands);
  const serializedDraft = JSON.stringify(draft);
  const dirty = serializedDraft !== saved;
  useEffect(() => { setDraft(JSON.parse(saved) as Config); }, [saved]);

  async function refresh() {
    const revision = ++sessionRevision.current;
    try {
      const result = await commands.listSmtcSessions();
      if (revision === sessionRevision.current) setSessions(result);
    } catch (e) { if (revision === sessionRevision.current) setStatus(errorMessage(e)); }
  }

  useEffect(() => {
    if (!active) return;
    let mounted = true, reported = false;
    void refresh();
    const listener = listen<AvatarCapabilitiesDto>("avatar-capabilities-updated", ({ payload }) => {
      if (mounted) { reported = true; setCaps(payload); }
    });
    void listener.then(() => commands.getAvatarCapabilities()).then(value => {
      if (mounted && !reported) setCaps(value);
    }).catch(e => { if (mounted) setStatus(errorMessage(e)); });
    return () => {
      mounted = false;
      sessionRevision.current++;
      void listener.then(stop => stop(), () => {});
    };
  }, [active]);

  useEffect(() => {
    function release() {
      const owner = recording.current;
      recording.current = null;
      if (owner && !owner.stopping) void owner.started.then(() => commands.cancelMicRecording()).catch(() => {});
      setRecordingId("");
      setWaiting(false);
    }
    const visibility = () => { if (document.hidden) release(); };
    document.addEventListener("visibilitychange", visibility);
    return () => { document.removeEventListener("visibilitychange", visibility); release(); };
  }, [active, hideRevision]);

  function patch(id: string, update: Partial<Binding>) {
    setDraft(prev => ({ ...prev, bindings: prev.bindings.map(b => b.id === id ? { ...b, ...update } : b) }));
  }
  function add() {
    const action: VoiceCommandAction = kind === "setExpression" ? { kind, expression: selected }
      : kind === "playMotion" ? { kind, group: selected } : { kind };
    const binding = { id: crypto.randomUUID(), label: [labels[kind], selected].filter(Boolean).join(" · "),
      action, aliases: [], enabled: true, fastPath: false };
    setDraft(prev => ({ ...prev, bindings: [...prev.bindings, binding] }));
  }
  async function record(id: string) {
    const current = recording.current;
    if (current && (current.id !== id || current.stopping)) return;
    if (!current) {
      const owner = { id, started: commands.startMicRecording(), stopping: false };
      recording.current = owner;
      setWaiting(true);
      setTranscribed(undefined);
      try {
        await owner.started;
        if (recording.current === owner) setRecordingId(id);
      } catch (e) {
        if (recording.current === owner) { recording.current = null; setStatus(errorMessage(e)); }
      } finally { if (!recording.current || recording.current === owner) setWaiting(false); }
      return;
    }
    current.stopping = true;
    setWaiting(true);
    try {
      const result = await commands.stopMicAndTranscribe({ language: config.asr.language, translate: false, studyMode: "none" }, null);
      if (recording.current !== current) return;
      const text = result.asr.text.trim();
      setTranscribed({ id, text });
      setSample(text);
      setStatus(text ? "" : "没有识别到内容，请重试");
    } catch (e) { if (recording.current === current) setStatus(errorMessage(e)); }
    finally {
      if (recording.current === current) { recording.current = null; setRecordingId(""); setWaiting(false); }
    }
  }

  async function testSample() {
    try {
      const hit = await commands.matchVoiceCommand(sample);
      setStatus(hit ? `命中：【${hit.label}】` : "未命中（将进入正常对话 / 已被安全规则拦截）");
    } catch (e) { setStatus(errorMessage(e)); }
  }
  async function saveDraft() {
    const next = { ...draft, bindings: draft.bindings.map(b => ({ ...b, aliases: b.aliases.filter(a => a.trim()) })) };
    const result = await onSave(next, (message) => setSaveStatus({ draft: serializedDraft, message }));
    if (result) setDraft(result.voiceCommands);
  }

  const locked = draft.smtcTargetAumid;
  const playerIds = new Map(sessions.map(s => [s.aumid.toLowerCase(), s]));
  return <section className="mt-4 grid gap-4 rounded-xl border border-slate-200 bg-white p-4 text-sm">
    <h3 className="font-semibold">本地语音口令</h3>
    <fieldset disabled={busy} className="grid gap-3">
      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer"><input type="checkbox" checked={draft.enabled} onChange={e => setDraft({ ...draft, enabled: e.target.checked })} /> 启用本地口令（命中后直接执行，不消耗聊天模型额度）</label>
      <label className="grid gap-1">目标播放器
        <select className={fieldStyle} value={locked?.toLowerCase() ?? ""} onChange={e => setDraft({ ...draft, smtcTargetAumid: playerIds.get(e.target.value)?.aumid ?? null })}>
          <option value="">跟随系统当前媒体（默认）</option>
          {locked && !playerIds.has(locked.toLowerCase()) && <option value={locked.toLowerCase()}>{locked}（未运行）</option>}
          {Array.from(playerIds, ([key, s]) => <option key={key} value={key}>{s.aumid} {s.title} {s.artist}</option>)}
        </select>
      </label>
      <button className={fieldStyle} onClick={() => void refresh()}>刷新播放器列表</button>
      <p>别名用逗号或换行分隔。480 ms 快速通道仅本地识别生效，适合切歌、暂停等短口令。</p>
      {actionGroups.map(({ label, kinds }) => {
        const bindings = draft.bindings.filter(({ action }) => kinds.includes(action.kind));
        if (!bindings.length) return null;
        return <details key={label} className="group rounded-lg border border-slate-200 bg-slate-50 px-3 py-2">
          <summary className="inline-flex w-fit justify-self-start cursor-pointer list-none items-center gap-1.5 font-medium [&::-webkit-details-marker]:hidden">
            <span className="text-xs text-slate-400 transition-transform group-open:rotate-90" aria-hidden="true">▸</span>
            <span>{label} · {bindings.length} 项</span>
          </summary>
          <div className="mt-2 grid gap-2 sm:grid-cols-2">
              {bindings.map(b => <fieldset key={b.id} className="grid min-w-0 gap-2 rounded-lg border border-slate-200 bg-white px-3 py-2">
                <legend>{b.label}</legend>
                <span>{labels[b.action.kind]}{b.action.kind === "playMotion" ? ` · ${b.action.group}` : b.action.kind === "setExpression" ? ` · ${b.action.expression}` : ""}</span>
                <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer"><input type="checkbox" checked={b.enabled} onChange={e => patch(b.id, { enabled: e.target.checked })} /> 启用</label>
                <label className="inline-flex w-fit justify-self-start items-center gap-2">名称 <input className={fieldStyle} value={b.label} onChange={e => patch(b.id, { label: e.target.value })} /></label>
                <label className="grid gap-1">别名<textarea className={fieldStyle} rows={2} value={b.aliases.join("\n")}
                  onChange={e => patch(b.id, { aliases: e.target.value.split(/[,，\n]/u) })} /></label>
                <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer"><input type="checkbox" checked={b.fastPath} onChange={e => patch(b.id, { fastPath: e.target.checked })} /> 480 ms 快速通道</label>
                <div className="flex flex-wrap items-center gap-2">
                  <button className={fieldStyle} disabled={waiting || (!!recordingId && recordingId !== b.id)} onClick={() => void record(b.id)}>
                    {recordingId === b.id ? "停止并转写" : "说一次绑定"}</button>
                  {transcribed?.id === b.id && transcribed.text && <><span>转写：{transcribed.text}</span>
                    <button className={fieldStyle} onClick={() => { patch(b.id, { aliases: [...b.aliases, transcribed.text] }); setTranscribed(undefined); }}>加入别名</button></>}
                  <button className={fieldStyle} disabled={!!recordingId || waiting} onClick={() => setDraft(prev => ({ ...prev, bindings: prev.bindings.filter(item => item.id !== b.id) }))}>移除口令</button>
                </div>
              </fieldset>)}
          </div>
        </details>;
      })}
      <div className="flex flex-wrap items-center gap-2">
        <label className="inline-flex w-fit items-center gap-2">新增动作 <select className={fieldStyle} value={kind} onChange={e => setKind(e.target.value as typeof kind)}>
          {Object.entries(labels).map(([k, label]) => <option key={k} value={k}>{label}</option>)}</select></label>
        {needsTarget && <select aria-label="当前模型目标" className={fieldStyle} value={selected} onChange={e => setTarget(e.target.value)}>
          {!targets.length && <option value="">当前模型未提供{kind === "playMotion" ? "动作组" : "表情"}</option>}
          {targets.map(t => <option key={t}>{t}</option>)}</select>}
        <button className={fieldStyle} disabled={draft.bindings.length >= 64 || (needsTarget && !selected)} onClick={add}>新增口令</button>
      </div>
    </fieldset>
    <label className="grid gap-1">试测已保存的口令<input className={fieldStyle} value={sample} onChange={e => setSample(e.target.value)} /></label>
    <button className={fieldStyle} disabled={!sample.trim()} onClick={() => void testSample()}>测试匹配</button>
    <p role="status">{status}</p>
    {dirty ? <div className="sticky-save-bar sticky bottom-0 z-10 -mx-4 -mb-4 flex flex-wrap items-center gap-2 rounded-b-xl border-t border-slate-300 bg-slate-50 px-4 py-3 shadow-[0_-4px_12px_#0f172a15]">
      <button type="button" className={primaryButton} disabled={busy || waiting || !!recordingId}
        onClick={() => void saveDraft()}>保存并应用口令</button>
      <button type="button" className={fieldStyle} disabled={busy || waiting || !!recordingId}
        onClick={() => { setDraft(config.voiceCommands); setSaveStatus(undefined); }}>放弃修改</button>
      <p role="status" className="text-slate-700">{busy ? "正在保存…" : (saveStatus?.draft === serializedDraft && saveStatus.message) || "有未保存的修改"}</p>
    </div> : saveStatus?.message && <p role="status">{saveStatus.message}</p>}
  </section>;
}
