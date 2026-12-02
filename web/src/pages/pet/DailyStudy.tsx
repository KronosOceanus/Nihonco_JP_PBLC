import { useEffect, useRef, useState } from "react";
import {
  commands,
  type AppMode,
  type PatternAnswerResult_Serialize,
  type PatternDailyBatch,
  type VocabAnswerResult_Serialize,
  type VocabDailyBatch_Serialize,
} from "../../bindings";
import { errorMessage } from "../../errors";

export type StudyMode = Extract<AppMode, "vocab" | "pattern">;

type Batch =
  | { mode: "vocab"; data: VocabDailyBatch_Serialize }
  | { mode: "pattern"; data: PatternDailyBatch };

type Feedback =
  | { mode: "vocab"; result: VocabAnswerResult_Serialize; submitted: string }
  | { mode: "pattern"; result: PatternAnswerResult_Serialize };

export function useDailyStudy(mode: StudyMode | null) {
  const [batch, setBatch] = useState<Batch>();
  const [index, setIndex] = useState(0);
  const [answer, setAnswer] = useState("");
  const [feedback, setFeedback] = useState<Feedback>();
  const [failure, setFailure] = useState("");
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [reload, setReload] = useState(0);
  const pending = useRef(false);

  useEffect(() => {
    if (!mode) return;
    let active = true;
    setBatch(undefined);
    setAnswer("");
    setFeedback(undefined);
    setFailure("");
    setLoading(true);
    const request: Promise<Batch> = mode === "vocab"
      ? commands.getVocabDailyBatch(null, null).then((data) => ({ mode, data }))
      : commands.getPatternDailyBatch().then((data) => ({ mode, data }));
    void request.then((loaded) => {
      if (!active) return;
      // This window submits the daily batch in order. Resume at the next unanswered item.
      setIndex(loaded.data.completedCount);
      setBatch(loaded);
    }).catch((error) => {
      if (active) setFailure(errorMessage(error));
    }).finally(() => {
      if (active) setLoading(false);
    });
    return () => { active = false; };
  }, [mode, reload]);

  const current = batch?.mode === mode ? batch : undefined;
  const word = current?.mode === "vocab" ? current.data.items[index] : undefined;
  const pattern = current?.mode === "pattern" ? current.data.items[index] : undefined;
  const attempted = word || pattern ? feedback : undefined;

  async function submit(action: "answer" | "skip" | "accept") {
    if (pending.current || !current) return;
    const forceAccept = action === "accept";
    const text = action === "skip" ? "" : forceAccept && attempted?.mode === "vocab"
      ? attempted.submitted : answer.trim();
    if ((action === "answer" && (!text || attempted)) || (action === "skip" && (!word || attempted)) ||
        (forceAccept && (!word || attempted?.mode !== "vocab" || attempted.result.correct || !text))) return;
    if (!word && !pattern) return;

    pending.current = true;
    setSubmitting(true);
    setFailure("");
    try {
      const completedCount = Math.max(current.data.completedCount, index + 1);
      if (current.mode === "vocab" && word) {
        const result = await commands.submitVocabAnswer({ word: word.word, userAnswer: text, forceAccept });
        setFeedback({ mode: "vocab", result, submitted: text });
        setBatch({ ...current, data: { ...current.data, completedCount } });
      } else if (current.mode === "pattern" && pattern) {
        const result = await commands.submitPatternAnswer({ patternId: pattern.id, userSentenceJp: text });
        setFeedback({ mode: "pattern", result });
        setBatch({ ...current, data: { ...current.data, completedCount } });
      }
    } catch (error) {
      setFailure(errorMessage(error));
    } finally {
      pending.current = false;
      setSubmitting(false);
    }
  }

  return {
    batch: current?.data, word, pattern, answer, setAnswer, feedback: attempted, failure, loading, submitting, submit,
    retry: () => setReload((value) => value + 1),
    next: () => {
      setIndex(index + 1);
      setAnswer("");
      setFeedback(undefined);
      setFailure("");
    },
  };
}

export function DailyStudyCard({ study, blocked, speak, speaking }: {
  study: ReturnType<typeof useDailyStudy>;
  blocked: boolean;
  speak: (text: string, options?: { mode?: "vocab" | "pattern"; instructionOverride?: string }) => void;
  speaking?: boolean;
}) {
  const { batch, word, pattern, feedback, failure, loading, submitting } = study;
  const updated = feedback?.mode === "vocab" ? feedback.result.updated : word;
  const corrected = feedback?.mode === "pattern" ? feedback.result.correctedJp : null;
  return (
    <section className="pet-study" aria-label={word ? "单词练习" : pattern ? "句型练习" : "每日练习"}>
      {batch && <p className="pet-card-label">今日进度 {batch.completedCount} / {batch.totalTarget}</p>}
      {word && (
        <>
          <div className="pet-study-actions">
            <strong lang="ja">{word.word}</strong>
            <button type="button" disabled={blocked || speaking} onClick={() => speak(word.word, { mode: "vocab" })}
              aria-label="朗读单词">朗读</button>
          </div>
          <p className="pet-translation"><span lang="ja">{word.reading}</span> · {word.jlptLevel ?? "未分级"} · {updated?.stage}</p>
        </>
      )}
      {pattern && (
        <>
          <div className="pet-study-actions">
            <strong lang="ja">{pattern.pattern}</strong>
            <button type="button" disabled={blocked || speaking}
              onClick={() => speak(pattern.patternSpeechText || pattern.pattern, {
                mode: "pattern",
                instructionOverride: `Pronounce the Japanese grammar pattern "${pattern.pattern}" clearly (example: ${pattern.exampleJp}). ` +
                  "Read topic particle は as wa, direction particle へ as e, and object particle を as o.",
              })}>
              朗读句型
            </button>
          </div>
          <p className="pet-translation">{pattern.jlptLevel} · {pattern.glossZh}</p>
          {pattern.exampleJp.trim() && (
            <div className="pet-study-actions">
              <p lang="ja">{pattern.exampleJp}</p>
              <button type="button" disabled={blocked || speaking} onClick={() => speak(pattern.exampleJp, { mode: "pattern" })}>
                朗读例句
              </button>
            </div>
          )}
          {pattern.exampleZh && <p className="pet-translation">{pattern.exampleZh}</p>}
        </>
      )}
      {submitting && <p role="status">{pattern ? "判分中…" : "保存答案中…"}</p>}
      {feedback && (
        <div className="pet-study-feedback">
          <div role="status">
            {feedback.mode === "vocab" ? (
              <>
                <p>{feedback.result.feedbackZh}</p>
                {updated?.glossZh && <p className="pet-translation">释义 · {updated.glossZh}</p>}
              </>
            ) : (
              <>
                <p><strong>{feedback.result.passed ? "通过" : "未通过"}</strong> · {feedback.result.feedbackZh}</p>
                {corrected && <p lang="ja">{corrected}</p>}
              </>
            )}
          </div>
          <div className="pet-study-actions">
            {feedback.mode === "vocab" && !feedback.result.correct && feedback.submitted && (
              <button type="button" disabled={blocked} onClick={() => void study.submit("accept")}>也算对</button>
            )}
            {corrected && <button type="button" disabled={blocked || speaking} onClick={() => speak(corrected)}>朗读修改句</button>}
            <button type="button" disabled={blocked} onClick={study.next}>下一题</button>
          </div>
        </div>
      )}
      {failure && <p className="pet-study-error" role="alert">{failure}</p>}
      {loading && <p role="status">正在加载每日练习…</p>}
      {!loading && !batch && failure && <button type="button" onClick={study.retry}>重试</button>}
      {batch && !word && !pattern && <p>{batch.items.length ? "本批练习已完成。" : "今天没有待练题目。"}</p>}
    </section>
  );
}
