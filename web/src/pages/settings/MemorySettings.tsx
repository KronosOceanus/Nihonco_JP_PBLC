import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  commands, type ChatSessionSummary, type MemoryCard, type MemoryCardInput_Serialize,
  type MemoryEpisodePage, type MemoryProfile_Serialize, type RecentChatTurn_Serialize,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";
import { StickySaveBar } from "./StickySaveBar";

const pageSize = 30;
const turnSources = { chat: "聊天", practice: "场景练习", screen_peek: "看屏", private: "私密" };
const checkboxClass = "inline-flex w-fit justify-self-start cursor-pointer items-center gap-2";
const fieldLabelClass = "inline-flex w-fit justify-self-start flex-col gap-1";
type CardDraft = Omit<MemoryCardInput_Serialize, "tags"> & { tagsText: string };
const emptyCard: CardDraft = { id: null, summary: "", tagsText: "", pinned: false };

function TurnTime({ timestamp }: { timestamp: number | null }) {
  if (timestamp === null) return null;
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return null;
  return <time className="text-slate-600" dateTime={date.toISOString()}>{date.toLocaleString()}</time>;
}
const levels = ["N5", "N4", "N3", "N2", "N1"];
const panel = "space-y-3 rounded-xl border border-slate-200 bg-white p-4 text-sm";
const secondaryButton = `${fieldStyle} bg-white enabled:cursor-pointer disabled:opacity-40`;
const dangerButton = `${secondaryButton} border-red-300 text-red-800 enabled:hover:bg-red-50`;
const fieldLabels = { userName: "用户称呼", jlptTarget: "目标 JLPT 等级", interests: "兴趣", notes: "备注" };
const lines = (value: string) => value.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);

type Draft = Record<keyof typeof fieldLabels, string>;
type DraftField = keyof Draft;
type Editor = { base: MemoryProfile_Serialize; draft: Draft; conflicts: DraftField[] };
const draftFields = Object.keys(fieldLabels) as DraftField[];

function toDraft(profile: MemoryProfile_Serialize): Draft {
  return {
    userName: profile.userName ?? "",
    jlptTarget: profile.jlptTarget ?? "",
    interests: profile.interests.join("\n"),
    notes: profile.notes.join("\n"),
  };
}

function createEditor(base: MemoryProfile_Serialize): Editor {
  return { base, draft: toDraft(base), conflicts: [] };
}

function isDirty({ base, draft }: Editor) {
  const original = toDraft(base);
  return draftFields.some((name) => draft[name] !== original[name]);
}

function rebaseEditor({ base, draft }: Editor, latest: MemoryProfile_Serialize): Editor {
  const original = toDraft(base);
  const stored = toDraft(latest);
  const merged = { ...stored };
  const conflicts: DraftField[] = [];
  for (const name of draftFields) {
    if (draft[name] === original[name]) continue;
    merged[name] = draft[name];
    if (stored[name] !== original[name] && stored[name] !== draft[name]) conflicts.push(name);
  }
  return { base: latest, draft: merged, conflicts };
}

function profileInput({ base, draft }: Editor): MemoryProfile_Serialize {
  const original = toDraft(base);
  return {
    ...base,
    userName: draft.userName === original.userName ? base.userName : draft.userName.trim() || null,
    jlptTarget: draft.jlptTarget === original.jlptTarget ? base.jlptTarget : draft.jlptTarget || null,
    interests: draft.interests === original.interests ? base.interests : lines(draft.interests),
    notes: draft.notes === original.notes ? base.notes : lines(draft.notes),
  };
}

export function MemorySettings({ active, importRevision, autoExtractMemory, configSaving, onAutoExtractChange, characterName, characterId }: {
  active: boolean;
  importRevision: number;
  autoExtractMemory?: boolean;
  configSaving: boolean;
  characterName: string;
  characterId: string;
  onAutoExtractChange: (enabled: boolean, report: (status: string) => void) => Promise<void>;
}) {
  const [configStatus, setConfigStatus] = useState("");
  const [editor, setEditor] = useState<Editor>();
  const [profileReadError, setProfileReadError] = useState("");
  const [profileStatus, setProfileStatus] = useState("");
  const [profileError, setProfileError] = useState("");
  const [profileRefresh, setProfileRefresh] = useState(0);
  const profileReadRevision = useRef(0);
  const [offset, setOffset] = useState(0);
  const [page, setPage] = useState<(MemoryEpisodePage & { offset: number })>();
  const episodeList = useRef<HTMLUListElement>(null);
  const [pageRefresh, setPageRefresh] = useState(0);
  const [pageLoading, setPageLoading] = useState(false);
  const [pageError, setPageError] = useState("");
  const [episodeStatus, setEpisodeStatus] = useState("");
  const [episodeError, setEpisodeError] = useState("");
  const [turns, setTurns] = useState<RecentChatTurn_Serialize[]>();
  const [summary, setSummary] = useState<ChatSessionSummary | null>();
  const [recentRefresh, setRecentRefresh] = useState(0);
  const [recentLoading, setRecentLoading] = useState(false);
  const [turnStatus, setTurnStatus] = useState("");
  const [turnError, setTurnError] = useState("");
  const [summaryError, setSummaryError] = useState("");
  const [turnDraft, setTurnDraft] = useState<{ id: string; text: string }>();
  const [cardDraft, setCardDraft] = useState<CardDraft>();
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearStatus, setClearStatus] = useState("");
  const [clearError, setClearError] = useState("");
  const [action, setAction] = useState<"save" | "extract" | "delete" | "turn" | "card">();
  const [clearing, setClearing] = useState(false);
  const [extractionStatus, setExtractionStatus] = useState("");
  const [extractionError, setExtractionError] = useState("");
  const extractionRevision = useRef(0);
  const busy = !!action || clearing;
  const clearDisabled = clearing || (!!action && action !== "extract");
  const dirty = !!editor && isDirty(editor);

  useEffect(() => {
    if (!active) return;
    let current = true;
    const revision = ++profileReadRevision.current;
    setProfileReadError("");
    void commands.getMemoryProfile().then((profile) => {
      if (current && revision === profileReadRevision.current) {
        setEditor((previous) => previous && isDirty(previous) ? previous : createEditor(profile));
      }
    }).catch((error) => {
      if (current && revision === profileReadRevision.current) setProfileReadError(errorMessage(error));
    });
    return () => { current = false; };
  }, [active, importRevision, profileRefresh]);

  useEffect(() => {
    if (!active) return;
    let current = true;
    setPageLoading(true);
    setPageError("");
    void commands.listMemoryEpisodesPage(pageSize, offset, characterId).then((next) => {
      if (!current) return;
      // A deletion or import can leave the requested page past the end of the list.
      if (offset > 0 && next.total <= offset) {
        setOffset(Math.floor(Math.max(0, next.total - 1) / pageSize) * pageSize);
      } else {
        setPage({ ...next, offset });
        setPageLoading(false);
      }
    }).catch((error) => {
      if (current) {
        setPageError(errorMessage(error));
        setPageLoading(false);
      }
    });
    return () => { current = false; };
  }, [active, importRevision, offset, pageRefresh, characterId]);

  useEffect(() => {
    if (!active) return;
    let current = true;
    setRecentLoading(true);
    setTurnError("");
    setSummaryError("");
    void commands.listRecentChatTurns(null, characterId).then((next) => {
      if (current) setTurns(next);
    }).catch((error) => {
      if (current) setTurnError(errorMessage(error));
    }).finally(() => {
      if (current) setRecentLoading(false);
    });
    void commands.getChatSessionSummary(characterId).then((next) => {
      if (current) setSummary(next);
    }).catch((error) => {
      if (current) setSummaryError(errorMessage(error));
    });
    return () => { current = false; };
  }, [active, importRevision, recentRefresh, characterId]);

  useEffect(() => { if (!active) setConfirmClear(false); }, [active]);
  useEffect(() => { episodeList.current?.scrollTo({ top: 0 }); }, [page?.offset]);

  function change(name: DraftField, value: string) {
    setEditor((current) => current && { ...current, draft: { ...current.draft, [name]: value } });
    setProfileStatus("");
  }

  function resolveConflict(name: DraftField, useLatest: boolean) {
    setEditor((current) => current && {
      ...current,
      draft: useLatest ? { ...current.draft, [name]: toDraft(current.base)[name] } : current.draft,
      conflicts: current.conflicts.filter((field) => field !== name),
    });
    setProfileStatus("");
  }

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!editor || !dirty || editor.conflicts.length || busy) return;
    profileReadRevision.current++;
    setAction("save");
    setProfileError("");
    setProfileReadError("");
    setProfileStatus("");
    try {
      const profile = profileInput(editor);
      await commands.saveMemoryProfile(profile, editor.base.updatedAtMs);
      setProfileStatus("已保存记忆档案。");
      try {
        const saved = await commands.getMemoryProfile();
        profileReadRevision.current++;
        setEditor(createEditor(saved));
      } catch (error) {
        // Keep the saved values visible while awaiting the backend's new version.
        profileReadRevision.current++;
        setEditor(createEditor(profile));
        setProfileReadError(errorMessage(error));
      }
    } catch (error) {
      if (typeof error !== "object" || error === null || !("code" in error) || error.code !== "MEMORY_PROFILE_CONFLICT") {
        setProfileError(errorMessage(error));
        return;
      }
      try {
        const next = rebaseEditor(editor, await commands.getMemoryProfile());
        setEditor(next);
        if (!next.conflicts.length) {
          setProfileStatus(isDirty(next)
            ? "档案已在别处更新。已合并未重叠的修改，请检查后再次保存。"
            : "档案已在别处更新。你的修改已包含在最新档案中。");
        }
      } catch (refreshError) {
        setProfileError(`档案已在别处更新。草稿已保留，但无法读取最新档案。${errorMessage(refreshError)}`);
      }
    } finally {
      setAction(undefined);
    }
  }

  function refreshEpisodes() {
    setPageLoading(true);
    setPageRefresh((value) => value + 1);
  }

  function goToPage(nextOffset: number) {
    // A pending extraction can finish after the last page has already moved back to zero.
    setOffset(nextOffset);
    refreshEpisodes();
  }

  async function extract() {
    if (busy) return;
    const revision = ++extractionRevision.current;
    setAction("extract");
    setExtractionError("");
    setExtractionStatus("正在从最近对话提取记忆…");
    try {
      await commands.extractMemoryFromRecent(characterId);
      if (revision !== extractionRevision.current) return;
      setProfileRefresh((value) => value + 1);
      goToPage(0);
      setExtractionStatus("记忆提取已完成。");
    } catch (error) {
      if (revision !== extractionRevision.current) return;
      setExtractionStatus("");
      setExtractionError(`提取失败。${errorMessage(error)}`);
    } finally {
      if (revision === extractionRevision.current) setAction(undefined);
    }
  }

  async function removeEpisode(id: string) {
    if (busy || pageLoading) return;
    setAction("delete");
    setEpisodeError("");
    setEpisodeStatus("");
    try {
      const deleted = await commands.deleteMemoryEpisode(id, characterId);
      setCardDraft((draft) => draft?.id === id ? undefined : draft);
      setPage((current) => {
        if (!current || !current.items.some((item) => item.id === id)) return current;
        const total = Math.max(0, current.total - 1);
        return { ...current, items: current.items.filter((item) => item.id !== id), total, atCapacity: total >= current.capacityLimit };
      });
      refreshEpisodes();
      setEpisodeStatus(deleted ? "已删除这张卡片。" : "这张卡片已不存在。");
    } catch (error) {
      setEpisodeError(`删除失败。${errorMessage(error)}`);
    } finally {
      setAction(undefined);
    }
  }

  function refreshRecent() {
    setRecentRefresh((value) => value + 1);
  }

  async function reviseTurn(turnId: string, text?: string) {
    if (busy) return;
    setAction("turn");
    setTurnStatus("");
    setTurnError("");
    try {
      const changed = text === undefined
        ? await commands.deleteRecentChatTurn(turnId, characterId)
        : await commands.updateRecentChatTurnUserText(turnId, text, characterId);
      setTurnDraft((current) => current?.id === turnId ? undefined : current);
      setTurnStatus(changed
        ? (text === undefined ? "已删除此条对话。" : "已保存修正。")
        : "这条对话已不在近期列表中。");
      refreshRecent();
    } catch (error) {
      setTurnError(errorMessage(error));
    } finally {
      setAction(undefined);
    }
  }

  function editCard(card: MemoryCard) {
    setEpisodeError("");
    setCardDraft({ id: card.id, summary: card.summary, tagsText: card.tags.join("\n"), pinned: card.pinned });
  }

  async function saveCard(input: MemoryCardInput_Serialize, fromEditor: boolean) {
    if (busy) return;
    setAction("card");
    setEpisodeStatus("");
    setEpisodeError("");
    try {
      await commands.upsertMemoryEpisode(input, characterId);
      if (fromEditor) setCardDraft(undefined);
      setEpisodeStatus("已保存记忆卡片。");
      if (input.id === null) goToPage(0);
      else refreshEpisodes();
    } catch (error) {
      setEpisodeError(errorMessage(error));
    } finally {
      setAction(undefined);
    }
  }

  async function clearHistory() {
    if (clearDisabled || !confirmClear) return;
    setClearing(true);
    setClearStatus("");
    setClearError("");
    try {
      await commands.clearChatHistory(characterId);
      if (action === "extract") {
        extractionRevision.current++;
        setAction(undefined);
        setExtractionStatus("");
        setExtractionError("");
        setProfileRefresh((value) => value + 1);
        refreshEpisodes();
      }
      setConfirmClear(false);
      setTurnDraft(undefined);
      setTurns([]);
      setSummary(null);
      setTurnStatus("");
      refreshRecent();
      setClearStatus("已清空近期对话与会话摘要。");
    } catch (error) {
      setClearError(`清空失败。${errorMessage(error)}`);
    } finally {
      setClearing(false);
    }
  }

  const draft = editor?.draft;
  const stored = editor && toDraft(editor.base);
  const pages = page ? Math.ceil(page.total / pageSize) : 0;

  return (
    <div className="space-y-4">
      <section className={panel} aria-labelledby="recent-chat-heading">
        <h2 id="recent-chat-heading" className="font-semibold">最近对话 · 当前角色：{characterName}</h2>
        <div className="flex flex-wrap gap-2">
          <button type="button" className={secondaryButton} disabled={busy || recentLoading} onClick={refreshRecent}>刷新</button>
          <button type="button" className={secondaryButton} disabled={busy || !turns?.length}
            onClick={() => void extract()}>从最近对话提取记忆卡片</button>
        {confirmClear ? (
          <fieldset className="space-y-2 rounded-lg border border-red-200 bg-red-50 p-3">
            <legend className="px-1 font-medium text-red-900">确认清空当前角色的近期对话与会话摘要？</legend>
            <div className="flex flex-wrap gap-2">
              <button type="button" className={dangerButton} disabled={clearDisabled} onClick={() => void clearHistory()}>
                {clearing ? "正在清空…" : "确认清空"}
              </button>
              <button type="button" className={secondaryButton} disabled={clearing} onClick={() => setConfirmClear(false)}>取消</button>
            </div>
          </fieldset>
        ) : <button type="button" className={dangerButton} disabled={clearDisabled} onClick={() => {
          setClearError("");
          setClearStatus("");
          setConfirmClear(true);
        }}>清空近期对话与会话摘要</button>}
        </div>
        {extractionStatus && <p role="status">{extractionStatus}</p>}
        {extractionError && <p role="alert" className="break-words text-red-800">{extractionError}</p>}
        {recentLoading && <p role="status">正在读取对话…</p>}
        {turnStatus && <p role="status">{turnStatus}</p>}
        {turnError && <p role="alert" className="break-words text-red-800">{turnError}</p>}
        {turns?.length ? (
          <ul className="max-h-96 divide-y divide-slate-100 overflow-auto">
            {turns.map((item) => (
              <li key={item.id} className="space-y-2 py-3">
                <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                  <TurnTime timestamp={item.createdAtMs} />
                  <span className="rounded bg-slate-100 px-2 py-0.5 text-slate-700">{turnSources[item.source]}</span>
                  {item.sceneTitle && <span>{item.sceneTitle}</span>}
                </div>
                {turnDraft?.id === item.id ? (
                  <form className="space-y-2" onSubmit={(event) => {
                    event.preventDefault();
                    void reviseTurn(item.id, turnDraft.text);
                  }}>
                    <label className={fieldLabelClass}>修正我的发言
                      <textarea className={fieldStyle} rows={3} value={turnDraft.text} disabled={busy}
                        onChange={(event) => setTurnDraft({ id: item.id, text: event.target.value })} />
                    </label>
                    <div className="flex flex-wrap gap-2">
                      <button className={primaryButton} disabled={busy || !turnDraft.text.trim()}>保存修正</button>
                      <button type="button" className={secondaryButton} disabled={busy}
                        onClick={() => setTurnDraft(undefined)}>取消</button>
                    </div>
                  </form>
                ) : (item.userText && <p className="whitespace-pre-wrap break-words"><strong>我：</strong>{item.userText}</p>)}
                {item.replyJa && <p lang="ja" className="whitespace-pre-wrap break-words">{item.replyJa}</p>}
                {item.replyZh && <p className="whitespace-pre-wrap break-words text-slate-600">{item.replyZh}</p>}
                {item.source === "private" && !item.userText && <p className="text-slate-600">私密内容已隐藏。</p>}
                <div className="flex flex-wrap gap-2">
                  {turnDraft?.id !== item.id && (item.source !== "private" || Boolean(item.userText)) && (
                    <button type="button" className={secondaryButton} disabled={busy}
                      onClick={() => setTurnDraft({ id: item.id, text: item.userText })}>修改我说的话</button>
                  )}
                  <button type="button" className={dangerButton} disabled={busy}
                    onClick={() => void reviseTurn(item.id)}>删除此条</button>
                </div>
              </li>
            ))}
          </ul>
        ) : turns && !recentLoading && <p>暂无近期对话。</p>}
        {clearStatus && <p role="status">{clearStatus}</p>}
        {clearError && <p role="alert" className="break-words text-red-800">{clearError}</p>}
      </section>

      <section className={panel} aria-labelledby="memory-heading">
        <h2 id="memory-heading" className="font-semibold">我的全局档案</h2>
        <form className="space-y-3" onSubmit={(event) => void save(event)}>
          <fieldset className="grid gap-3 sm:grid-cols-2" disabled={!draft || busy}>
            <label className={fieldLabelClass}>用户称呼
              <input className={fieldStyle} value={draft?.userName ?? ""} onChange={(event) => change("userName", event.target.value)} />
            </label>
            <label className={fieldLabelClass}>目标 JLPT 等级
              <select className={fieldStyle} value={draft?.jlptTarget ?? ""} onChange={(event) => change("jlptTarget", event.target.value)}>
                <option value="">未设置</option>
                {draft?.jlptTarget && !levels.includes(draft.jlptTarget) && <option value={draft.jlptTarget}>{draft.jlptTarget}</option>}
                {levels.map((level) => <option key={level} value={level}>{level}</option>)}
              </select>
            </label>
            <label className={fieldLabelClass}>兴趣（每行一项）
              <textarea className={fieldStyle} rows={3} value={draft?.interests ?? ""} onChange={(event) => change("interests", event.target.value)} />
            </label>
            <label className={fieldLabelClass}>备注（每行一项）
              <textarea className={fieldStyle} rows={3} value={draft?.notes ?? ""} onChange={(event) => change("notes", event.target.value)} />
            </label>
          </fieldset>
          {editor && editor.conflicts.length > 0 && (
            <div className="space-y-2 rounded-lg border border-amber-200 bg-amber-50 p-3 text-amber-950">
              <p role="alert">档案已在别处更新，你的草稿已保留。请逐项选择要保存的值。</p>
              <ul className="space-y-3">
                {editor.conflicts.map((name) => (
                  <li key={name} className="space-y-1">
                    <p className="break-words whitespace-pre-wrap"><strong>{fieldLabels[name]}的已保存值：</strong>{stored?.[name] || "（未设置）"}</p>
                    <div className="flex flex-wrap gap-2">
                      <button type="button" className={secondaryButton} disabled={busy}
                        aria-label={`保留我编辑的${fieldLabels[name]}`} onClick={() => resolveConflict(name, false)}>保留我的版本</button>
                      <button type="button" className={secondaryButton} disabled={busy}
                        aria-label={`使用已保存的${fieldLabels[name]}`} onClick={() => resolveConflict(name, true)}>使用已保存值</button>
                    </div>
                  </li>
                ))}
              </ul>
            </div>
          )}
          <StickySaveBar
            dirty={dirty}
            saving={action === "save"}
            disabled={!dirty || busy || !!editor?.conflicts.length}
            saveLabel="保存记忆档案"
            onDiscard={() => {
              if (editor) setEditor({ base: editor.base, draft: toDraft(editor.base), conflicts: [] });
              setProfileStatus("");
            }}
            status={profileStatus || profileError}
            statusFailed={Boolean(profileError)}
          />
        </form>
        {!editor && !profileReadError && <p role="status">正在读取记忆档案…</p>}
        {profileReadError && <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="break-words text-red-800">读取档案失败。{profileReadError}</p>
          <button type="button" className={secondaryButton} disabled={busy}
            onClick={() => setProfileRefresh((value) => value + 1)}>重新读取档案</button>
        </div>}
      </section>

      <section className={panel} aria-labelledby="episodes-heading">
        <h2 id="episodes-heading" className="font-semibold">记忆卡片 · 世界书 · 当前角色：{characterName}</h2>
        <label className={checkboxClass}>
          <input className={checkboxClass} type="checkbox" checked={autoExtractMemory ?? false}
            disabled={autoExtractMemory === undefined || configSaving} aria-describedby="auto-memory-description"
            onChange={(event) => void onAutoExtractChange(event.target.checked, setConfigStatus)} />
          从日常聊天自动提取
        </label>
        <p id="auto-memory-description" className="text-slate-600">
          开启后，应用会在闲聊空闲时调用对话模型，自动提炼带触发词的记忆卡片。关闭后，短聊空闲时不会发起后台模型请求。
        </p>
        {configStatus && <p role="status">{configStatus}</p>}
        <button type="button" className={secondaryButton} disabled={busy}
          onClick={() => { setEpisodeError(""); setCardDraft(emptyCard); }}>+ 手动添加记忆卡片</button>
        {cardDraft && <form className="space-y-2 rounded-lg border border-slate-200 p-3" onSubmit={(event) => {
          event.preventDefault();
          const { tagsText, ...input } = cardDraft;
          void saveCard({ ...input, tags: tagsText.split(/[\n,，、]/).map((tag) => tag.trim()).filter(Boolean) }, true);
        }}>
          <h3 className="font-medium">{cardDraft.id === null ? "新记忆卡片" : "编辑记忆卡片"}</h3>
          <div className="grid gap-2">
            <label className={fieldLabelClass}>内容
              <textarea className={fieldStyle} rows={3} maxLength={320} required value={cardDraft.summary}
                disabled={busy} onChange={(event) => setCardDraft({ ...cardDraft, summary: event.target.value })} />
            </label>
            <label className={fieldLabelClass}>中／日触发词（换行或逗号分隔）
              <textarea className={fieldStyle} rows={2} value={cardDraft.tagsText} disabled={busy}
                onChange={(event) => setCardDraft({ ...cardDraft, tagsText: event.target.value })} />
            </label>
            <label className={checkboxClass}>
              <input className={checkboxClass} type="checkbox" checked={cardDraft.pinned} disabled={busy}
                onChange={(event) => setCardDraft({ ...cardDraft, pinned: event.target.checked })} />
              常驻
            </label>
          </div>
          <div className="flex flex-wrap gap-2">
            <button type="submit" className={primaryButton} disabled={busy || !cardDraft.summary.trim()}>保存卡片</button>
            <button type="button" className={secondaryButton} disabled={busy} onClick={() => setCardDraft(undefined)}>取消</button>
          </div>
        </form>}
        {page?.atCapacity && <p className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-amber-950">
          记忆卡片已达 {page.capacityLimit} 条上限，删除旧条目并腾出空间后可继续自动新增。
        </p>}
        {episodeStatus && <p role="status">{episodeStatus}</p>}
        {episodeError && <p role="alert" className="break-words text-red-800">{episodeError}</p>}
        {pageLoading && <p role="status">正在读取记忆卡片…</p>}
        {pageError && <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="break-words text-red-800">读取卡片失败。{pageError}</p>
          <button type="button" className={secondaryButton} disabled={busy} onClick={refreshEpisodes}>重新读取卡片</button>
        </div>}
        {page && (page.items.length ? (
          <ul ref={episodeList} className="max-h-80 divide-y divide-slate-100 overflow-auto">
            {page.items.map((episode, index) => (
              <li key={episode.id} className="flex items-start justify-between gap-3 py-2">
                <div className="min-w-0 space-y-0.5 break-words">
                  <TurnTime timestamp={episode.createdAtMs} />
                  <p className="whitespace-pre-wrap">{episode.summary}</p>
                  {episode.tags.length > 0 && (
                    <ul aria-label="触发词" className="flex flex-wrap gap-1">
                      {episode.tags.map((tag, i) => (
                        <li key={tag + "-" + i} className="rounded bg-slate-100 px-2 py-0.5 text-slate-700">{tag}</li>
                      ))}
                    </ul>
                  )}
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <label className={checkboxClass}>
                    <input className={checkboxClass} type="checkbox" checked={episode.pinned} disabled={busy || pageLoading}
                      onChange={(event) => void saveCard({
                        id: episode.id, summary: episode.summary, tags: episode.tags, pinned: event.target.checked,
                      }, false)} />
                    常驻
                  </label>
                  <button type="button" className={secondaryButton} disabled={busy || pageLoading}
                    onClick={() => editCard(episode)}>编辑</button>
                  <button type="button" className={dangerButton} disabled={busy || pageLoading}
                    aria-label={"删除第 " + (page.offset + index + 1) + " 张卡片"} onClick={() => void removeEpisode(episode.id)}>删除</button>
                </div>
              </li>
            ))}
          </ul>
        ) : !pageLoading && page.total === 0 && <p>暂无记忆卡片。</p>)}
        {page && (pages > 1 || page.offset > 0) && (
          <nav aria-label="记忆卡片分页" className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-200 pt-3">
            <p className="text-slate-600">第 {page.offset / pageSize + 1} 页 / 共 {Math.max(pages, page.offset / pageSize + 1)} 页 · {page.total} 条</p>
            <div className="flex gap-2">
              <button type="button" className={secondaryButton} disabled={busy || pageLoading || page.offset === 0}
                onClick={() => goToPage(page.offset - pageSize)}>上一页</button>
              <button type="button" className={secondaryButton} disabled={busy || pageLoading || page.offset + pageSize >= page.total}
                onClick={() => goToPage(page.offset + pageSize)}>下一页</button>
            </div>
          </nav>
        )}
      </section>

      <section className={panel} aria-labelledby="session-summary-heading">
        <details>
          <summary id="session-summary-heading" className="inline-flex w-fit justify-self-start list-none cursor-pointer items-center gap-2 font-semibold [&::-webkit-details-marker]:hidden">
            <span aria-hidden="true">▸</span> 会话摘要
          </summary>
          <div className="mt-3 space-y-2">
            <p className="text-slate-600">单次连续对话超过 12 轮时生成。间隔达到 6 小时后再开聊，摘要会自动翻篇。</p>
            {summaryError && <p role="alert" className="break-words text-red-800">读取摘要失败。{summaryError}</p>}
            {summary ? (
              <>
                <TurnTime timestamp={summary.updatedAtMs} />
                <p className="whitespace-pre-wrap break-words">{summary.summaryText}</p>
              </>
            ) : summary === null && <p>当前没有会话摘要。</p>}
          </div>
        </details>
      </section>
    </div>
  );
}
