import { useEffect, useState } from "react";
import { commands, type PatternEntry, type WordbookPageDto_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";

const pageSize = 10;
const button = "rounded border border-slate-300 bg-white px-2 py-1 disabled:opacity-40";

export function StudyProgress({ active, importRevision }: { active: boolean; importRevision: number }) {
  const [view, setView] = useState<"words" | "patterns">("words");
  const [wordPage, setWordPage] = useState(0);
  const [patternPage, setPatternPage] = useState(0);
  const [words, setWords] = useState<WordbookPageDto_Serialize>();
  const [patterns, setPatterns] = useState<PatternEntry[]>();
  const [loading, setLoading] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<string>();
  const [deleting, setDeleting] = useState(false);
  const [failure, setFailure] = useState("");
  const [refresh, setRefresh] = useState(0);
  const showWords = view === "words";
  const page = showWords ? wordPage : patternPage;
  const setPage = showWords ? setWordPage : setPatternPage;
  const nextPage = showWords ? (words?.total ?? 0) > (page + 1) * pageSize : (patterns?.length ?? 0) > pageSize;

  useEffect(() => {
    if (!active) return;
    let current = true;
    setLoading(true);
    setFailure("");
    setPendingDelete(undefined);
    if (showWords) setWords(undefined);
    else setPatterns(undefined);
    const request = showWords
      ? commands.listWordbook(pageSize, page * pageSize).then((result) => {
        if (!current) return;
        const last = Math.max(0, Math.ceil((result.total ?? 0) / pageSize) - 1);
        if (page > last) setWordPage(last);
        else setWords(result);
      })
      : commands.listPatternProgress(pageSize + 1, page * pageSize).then((result) => {
        if (current) setPatterns(result);
      });
    void request.catch((error) => {
      if (current) setFailure(errorMessage(error));
    }).finally(() => {
      if (current) setLoading(false);
    });
    return () => { current = false; };
  }, [active, showWords, page, refresh, importRevision]);

  async function deleteWord(word: string) {
    setDeleting(true);
    setFailure("");
    try {
      await commands.deleteWordbookEntry(word);
      setRefresh((value) => value + 1);
    } catch (error) {
      setFailure(errorMessage(error));
    } finally {
      setPendingDelete(undefined);
      setDeleting(false);
    }
  }

  return (
    <section className="rounded-xl border border-slate-200 bg-white p-4 text-sm" aria-labelledby="progress-heading">
      <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
        <h2 id="progress-heading" className="font-semibold">词本与句型进度</h2>
        <button type="button" className={button} disabled={loading || deleting} onClick={() => setRefresh(refresh + 1)}>刷新进度</button>
      </div>
      <div className="mb-3 flex gap-2" role="group" aria-label="进度类别">
        <button type="button" className={button + " aria-pressed:border-teal-700 aria-pressed:bg-teal-50"}
          aria-pressed={showWords} disabled={deleting} onClick={() => setView("words")}>词本</button>
        <button type="button" className={button + " aria-pressed:border-teal-700 aria-pressed:bg-teal-50"}
          aria-pressed={!showWords} disabled={deleting} onClick={() => setView("patterns")}>句型</button>
      </div>
      {loading && <p role="status">正在读取…</p>}
      {failure && <p className="text-red-800" role="alert">{failure}</p>}
      {showWords && words && (
        words.items.length ? (
          <div className="max-h-[55vh] overflow-auto">
            <table className="w-full text-left [&_td]:px-2 [&_td]:py-2 [&_th]:px-2 [&_th]:py-2">
              <thead className="sticky top-0 bg-slate-50">
                <tr>{["单词", "读音", "中文释义", "阶段", "连击", "别名", "操作"].map((label) =>
                  <th key={label} scope="col" className={label === "操作" ? "w-28 whitespace-nowrap" : "whitespace-nowrap"}>{label}</th>)}</tr>
              </thead>
              <tbody className="divide-y divide-slate-100">
                {words.items.map((item) => (
                  <tr key={item.word}>
                    <td lang="ja" className="font-semibold">{item.word}</td>
                    <td lang="ja">{item.reading}</td>
                    <td>{item.glossZh}</td>
                    <td>{item.stage}</td>
                    <td>{item.streak}</td>
                    <td className="break-words">{item.alts.join("、") || "—"}</td>
                    <td>
                      {pendingDelete === item.word ? (
                        <div className="flex gap-1 whitespace-nowrap">
                          <button type="button" className={button + " text-red-800"} disabled={deleting}
                            aria-label={`确认删除 ${item.word}`} onClick={() => void deleteWord(item.word)}>确认</button>
                          <button type="button" className={button} disabled={deleting}
                            onClick={() => setPendingDelete(undefined)}>取消</button>
                        </div>
                      ) : (
                        <button type="button" className={button + " text-red-800"} disabled={deleting}
                          aria-label={`删除 ${item.word}`} onClick={() => setPendingDelete(item.word)}>删除</button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : <p>词本还没有记录。</p>
      )}
      {!showWords && patterns && (
        patterns.length ? (
          <ul className="divide-y divide-slate-100">
            {patterns.slice(0, pageSize).map((item) => (
              <li key={item.id} className="py-2">
                <p><strong lang="ja">{item.pattern}</strong> · {item.jlptLevel} · 连击 {item.streak}</p>
                <p>{item.glossZh}</p>
                <p lang="ja" className="text-slate-600">{item.exampleJp}</p>
              </li>
            ))}
          </ul>
        ) : <p>还没有句型练习记录。</p>
      )}
      <div className="mt-4 flex flex-wrap items-center gap-3">
        <button type="button" className={button} disabled={loading || deleting || page === 0}
          onClick={() => setPage(page - 1)}>上一页</button>
        <span>第 {page + 1} 页{showWords && words ? ` · 共 ${words.total} 词` : ""}</span>
        <button type="button" className={button} disabled={loading || deleting || !nextPage}
          onClick={() => setPage(page + 1)}>下一页</button>
      </div>
    </section>
  );
}
