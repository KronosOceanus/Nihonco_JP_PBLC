import { useEffect, useRef, useState, type FormEvent } from "react";
import { commands, type MemoryEpisode, type MemoryProfile_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";

const levels = ["N5", "N4", "N3", "N2", "N1"];
const field = "min-w-0 rounded border border-slate-300 px-2 py-1";
const button = "rounded-lg bg-teal-800 px-3 py-1.5 text-white disabled:opacity-40";
const lines = (value: string) => value.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);

function toDraft(profile: MemoryProfile_Serialize) {
  return {
    userName: profile.userName ?? "",
    jlptTarget: profile.jlptTarget ?? "",
    interests: profile.interests.join("\n"),
    notes: profile.notes.join("\n"),
  };
}

export function MemorySettings({ active, importRevision }: { active: boolean; importRevision: number }) {
  const [draft, setDraft] = useState<ReturnType<typeof toDraft>>();
  const [episodes, setEpisodes] = useState<MemoryEpisode[]>();
  const [status, setStatus] = useState("");
  const [failure, setFailure] = useState("");
  const [busy, setBusy] = useState(false);
  const dirty = useRef(false);
  const revision = useRef(0);

  useEffect(() => {
    if (!active) return;
    const request = ++revision.current;
    void Promise.all([commands.getMemoryProfile(), commands.listMemoryEpisodes(30)]).then(([profile, recent]) => {
      if (revision.current !== request) return;
      if (!dirty.current) setDraft(toDraft(profile));
      setEpisodes(recent);
      setFailure("");
    }).catch((error) => {
      if (revision.current === request) setFailure(errorMessage(error));
    });
    return () => { revision.current++; };
  }, [active, importRevision]);

  function change(fieldName: keyof ReturnType<typeof toDraft>, value: string) {
    if (!draft) return;
    dirty.current = true;
    setDraft({ ...draft, [fieldName]: value });
    setStatus("");
  }

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!draft || busy) return;
    revision.current++;
    setBusy(true);
    setFailure("");
    setStatus("");
    try {
      const profile = {
        userName: draft.userName.trim() || null,
        jlptTarget: draft.jlptTarget || null,
        interests: lines(draft.interests),
        notes: lines(draft.notes),
        updatedAtMs: Date.now(),
      };
      await commands.saveMemoryProfile(profile);
      dirty.current = false;
      setDraft(toDraft(profile));
      setStatus("已保存记忆档案。");
    } catch (error) {
      setFailure(errorMessage(error));
    } finally {
      setBusy(false);
    }
  }

  async function extract() {
    revision.current++;
    setBusy(true);
    setFailure("");
    setStatus("正在读取最近对话…");
    try {
      await commands.extractMemoryFromRecent();
      const [profile, recent] = await Promise.all([commands.getMemoryProfile(), commands.listMemoryEpisodes(30)]);
      if (!dirty.current) setDraft(toDraft(profile));
      setEpisodes(recent);
      setStatus("提取结束，已刷新记忆片段。");
    } catch (error) {
      setStatus("");
      setFailure(errorMessage(error));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="rounded-xl border border-slate-200 bg-white p-4 text-sm" aria-labelledby="memory-heading">
      <h2 id="memory-heading" className="mb-3 font-semibold">长期记忆与人格画像</h2>
      <form className="space-y-3" onSubmit={(event) => void save(event)}>
        <fieldset className="grid gap-3 sm:grid-cols-2" disabled={!draft || busy}>
          <label className="grid gap-1">用户称呼
            <input className={field} value={draft?.userName ?? ""} onChange={(event) => change("userName", event.target.value)} />
          </label>
          <label className="grid gap-1">目标 JLPT 等级
            <select className={field} value={draft?.jlptTarget ?? ""} onChange={(event) => change("jlptTarget", event.target.value)}>
              <option value="">未设置</option>
              {draft?.jlptTarget && !levels.includes(draft.jlptTarget) && <option value={draft.jlptTarget}>{draft.jlptTarget}</option>}
              {levels.map((level) => <option key={level} value={level}>{level}</option>)}
            </select>
          </label>
          <label className="grid gap-1">兴趣（每行一项）
            <textarea className={field} rows={3} value={draft?.interests ?? ""} onChange={(event) => change("interests", event.target.value)} />
          </label>
          <label className="grid gap-1">备注（每行一项）
            <textarea className={field} rows={3} value={draft?.notes ?? ""} onChange={(event) => change("notes", event.target.value)} />
          </label>
        </fieldset>
        <button type="submit" className={button} disabled={!draft || busy || !dirty.current}>保存记忆档案</button>
      </form>
      <div className="mt-4 space-y-3 border-t border-slate-200 pt-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="font-semibold">最近记忆片段</h3>
          <button type="button" className={field + " disabled:opacity-40"} disabled={busy || dirty.current}
            title={dirty.current ? "保存档案修改后即可提取" : undefined}
            onClick={() => void extract()}>从最近对话提取记忆</button>
        </div>
        {status && <p role="status">{status}</p>}
        {failure && <p role="alert" className="text-red-800">{failure}</p>}
        {episodes && (episodes.length ? (
          <ul className="max-h-80 divide-y divide-slate-100 overflow-auto">
            {episodes.map((episode) => (
              <li key={episode.id} className="break-words py-2">
                {episode.createdAtMs !== null && <time className="text-slate-600">{new Date(episode.createdAtMs).toLocaleString()}</time>}
                <p>{episode.summary}</p>
                {episode.tags.length > 0 && <p className="text-slate-600">{episode.tags.join(" · ")}</p>}
              </li>
            ))}
          </ul>
        ) : <p>暂无记忆片段。</p>)}
      </div>
    </section>
  );
}
