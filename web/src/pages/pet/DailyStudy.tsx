import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import {
  commands,
  type AppMode,
  type PatternAnswerResult_Serialize,
  type PatternDailyBatch,
  type PatternEntry,
  type RubySpan,
  type VocabAnswerRequest_Serialize,
  type VocabAnswerResult_Serialize,
  type VocabDailyBatch_Serialize,
  type VocabDrillMode,
  type VocabSkill,
  type WordProgress_Serialize,
} from "../../bindings";
import { errorMessage } from "../../errors";
import { JapaneseText } from "./JapaneseText";

export type StudyMode = Extract<AppMode, "vocab" | "pattern">;

type Batch =
  | { mode: "vocab"; data: VocabDailyBatch_Serialize }
  | { mode: "pattern"; data: PatternDailyBatch };

type VocabFeedback = {
  mode: "vocab";
  result: VocabAnswerResult_Serialize;
  submitted: string;
  fromVoice: boolean;
  retryReading: boolean;
  queuedConsolidation: boolean;
};
type Feedback = VocabFeedback | { mode: "pattern"; result: PatternAnswerResult_Serialize };
type StudyAction = "answer" | "skip" | "accept" | "confirm";
type VocabResume = Pick<VocabDailyBatch_Serialize, "dateKey" | "items" | "completedCount">;

const drillModes = {
  smartCycle: "智能四步", readOnly: "仅练读", writeOnly: "仅练写", listenOnly: "仅练听", speakOnly: "仅练说",
} satisfies Record<VocabDrillMode, string>;
const skillLabels = {
  read: "读", write: "写", listen: "听", speak: "说",
} satisfies Record<VocabSkill, string>;
const skillsByStage: readonly VocabSkill[] = ["read", "write", "listen", "speak"];

function sameVocabCard(a: WordProgress_Serialize, b: WordProgress_Serialize | undefined) {
  return b && a.word === b.word && a.isConsolidation === b.isConsolidation &&
    (!a.isConsolidation || a.activeSkill === b.activeSkill);
}

function resumeVocabBatch(batch: VocabDailyBatch_Serialize, local: VocabResume | undefined) {
  // The backend count excludes consolidation and some dedicated-drill attempts.
  const sameSession = local?.dateKey === batch.dateKey &&
    local.items.slice(0, local.completedCount).every((card, i) => sameVocabCard(card, batch.items[i]));
  const completedCount = Math.max(batch.completedCount, sameSession ? local.completedCount : 0);
  return { ...batch, completedCount: Math.min(batch.items.length, completedCount) };
}

export function useDailyStudy(mode: StudyMode | null) {
  const [batch, setBatch] = useState<Batch>();
  const [index, setIndex] = useState(0);
  const [answer, setAnswer] = useState("");
  const [feedback, setFeedback] = useState<Feedback>();
  const [failure, setFailure] = useState("");
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [reload, setReload] = useState(0);
  const [drillMode, setDrillMode] = useState<VocabDrillMode>("smartCycle");
  const [noSpeakingPreference, setNoSpeakingPreference] = useState<boolean | null>(null);
  const [savingPreference, setSavingPreference] = useState(false);
  const [hintedCard, setHintedCard] = useState<string>();
  const pending = useRef(false);
  const preferencePending = useRef(false);
  const revision = useRef(0);
  const vocabResume = useRef<VocabResume>(undefined);
  const requestedDrill = mode === "vocab" ? drillMode : null;
  const requestedNoSpeaking = mode === "vocab" ? noSpeakingPreference : null;

  useEffect(() => {
    if (mode !== "vocab" && noSpeakingPreference !== null) setNoSpeakingPreference(null);
  }, [mode, noSpeakingPreference]);

  useLayoutEffect(() => {
    const request = ++revision.current;
    setBatch(undefined);
    setAnswer("");
    setFeedback(undefined);
    setFailure("");
    setLoading(!!mode);
    if (!mode) return;
    const load: Promise<Batch> = mode === "vocab"
      ? commands.getVocabDailyBatch(requestedDrill, requestedNoSpeaking).then((data) => ({ mode, data }))
      : commands.getPatternDailyBatch().then((data) => ({ mode, data }));
    void load.then((loaded) => {
      if (request !== revision.current) return;
      if (loaded.mode === "vocab") {
        const data = resumeVocabBatch(loaded.data, vocabResume.current);
        vocabResume.current = data;
        setIndex(data.completedCount);
        setBatch({ mode: "vocab", data });
      } else {
        setIndex(loaded.data.completedCount);
        setBatch(loaded);
      }
    }).catch((error) => {
      if (request === revision.current) setFailure(errorMessage(error));
    }).finally(() => {
      if (request === revision.current) setLoading(false);
    });
    return () => { revision.current++; };
  }, [mode, reload, requestedDrill, requestedNoSpeaking]);

  const current = batch?.mode === mode ? batch : undefined;
  const word = current?.mode === "vocab" ? current.data.items[index] : undefined;
  const pattern = current?.mode === "pattern" ? current.data.items[index] : undefined;
  const cardKey = word ? JSON.stringify([current?.data.dateKey, index, word.word, word.isConsolidation]) : undefined;
  const usedHint = cardKey !== undefined && cardKey === hintedCard;
  const readRetry = word && feedback?.mode === "vocab" && feedback.retryReading ? feedback : undefined;
  const attempted = (word || pattern) && !readRetry ? feedback : undefined;
  const noSpeakingMode = noSpeakingPreference ?? (current?.mode === "vocab" && current.data.noSpeakingMode);

  function changeDrillMode(value: VocabDrillMode) {
    if (mode === "vocab" && !pending.current && !preferencePending.current) setDrillMode(value);
  }

  async function changeNoSpeakingMode(value: boolean) {
    if (current?.mode !== "vocab" || value === noSpeakingMode || pending.current || preferencePending.current) return;
    const request = revision.current;
    preferencePending.current = true;
    setSavingPreference(true);
    setFailure("");
    try {
      const latest = await commands.getConfig();
      const saved = await commands.updateConfig({
        ...latest,
        petUi: { ...latest.petUi, vocabNoSpeakingMode: value },
      }, "petUi");
      if (request === revision.current) setNoSpeakingPreference(saved.petUi.vocabNoSpeakingMode);
    } catch (error) {
      if (request === revision.current) setFailure(errorMessage(error));
    } finally {
      preferencePending.current = false;
      setSavingPreference(false);
    }
  }

  async function submit(action: StudyAction, input?: { text: string; fromVoice: boolean }) {
    if (pending.current || preferencePending.current || !current) return;
    const forceAccept = action === "accept";
    const giveUp = action === "skip";
    const confirm = action === "confirm";
    const silentReading = word?.activeSkill === "read" && noSpeakingMode;
    const accepted = forceAccept && attempted?.mode === "vocab" ? attempted : undefined;
    if (forceAccept ? word?.activeSkill !== "listen" || !accepted?.submitted || accepted.result.correct : attempted) return;
    if ((giveUp && !word) || (confirm && !silentReading) || (silentReading && action === "answer")) return;
    const text = giveUp ? "" : confirm ? "__confirm__" : (accepted?.submitted ?? input?.text ?? answer).trim();
    if (!text && !giveUp) return;
    if (!word && !pattern) return;

    const request = revision.current;
    pending.current = true;
    setSubmitting(true);
    setFailure("");
    try {
      const completedCount = Math.max(current.data.completedCount, index + 1);
      if (current.mode === "vocab" && word) {
        const fromVoice = accepted?.fromVoice ?? input?.fromVoice ?? false;
        const answerRequest: VocabAnswerRequest_Serialize = {
          word: word.word, userAnswer: text, forceAccept, skill: word.activeSkill,
          drillMode: current.data.drillMode, usedHint, giveUp, isConsolidation: word.isConsolidation,
          noSpeakingMode: current.data.noSpeakingMode, fromVoice,
        };
        const result = await commands.submitVocabAnswer(answerRequest);
        const retryReading = word.activeSkill === "read" && !giveUp && !result.correct && !result.srsSettled;
        const retryCard = { ...result.updated, isConsolidation: true, activeSkill: word.activeSkill,
          posHint: result.updated.posHint ?? word.posHint };
        const items = result.queuedConsolidation && !current.data.items.some((card) => sameVocabCard(retryCard, card))
          ? [...current.data.items, retryCard] : current.data.items;
        const data = { ...current.data, completedCount: retryReading ? current.data.completedCount : completedCount, items };
        vocabResume.current = data;
        if (request !== revision.current) return;
        setFeedback({ mode: "vocab", result, submitted: text, fromVoice, retryReading,
          queuedConsolidation: result.queuedConsolidation || !!accepted?.queuedConsolidation });
        setBatch({ mode: "vocab", data });
      } else if (current.mode === "pattern" && pattern) {
        const result = await commands.submitPatternAnswer({ patternId: pattern.id, userSentenceJp: text });
        if (request !== revision.current) return;
        setFeedback({ mode: "pattern", result });
        setBatch({ ...current, data: { ...current.data, completedCount } });
      }
    } catch (error) {
      if (request === revision.current) setFailure(errorMessage(error));
    } finally {
      pending.current = false;
      setSubmitting(false);
    }
  }

  return {
    mode, batch: current?.data, word, pattern, answer, setAnswer, feedback: attempted, readRetry, failure, loading, submitting, submit,
    cardKey, usedHint, revealHint: () => setHintedCard(cardKey), drillMode, changeDrillMode,
    noSpeakingMode, changeNoSpeakingMode, savingPreference,
    retry: () => setReload((value) => value + 1),
    next: () => {
      if (!attempted || pending.current) return;
      setIndex(index + 1);
      setAnswer("");
      setFeedback(undefined);
      setFailure("");
    },
  };
}

export type StudySpeechOptions = { mode?: StudyMode; instructionOverride?: string; expectedRuby?: RubySpan[]; speedScale?: number };
export type StudyVoiceMode = "jpKana" | "zhMeaning";

type StudyCardProps = {
  study: ReturnType<typeof useDailyStudy>;
  blocked: boolean;
  speak: (text: string, options?: StudySpeechOptions) => void;
  speaking?: boolean;
  furigana?: boolean;
  themeStyle?: CSSProperties;
  onVoiceStudyAnswer?: (studyMode: StudyVoiceMode) => Promise<string | null>;
  voiceBusy?: boolean;
};

function stageName(stage: number) {
  if (stage === 5) return "长期复习";
  const skill = skillsByStage[stage - 1];
  return skill ? `第${stage}阶·${skillLabels[skill]}` : `第${stage}阶`;
}

function VocabFeedbackCard({ feedback }: { feedback: VocabFeedback }) {
  const { result, queuedConsolidation } = feedback;
  const { word, reading, glossZh } = result.updated;
  return (
    <div className="pet-study-feedback" role="status">
      <p>{result.feedbackZh}</p>
      {result.showReviewCard && <div className="pet-study-review" role="group" aria-label="复盘卡">
        <p><strong lang="ja">{word}</strong> <span lang="ja">{reading}</span></p>
        <p className="pet-translation">{glossZh}</p>
        <p className="pet-study-muted">{result.nextStage < result.previousStage
          ? `阶段回退 · ${stageName(result.previousStage)} → ${stageName(result.nextStage)}`
          : `阶段保持 · ${stageName(result.nextStage)}`}</p>
      </div>}
      {queuedConsolidation && <p className="pet-study-queue-note">已加入本轮末尾巩固</p>}
    </div>
  );
}

async function spokenKana(text: string) {
  const clean = (value: string) => value.normalize("NFKC").replace(/[\s\p{P}]/gu, "");
  const isKana = (value: string) => /^[\p{Script=Hiragana}\p{Script=Katakana}ー]+$/u.test(value);
  const input = clean(text);
  if (!input || isKana(input)) return input;
  const spans = await commands.furiganaJp(text);
  const reading = clean(spans.map((span) => span.reading || span.text).join(""));
  return isKana(reading) ? reading : "";
}

function VocabStudyCard({ study, blocked, speak, speaking = false, onVoiceStudyAnswer, voiceBusy = false }: StudyCardProps) {
  const { batch, word, readRetry, noSpeakingMode, usedHint, submitting, savingPreference } = study;
  const feedback = study.feedback?.mode === "vocab" ? study.feedback : undefined;
  const [capturing, setCapturing] = useState(false);
  const [voiceStatus, setVoiceStatus] = useState("");
  const active = useRef(false);
  const pendingVoice = useRef(false);
  useLayoutEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);

  const busy = blocked || voiceBusy || capturing || submitting || savingPreference;
  const skill = word?.activeSkill;
  const silentReading = skill === "read" && noSpeakingMode;
  const canUseVoice = !!onVoiceStudyAnswer && (skill === "listen" || (!noSpeakingMode && (skill === "read" || skill === "speak")));

  async function capture(voiceMode: StudyVoiceMode) {
    if (!onVoiceStudyAnswer || pendingVoice.current || busy || speaking) return;
    pendingVoice.current = true;
    setCapturing(true);
    setVoiceStatus("");
    try {
      const recorded = (await onVoiceStudyAnswer(voiceMode))?.trim();
      if (!active.current) return;
      const text = recorded && voiceMode === "jpKana" ? await spokenKana(recorded) : recorded;
      if (!active.current) return;
      if (!text) {
        setVoiceStatus("没有识别到有效答案，请重试或手动输入。本次不计错。");
        return;
      }
      study.setAnswer(text);
      await study.submit("answer", { text, fromVoice: true });
    } catch (error) {
      if (active.current) setVoiceStatus(`收音或识别失败，本次不计错。${errorMessage(error)}`);
    } finally {
      pendingVoice.current = false;
      if (active.current) setCapturing(false);
    }
  }

  const visibleFeedback = feedback ?? readRetry;
  return <>
    <div className="pet-study-actions pet-study-toolbar">
      {batch && <p className="pet-card-label">今日进度 {batch.completedCount} / {batch.items.length}</p>}
      <select aria-label="专项模式" value={study.drillMode} disabled={busy || study.loading}
        onChange={(event) => study.changeDrillMode(event.target.value as VocabDrillMode)}>
        {Object.entries(drillModes).map(([mode, label]) => <option key={mode} value={mode}>{label}</option>)}
      </select>
      <label className="inline-flex w-fit justify-self-start items-center gap-2 cursor-pointer">
        <input type="checkbox" checked={noSpeakingMode} disabled={busy || !batch}
          onChange={(event) => void study.changeNoSpeakingMode(event.target.checked)} />
        免开口模式
      </label>
    </div>
    {word && skill && <>
      <div className="pet-study-actions">
        <span className="pet-study-badge">{stageName(word.masteryStage)}{skillsByStage[word.masteryStage - 1] !== skill
          && ` · 本题${skillLabels[skill]}`}</span>
        {word.isConsolidation && <strong className="pet-study-queue-note">轮末巩固（仅巩固不升阶）</strong>}
      </div>
      {(skill === "read" || skill === "write") && <strong className="pet-study-word" lang="ja">{word.word}</strong>}
      {(skill === "read" || (usedHint && (skill === "write" || skill === "speak"))) && (
        <p className="pet-study-muted" lang="ja">{skill === "speak" ? `${word.word}（${word.reading}）` : word.reading}</p>
      )}
      {(skill === "read" || skill === "speak") && <p className="pet-translation">{word.glossZh}</p>}
      {skill === "listen" && word.posHint && <p className="pet-study-muted">提示 · {word.posHint}</p>}
      {(skill === "read" || skill === "listen") && <div className="pet-study-actions">
        <button type="button" disabled={busy || speaking} onClick={() => speak(word.word, {
          mode: "vocab",
          expectedRuby: word.reading && word.reading !== word.word ? [{ text: word.word, reading: word.reading }] : undefined,
        })}>
          {skill === "read" ? "播放示范音" : "播放题目"}
        </button>
        {skill === "listen" && <button type="button" disabled={busy || speaking}
          onClick={() => speak(word.word, {
            mode: "vocab",
            speedScale: 0.75,
            expectedRuby: word.reading && word.reading !== word.word ? [{ text: word.word, reading: word.reading }] : undefined,
          })}>0.75× 慢速重播</button>}
      </div>}
      {visibleFeedback && <VocabFeedbackCard feedback={visibleFeedback} />}
      {feedback ? <div className="pet-study-actions">
        {skill === "listen" && !feedback.result.correct && feedback.submitted && (
          <button type="button" disabled={busy} onClick={() => void study.submit("accept")}>意思相近，算我答对</button>
        )}
        <button type="button" disabled={busy} onClick={study.next}>下一题</button>
      </div> : <>
        {skill === "read" && <p className="pet-study-muted">{silentReading ? "听示范音，跟着默读后确认。" : "跟读示范音，或手动输入假名。"}</p>}
        {skill === "speak" && <p className="pet-study-muted">{noSpeakingMode ? "请手写日语假名。" : "用日语说出答案，也可手动输入假名。"}</p>}
        {silentReading ? <div className="pet-study-actions">
          <button type="button" disabled={busy} onClick={() => void study.submit("confirm")}>已记住，进入下一阶</button>
        </div> : <form className="pet-study-actions" onSubmit={(event) => {
          event.preventDefault();
          if (!busy) { setVoiceStatus(""); void study.submit("answer"); }
        }}>
          <input className="pet-study-answer" type="text" aria-label={skill === "listen" ? "中文意思" : "假名答案"}
            placeholder={skill === "listen" ? "输入中文意思" : "输入假名"} lang={skill === "listen" ? "zh" : "ja"}
            value={study.answer} disabled={busy} onChange={(event) => { setVoiceStatus(""); study.setAnswer(event.target.value); }} />
          <button type="submit" disabled={busy || !study.answer.trim()}>提交</button>
          {canUseVoice && <button type="button" className={skill !== "listen" ? "pet-study-primary" : undefined} disabled={busy || speaking}
            onClick={() => void capture(skill === "listen" ? "zhMeaning" : "jpKana")}>
            {skill === "listen" ? "语音答中文" : skill === "read" ? "语音跟读" : "语音答日语"}
          </button>}
          {(skill === "write" || skill === "speak") && !usedHint && (
            <button type="button" disabled={busy} onClick={study.revealHint}>看提示</button>
          )}
        </form>}
        <div className="pet-study-actions"><button type="button" disabled={busy}
          onClick={() => { setVoiceStatus(""); void study.submit("skip"); }}>跳过</button></div>
        {(voiceStatus || capturing) && <p role="status">{capturing ? "正在等待语音答案…" : voiceStatus}</p>}
      </>}
    </>}
  </>;
}

function PatternStudyCard({ pattern, furigana, study, blocked, speaking = false, speak }: StudyCardProps & { pattern: PatternEntry }) {
  const label = pattern.pattern.match(/^(.+?)\s*([（(][^（）()]+[）)])$/u);
  const feedback = study.feedback?.mode === "pattern" ? study.feedback.result : undefined;
  const corrected = feedback?.correctedJp;
  return <>
    <div className="pet-study-actions">
      <strong><span lang="ja">{label?.[1] ?? pattern.pattern}</span>{label && <span className="pet-study-pattern-note" lang="zh">{label[2]}</span>}</strong>
      <button type="button" disabled={blocked || speaking}
        onClick={() => speak(pattern.patternSpeechText || pattern.pattern, {
          mode: "pattern",
          instructionOverride: `Pronounce the Japanese grammar pattern "${pattern.pattern}" clearly (example: ${pattern.exampleJp}). ` +
            "Read topic particle は as wa, direction particle へ as e, and object particle を as o.",
        })}>朗读句型</button>
    </div>
    <p className="pet-translation">{pattern.jlptLevel} · {pattern.glossZh}</p>
    {pattern.exampleJp.trim() && <div className="pet-study-actions">
      <p className="pet-study-example"><JapaneseText text={pattern.exampleJp} ruby={pattern.exampleRuby} showFurigana={furigana ?? true} /></p>
      <button type="button" disabled={blocked || speaking}
        onClick={() => speak(pattern.exampleJp, { mode: "pattern", expectedRuby: pattern.exampleRuby })}>朗读例句</button>
    </div>}
    {pattern.exampleZh && <p className="pet-translation">{pattern.exampleZh}</p>}
    {feedback && <div className="pet-study-feedback">
      <div role="status">
        <p><strong>{feedback.passed ? "通过" : "未通过"}</strong> · {feedback.feedbackZh}</p>
        {corrected && <p lang="ja">{corrected}</p>}
      </div>
      <div className="pet-study-actions">
        {corrected && <button type="button" disabled={blocked || speaking} onClick={() => speak(corrected)}>朗读修改句</button>}
        <button type="button" disabled={blocked} onClick={study.next}>下一题</button>
      </div>
    </div>}
  </>;
}

export function DailyStudyCard(props: StudyCardProps) {
  const { study, themeStyle } = props;
  const { mode, batch, word, pattern, failure, loading, submitting } = study;
  return (
    <section className="pet-study" style={themeStyle} aria-label={mode === "vocab" ? "单词练习" : mode === "pattern" ? "句型练习" : "每日练习"}>
      {mode === "vocab" && <VocabStudyCard key={study.cardKey} {...props} />}
      {mode === "pattern" && batch && <p className="pet-card-label">今日进度 {batch.completedCount} / {batch.totalTarget}</p>}
      {pattern && <PatternStudyCard {...props} pattern={pattern} />}
      {submitting && <p role="status">{pattern ? "判分中…" : "保存答案中…"}</p>}
      {failure && <p className="pet-study-error" role="alert">{failure}</p>}
      {loading && <p role="status">正在加载每日练习…</p>}
      {!loading && !batch && failure && <button type="button" onClick={study.retry}>重试</button>}
      {batch && !word && !pattern && <p>{batch.items.length ? "本批练习已完成。" : "今天没有待练题目。"}</p>}
    </section>
  );
}
