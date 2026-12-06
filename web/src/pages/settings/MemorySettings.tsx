import { useEffect, useRef, useState, type FormEvent } from "react";
import { commands, type MemoryEpisodePage, type MemoryProfile_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { fieldStyle, primaryButton } from "./PathPicker";

const pageSize = 30;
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

export function MemorySettings({ active, importRevision, autoExtractMemory, configSaving, onAutoExtractChange }: {
  active: boolean;
  importRevision: number;
  autoExtractMemory?: boolean;
  configSaving: boolean;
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
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearStatus, setClearStatus] = useState("");
  const [clearError, setClearError] = useState("");
  const [action, setAction] = useState<"save" | "extract" | "delete">();
  const [clearing, setClearing] = useState(false);
  const extractionRevision = useRef(0);
  const busy = !!action || clearing;
  const clearDisabled = clearing || action === "save" || action === "delete";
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
    void commands.listMemoryEpisodesPage(pageSize, offset).then((next) => {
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
  }, [active, importRevision, offset, pageRefresh]);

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
    setEpisodeError("");
    setEpisodeStatus("正在从最近对话提取记忆…");
    try {
      await commands.extractMemoryFromRecent();
      if (revision !== extractionRevision.current) return;
      setProfileRefresh((value) => value + 1);
      goToPage(0);
      setEpisodeStatus("记忆提取已完成。");
    } catch (error) {
      if (revision !== extractionRevision.current) return;
      setEpisodeStatus("");
      setEpisodeError(`提取失败。${errorMessage(error)}`);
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
      const deleted = await commands.deleteMemoryEpisode(id);
      setPage((current) => {
        if (!current || !current.items.some((item) => item.id === id)) return current;
        const total = Math.max(0, current.total - 1);
        return { ...current, items: current.items.filter((item) => item.id !== id), total, atCapacity: total >= current.capacityLimit };
      });
      refreshEpisodes();
      setEpisodeStatus(deleted ? "已删除这条经历。" : "这条经历已不存在。");
    } catch (error) {
      setEpisodeError(`删除失败。${errorMessage(error)}`);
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
      await commands.clearChatHistory();
      if (action === "extract") {
        extractionRevision.current++;
        setAction(undefined);
        setEpisodeStatus("");
        setEpisodeError("");
        setProfileRefresh((value) => value + 1);
        refreshEpisodes();
      }
      setConfirmClear(false);
      setClearStatus("已清空近期对话和续聊摘要。");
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
      <section className={panel} aria-labelledby="auto-memory-heading">
        <h2 id="auto-memory-heading" className="font-semibold">自动提取长期记忆</h2>
        <label className="inline-flex w-fit justify-self-start cursor-pointer items-center gap-2">
          <input type="checkbox" checked={autoExtractMemory ?? false} disabled={autoExtractMemory === undefined || configSaving}
            aria-describedby="auto-memory-description"
            onChange={(event) => void onAutoExtractChange(event.target.checked, setConfigStatus)} />
          从日常聊天自动提取
        </label>
        <p id="auto-memory-description" className="text-slate-600">默认关闭。开启后，应用会调用当前对话模型，从新的日常聊天中提取长期档案和经历。关闭时仍可手动提取。</p>
        {configStatus && <p role="status">{configStatus}</p>}
      </section>

      <section className={panel} aria-labelledby="session-summary-heading">
        <h2 id="session-summary-heading" className="font-semibold">本地续聊摘要</h2>
        <p className="text-slate-600">跨重启续聊的摘要由当前对话模型生成，仅保存在本地数据库。这里或桌宠的「清空上下文」都能清除近期对话原文和续聊摘要，已保存的长期档案和经历会保留。</p>
        {confirmClear ? (
          <fieldset className="space-y-2 rounded-lg border border-red-200 bg-red-50 p-3">
            <legend className="px-1 font-medium text-red-900">确认清空近期对话和续聊摘要？</legend>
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
        }}>清空近期对话和摘要</button>}
        {clearStatus && <p role="status">{clearStatus}</p>}
        {clearError && <p role="alert" className="break-words text-red-800">{clearError}</p>}
      </section>

      <section className={panel} aria-labelledby="memory-heading">
        <h2 id="memory-heading" className="font-semibold">长期记忆与人格画像</h2>
        <form className="space-y-3" onSubmit={(event) => void save(event)}>
          <fieldset className="grid gap-3 sm:grid-cols-2" disabled={!draft || busy}>
            <label className="grid gap-1">用户称呼
              <input className={fieldStyle} value={draft?.userName ?? ""} onChange={(event) => change("userName", event.target.value)} />
            </label>
            <label className="grid gap-1">目标 JLPT 等级
              <select className={fieldStyle} value={draft?.jlptTarget ?? ""} onChange={(event) => change("jlptTarget", event.target.value)}>
                <option value="">未设置</option>
                {draft?.jlptTarget && !levels.includes(draft.jlptTarget) && <option value={draft.jlptTarget}>{draft.jlptTarget}</option>}
                {levels.map((level) => <option key={level} value={level}>{level}</option>)}
              </select>
            </label>
            <label className="grid gap-1">兴趣（每行一项）
              <textarea className={fieldStyle} rows={3} value={draft?.interests ?? ""} onChange={(event) => change("interests", event.target.value)} />
            </label>
            <label className="grid gap-1">备注（每行一项）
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
          <button type="submit" className={primaryButton} disabled={!dirty || busy || !!editor?.conflicts.length}>
            {action === "save" ? "正在保存…" : "保存记忆档案"}
          </button>
        </form>
        {!editor && !profileReadError && <p role="status">正在读取记忆档案…</p>}
        {profileStatus && <p role="status">{profileStatus}</p>}
        {profileError && <p role="alert" className="break-words text-red-800">{profileError}</p>}
        {profileReadError && <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="break-words text-red-800">读取档案失败。{profileReadError}</p>
          <button type="button" className={secondaryButton} disabled={busy}
            onClick={() => setProfileRefresh((value) => value + 1)}>重新读取档案</button>
        </div>}
      </section>

      <section className={panel} aria-labelledby="episodes-heading">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 id="episodes-heading" className="font-semibold">记忆经历</h2>
          <button type="button" className={secondaryButton} disabled={busy}
            onClick={() => void extract()}>从最近对话提取记忆</button>
        </div>
        <p className="text-slate-600">删除经历后，如果同一话题仍在近期对话或续聊摘要中，可以清空近期对话一并移除。</p>
        {page?.atCapacity && <p className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-amber-950">
          自动记忆经历已达 {page.capacityLimit} 条上限，删除旧条目并腾出空间后可继续自动新增。
        </p>}
        {episodeStatus && <p role="status">{episodeStatus}</p>}
        {episodeError && <p role="alert" className="break-words text-red-800">{episodeError}</p>}
        {pageLoading && <p role="status">正在读取记忆经历…</p>}
        {pageError && <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="break-words text-red-800">读取经历失败。{pageError}</p>
          <button type="button" className={secondaryButton} disabled={busy} onClick={refreshEpisodes}>重新读取经历</button>
        </div>}
        {page && (page.items.length ? (
          <ul ref={episodeList} className="max-h-80 divide-y divide-slate-100 overflow-auto">
            {page.items.map((episode, index) => (
              <li key={episode.id} className="flex items-start justify-between gap-3 py-2">
                <div className="min-w-0 space-y-0.5 break-words">
                  {episode.createdAtMs !== null && <time className="text-slate-600">{new Date(episode.createdAtMs).toLocaleString()}</time>}
                  <p className="whitespace-pre-wrap">{episode.summary}</p>
                  {episode.tags.length > 0 && <p className="text-slate-600">{episode.tags.join(" · ")}</p>}
                </div>
                <button type="button" className={`${dangerButton} shrink-0`} disabled={busy || pageLoading}
                  aria-label={`删除第 ${page.offset + index + 1} 条经历`} onClick={() => void removeEpisode(episode.id)}>删除</button>
              </li>
            ))}
          </ul>
        ) : !pageLoading && page.total === 0 && <p>暂无记忆经历。</p>)}
        {page && (pages > 1 || page.offset > 0) && (
          <nav aria-label="记忆经历分页" className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-200 pt-3">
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
    </div>
  );
}
