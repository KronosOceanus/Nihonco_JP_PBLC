import { useEffect, useState } from "react";
import { commands, type AppConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { AvatarLibrary } from "./AvatarLibrary";
import { fieldStyle, primaryButton } from "./PathPicker";
import { SubTabs, useSettingsNav } from "./settingsNav";
import { StickySaveBar } from "./StickySaveBar";

type Character = AppConfig_Serialize["characters"][number];
const bubblePresetLabels: Record<NonNullable<Character["bubbleTheme"]>["themePreset"], string> = {
  warmPaper: "暖纸（默认）",
  snowWhite: "纯白清透",
  matchaPaper: "抹茶护眼",
  nightInk: "夜间深墨",
  custom: "自定义颜色",
};
const bubbleContrastLabels: Record<NonNullable<Character["bubbleTheme"]>["textContrast"], string> = {
  soft: "柔和",
  standard: "标准",
  high: "高对比",
};
const bubbleColorFields = [
  ["customBgColor", "背景色", "#fff8eb"],
  ["customJpColor", "日文主字色", "#1e293b"],
  ["customExampleColor", "例句色", "#334155"],
  ["customZhColor", "中文翻译色", "#475569"],
] as const;
type Props = {
  config: AppConfig_Serialize;
  saving: boolean;
  setConfig: (config: AppConfig_Serialize) => void;
  setSaving: (saving: boolean) => void;
  dropDragging: boolean;
  dropReport: Parameters<typeof AvatarLibrary>[0]["dropReport"];
  avatarRefreshToken: number;
};
const tabs = [
  { id: "persona", label: "人设与称呼" },
  { id: "avatar", label: "形象与气泡" },
  { id: "voice", label: "配音与唤醒" },
] as const;

export function CharacterSettingsPanel({ config, saving, setConfig, setSaving, dropDragging, dropReport, avatarRefreshToken }: Props) {
  const navigate = useSettingsNav();
  const [selectedId, setSelectedId] = useState(config.activeCharacterId);
  const [tab, setTab] = useState<(typeof tabs)[number]["id"]>("persona");
  const [status, setStatus] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [draft, setDraft] = useState<Character | null>(null);
  const active = config.characters.find((character) => character.id === config.activeCharacterId);
  const selected = config.characters.find((character) => character.id === selectedId) ?? active;
  const confirmingDelete = Boolean(selected && confirmDeleteId === selected.id && config.characters.length > 1);

  useEffect(() => {
    setSelectedId(config.activeCharacterId);
  }, [config.activeCharacterId]);

  useEffect(() => {
    if (selected) setDraft(structuredClone(selected));
  }, [selected]);

  async function reload() {
    setConfig(await commands.getConfig());
  }
  async function switchCharacter(id: string) {
    if (saving || id === config.activeCharacterId) return;
    setSaving(true); setStatus("");
    try { await commands.switchCharacter(id); await reload(); setStatus("角色已切换，对话与记忆已独立加载"); }
    catch (failure) { setStatus(errorMessage(failure)); }
    finally { setSaving(false); }
  }
  async function saveCharacter() {
    if (!draft || saving) return;
    setSaving(true); setStatus("");
    try { await commands.upsertCharacter(draft); await reload(); setStatus("角色设置已保存并应用"); }
    catch (failure) { setStatus(errorMessage(failure)); }
    finally { setSaving(false); }
  }
  async function duplicate() {
    if (!selected || saving) return;
    setSaving(true);
    try { const copy = await commands.duplicateCharacter(selected.id); await reload(); setSelectedId(copy.id); setStatus("已复制角色；新角色的记忆从零开始"); }
    catch (failure) { setStatus(errorMessage(failure)); }
    finally { setSaving(false); }
  }
  async function remove() {
    if (!selected || saving || config.characters.length <= 1 || selected.id === config.activeCharacterId) return;
    setSaving(true);
    try {
      await commands.deleteCharacter(selected.id);
      await reload();
      setConfirmDeleteId(null);
      const fallback = config.characters.find((item) => item.id !== selected.id);
      if (fallback) setSelectedId(fallback.id);
      setStatus("角色及专属记忆已删除");
    }
    catch (failure) { setStatus(errorMessage(failure)); }
    finally { setSaving(false); }
  }
  function patch(patch: Partial<Character>) { setDraft((current) => current && ({ ...current, ...patch })); }
  const dirty = Boolean(draft && selected && JSON.stringify(draft) !== JSON.stringify(selected));

  return <div className="space-y-4 text-sm">
    <div id="avatar" tabIndex={-1} className="scroll-mt-6" aria-label="旧版桌宠形象设置入口" />
    <section className="rounded-xl border border-slate-200 bg-white p-4">
      <div className="flex flex-wrap items-center gap-2">
        {config.characters.map((character) => <button key={character.id} type="button"
          aria-pressed={selected?.id === character.id} onClick={() => setSelectedId(character.id)}
          className="inline-flex w-fit items-center rounded-full border px-3 py-1.5 aria-pressed:border-teal-700 aria-pressed:bg-teal-50 aria-pressed:text-teal-900">
          {character.persona.name}{character.id === config.activeCharacterId ? " · 使用中" : ""}
        </button>)}
        <button type="button" className={fieldStyle} disabled={saving} onClick={async () => {
          if (!active) return;
          setSaving(true);
          try {
            const clone = structuredClone(active);
            clone.id = `character-${Date.now()}`;
            clone.persona = { ...clone.persona, name: "新角色", readingKana: "しんきゃら", stylePrompt: "" };
            clone.useGlobalUserProfile = true;
            clone.bubbleTheme = null;
            clone.greetingJa = null; clone.greetingZh = null; clone.userNicknameOverride = null;
            clone.wake = { wakeWords: [], wakeReplies: [] };
            await commands.upsertCharacter(clone); await reload(); setSelectedId(clone.id); setStatus("新角色已创建，记忆从零开始");
          } catch (failure) { setStatus(errorMessage(failure)); }
          finally { setSaving(false); }
        }}>＋ 新建角色</button>
        <button type="button" className={fieldStyle} disabled={saving || !selected} onClick={() => void duplicate()}>复制</button>
        <button type="button" className={`${fieldStyle} border-red-300 text-red-800`} disabled={saving || config.characters.length <= 1 || !selected || confirmingDelete}
          onClick={() => selected && setConfirmDeleteId(selected.id)}>删除</button>
        {selected && selected.id !== config.activeCharacterId && <button type="button" className={primaryButton} disabled={saving} onClick={() => void switchCharacter(selected.id)}>切换到此角色</button>}
      </div>
      {confirmingDelete && selected && (
        <div className="mt-3 space-y-2 rounded-lg border border-red-300 bg-red-50 p-3 text-red-950">
          <p role="alert">
            确定要删除角色「<strong>{selected.persona.name}</strong>」及其全部专属对话与记忆卡片吗？
            {selected.id === config.activeCharacterId ? "请先切换到其他角色，再删除此角色。" : ""}
            <strong>此操作不可撤销。</strong>
          </p>
          <div className="flex flex-wrap gap-2">
            <button type="button" className={fieldStyle} disabled={saving} onClick={() => setConfirmDeleteId(null)}>取消</button>
            <button type="button" className={`${fieldStyle} border-red-400 bg-red-700 font-medium text-white hover:bg-red-800 disabled:opacity-40`}
              disabled={saving || selected.id === config.activeCharacterId} onClick={() => void remove()}>确认删除</button>
          </div>
        </div>
      )}
      <p role="status" className="mt-2 text-slate-700">{status}</p>
    </section>
    {draft && <>
      <SubTabs label="角色设置分类" tabs={tabs} value={tab} onChange={setTab} />
      <section hidden={tab !== "persona"} className="space-y-4 rounded-xl border border-slate-200 bg-white p-5">
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-name">角色名字</label><input id="character-name" className={fieldStyle} value={draft.persona.name} onChange={(event) => patch({ persona: { ...draft.persona, name: event.target.value } })} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-reading">日语假名读音</label><input id="character-reading" className={fieldStyle} value={draft.persona.readingKana} onChange={(event) => patch({ persona: { ...draft.persona, readingKana: event.target.value } })} /></div>
        <button type="button" className={fieldStyle} disabled={saving} onClick={async () => {
          try { const readingKana = await commands.generatePersonaReading(draft.persona.name); patch({ persona: { ...draft.persona, readingKana } }); setStatus("已生成日语读音"); }
          catch (failure) { setStatus(errorMessage(failure)); }
        }}>AI 生成日语读音</button>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-first-person">日语自称</label><input id="character-first-person" className={fieldStyle} value={draft.persona.firstPersonJa} onChange={(event) => patch({ persona: { ...draft.persona, firstPersonJa: event.target.value } })} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-style">性格与背景</label><textarea id="character-style" className={fieldStyle} rows={4} value={draft.persona.stylePrompt} onChange={(event) => patch({ persona: { ...draft.persona, stylePrompt: event.target.value } })} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-greeting-ja">专属开场白（日语）</label><input id="character-greeting-ja" className={fieldStyle} value={draft.greetingJa ?? ""} onChange={(event) => patch({ greetingJa: event.target.value || null })} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-greeting-zh">专属开场白（中文）</label><input id="character-greeting-zh" className={fieldStyle} value={draft.greetingZh ?? ""} onChange={(event) => patch({ greetingZh: event.target.value || null })} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-nickname">对你的专属称呼</label><input id="character-nickname" className={fieldStyle} value={draft.userNicknameOverride ?? ""} onChange={(event) => patch({ userNicknameOverride: event.target.value || null })} /></div>
        <label className="inline-flex w-fit justify-self-start items-center gap-2"><input type="checkbox" checked={draft.useGlobalUserProfile} onChange={(event) => patch({ useGlobalUserProfile: event.target.checked })} />允许该角色读取我的全局用户档案</label>
        <button type="button" className={fieldStyle} onClick={() => navigate("recent-chat-heading")}>查看当前角色「{active?.persona.name}」的对话与记忆卡片</button>
      </section>
      <section hidden={tab !== "avatar"} className="space-y-4 rounded-xl border border-slate-200 bg-white p-5">
        {selected?.id === config.activeCharacterId ? <AvatarLibrary config={config} busy={saving} onBusy={setSaving} onConfig={setConfig} dragging={dropDragging} dropReport={dropReport} refreshToken={avatarRefreshToken} /> : <p>切换到该角色后可编辑其模型资源；缩放与偏移保存在角色卡中。</p>}
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-scale">模型缩放</label><input id="character-scale" className={fieldStyle} type="number" min="0.25" max="4" step="0.05" value={draft.avatar.scale ?? 1} onChange={(event) => { const v = Number(event.target.value); if (Number.isFinite(v)) patch({ avatar: { ...draft.avatar, scale: v } }); }} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-offset">上下偏移</label><input id="character-offset" className={fieldStyle} type="number" min="-0.5" max="0.9" step="0.01" value={draft.avatar.offsetY ?? 0} onChange={(event) => { const v = Number(event.target.value); if (Number.isFinite(v)) patch({ avatar: { ...draft.avatar, offsetY: v } }); }} /></div>
        <label className="inline-flex w-fit justify-self-start items-center gap-2"><input type="checkbox" checked={Boolean(draft.bubbleTheme)} onChange={(event) => patch({ bubbleTheme: event.target.checked ? (draft.bubbleTheme ?? { themePreset: "warmPaper", textContrast: "standard", customBgColor: null, customJpColor: null, customExampleColor: null, customZhColor: null }) : null })} />使用专属气泡配色主题</label>
        {draft.bubbleTheme && <>
          <div className="grid gap-1"><label className="w-fit" htmlFor="character-theme">主题预设</label><select id="character-theme" className={fieldStyle} value={draft.bubbleTheme.themePreset} onChange={(event) => patch({ bubbleTheme: { ...draft.bubbleTheme!, themePreset: event.target.value as NonNullable<Character["bubbleTheme"]>["themePreset"] } })}>
            {(Object.entries(bubblePresetLabels) as [NonNullable<Character["bubbleTheme"]>["themePreset"], string][]).map(([preset, label]) => <option key={preset} value={preset}>{label}</option>)}
          </select></div>
          <div className="grid gap-1"><label className="w-fit" htmlFor="character-contrast">文字对比度</label><select id="character-contrast" className={fieldStyle} value={draft.bubbleTheme.textContrast} onChange={(event) => patch({ bubbleTheme: { ...draft.bubbleTheme!, textContrast: event.target.value as NonNullable<Character["bubbleTheme"]>["textContrast"] } })}>
            {(Object.entries(bubbleContrastLabels) as [NonNullable<Character["bubbleTheme"]>["textContrast"], string][]).map(([contrast, label]) => <option key={contrast} value={contrast}>{label}</option>)}
          </select></div>
          {draft.bubbleTheme.themePreset === "custom" && <div className="grid gap-3 sm:grid-cols-2">
            {bubbleColorFields.map(([key, label, fallback]) => <div key={key} className="grid gap-1"><label className="w-fit" htmlFor={"character-color-" + key}>{label}</label><input id={"character-color-" + key} className={fieldStyle} type="color" value={draft.bubbleTheme?.[key] ?? fallback} onChange={(event) => patch({ bubbleTheme: { ...draft.bubbleTheme!, [key]: event.target.value } })} /></div>)}
          </div>}
        </>}
      </section>
      <section hidden={tab !== "voice"} className="space-y-3 rounded-xl border border-slate-200 bg-white p-5">
        <p>切换角色后立即应用声线；API Key、Base URL 与 Aivis 引擎路径请在全局语音设置中维护。</p>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-tts-mode">TTS 引擎</label><select id="character-tts-mode" className={fieldStyle} value={draft.tts.mode} onChange={(event) => patch({ tts: { ...draft.tts, mode: event.target.value as Character["tts"]["mode"] } })}>
          <option value="voicevoxBuiltin">VOICEVOX 内置</option><option value="externalHttp">外部 HTTP（AivisSpeech 等）</option><option value="cloudAi">云端 TTS</option>
        </select></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-speaker">声线 / Speaker ID</label><input id="character-speaker" className={fieldStyle} type="number" value={draft.tts.speakerId} onChange={(event) => { const v = Number(event.target.value); if (Number.isFinite(v)) patch({ tts: { ...draft.tts, speakerId: v } }); }} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-vvm">VOICEVOX VVM 文件</label><input id="character-vvm" className={fieldStyle} value={draft.tts.vvmFile} onChange={(event) => patch({ tts: { ...draft.tts, vvmFile: event.target.value } })} /></div>
        {draft.tts.mode === "externalHttp" && <div className="grid gap-1"><label className="w-fit" htmlFor="character-url">外部 TTS 地址（可选覆盖，留空则跟随全局）</label><input id="character-url" className={fieldStyle} type="url" value={draft.tts.externalUrl ?? ""} placeholder="http://127.0.0.1:10101" onChange={(event) => patch({ tts: { ...draft.tts, externalUrl: event.target.value.trim() || null } })} /></div>}
        {draft.tts.mode === "cloudAi" && <div className="grid gap-1">
          <label htmlFor="character-cloud-mode" className="w-fit">云端声线模式</label>
          <select id="character-cloud-mode" className={fieldStyle} value={draft.tts.cloudVoiceMode ?? "preset"}
            onChange={(event) => patch({ tts: { ...draft.tts, cloudVoiceMode: event.target.value === "clone" ? "clone" : "preset" } })}>
            <option value="preset">预设</option><option value="clone">复刻</option>
          </select>
        </div>}
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-cloud-model">云端模型</label><input id="character-cloud-model" className={fieldStyle} value={draft.tts.cloudModel ?? ""} onChange={(event) => patch({ tts: { ...draft.tts, cloudModel: event.target.value || null } })} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-cloud-voice">云端声线</label><input id="character-cloud-voice" className={fieldStyle} value={draft.tts.cloudVoice ?? ""} onChange={(event) => patch({ tts: { ...draft.tts, cloudVoice: event.target.value || null } })} /></div>
        {(["speedScale", "pitchScale", "intonationScale", "volumeScale"] as const).map((key) => <div key={key} className="grid gap-1"><label className="w-fit" htmlFor={"character-voice-scale-" + key}>{({ speedScale: "语速", pitchScale: "音高", intonationScale: "抑扬", volumeScale: "音量" })[key]}</label><input id={"character-voice-scale-" + key} className={fieldStyle} type="number" step="0.05" value={draft.tts[key] ?? 1} onChange={(event) => { const v = Number(event.target.value); if (Number.isFinite(v)) patch({ tts: { ...draft.tts, [key]: v } }); }} /></div>)}
        <label className="inline-flex w-fit justify-self-start items-center gap-2"><input type="checkbox" checked={draft.tts.autoEmotionStyle} onChange={(event) => patch({ tts: { ...draft.tts, autoEmotionStyle: event.target.checked } })} />启用自动情绪声线</label>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-wake-words">专属唤醒词（每行一个）</label><textarea id="character-wake-words" className={fieldStyle} rows={3} value={draft.wake.wakeWords.join("\n")} onChange={(event) => patch({ wake: { ...draft.wake, wakeWords: event.target.value.split("\n").map((word) => word.trim()).filter(Boolean) } })} /></div>
        <div className="grid gap-1"><label className="w-fit" htmlFor="character-wake-replies">专属唤醒应答（每行一句）</label><textarea id="character-wake-replies" className={fieldStyle} rows={3} value={draft.wake.wakeReplies.join("\n")} onChange={(event) => patch({ wake: { ...draft.wake, wakeReplies: event.target.value.split("\n").map((line) => line.trim()).filter(Boolean) } })} /></div>
        <button type="button" className={fieldStyle} disabled={saving} onClick={async () => {
          setSaving(true);
          try { const wakeReplies = await commands.generateCharacterWakeReplies(draft.persona); patch({ wake: { ...draft.wake, wakeReplies } }); setStatus("已按角色性格生成唤醒应答"); }
          catch (failure) { setStatus(errorMessage(failure)); }
          finally { setSaving(false); }
        }}>按性格 AI 一键生成</button>
      </section>
      <StickySaveBar
        dirty={dirty}
        saving={saving}
        disabled={saving}
        saveLabel="保存角色卡"
        inset="none"
        onSave={() => void saveCharacter()}
        onDiscard={() => { if (selected) setDraft(structuredClone(selected)); setStatus(""); }}
        status={status}
      />
    </>}
  </div>;
}
