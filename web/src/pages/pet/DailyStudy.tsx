import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type PointerEvent, type ReactNode } from "react";
import { cardBackdropVars, type CardBackdrop } from "../../theme/bubbleTheme";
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
  type VocabDailySlot,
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
  retryAnswer: boolean;
  queuedConsolidation: boolean;
};
type Feedback = VocabFeedback | { mode: "pattern"; result: PatternAnswerResult_Serialize };
type StudyAction = "answer" | "skip" | "accept" | "confirm";

const MIN_STUDY_FONT_PX = 11;

const drillModes = {
  smartCycle: "智能四步", readOnly: "仅练读", writeOnly: "仅练写", listenOnly: "仅练听", speakOnly: "仅练说",
} satisfies Record<VocabDrillMode, string>;
const skillLabels = {
  read: "读", write: "写", listen: "听", speak: "说",
} satisfies Record<VocabSkill, string>;
const skillToDrillMode: Record<VocabSkill, VocabDrillMode> = {
  read: "readOnly", write: "writeOnly", listen: "listenOnly", speak: "speakOnly",
};
const drillModeSkill: Partial<Record<VocabDrillMode, VocabSkill>> = {
  readOnly: "read", writeOnly: "write", listenOnly: "listen", speakOnly: "speak",
};
const skillsByStage: readonly VocabSkill[] = ["read", "write", "listen", "speak"];

function slotDone(slot: VocabDailySlot, skill: VocabSkill) {
  if (skill === "read") return slot.readDone;
  if (skill === "write") return slot.writeDone;
  if (skill === "listen") return slot.listenDone;
  return slot.speakDone;
}

function slotToReadCard(slot: VocabDailySlot, existing?: WordProgress_Serialize): WordProgress_Serialize {
  if (existing) return { ...existing, activeSkill: "read", isConsolidation: false };
  return {
    word: slot.word,
    reading: slot.reading,
    glossZh: slot.glossZh,
    jlptLevel: null,
    stage: "learning",
    streak: 0,
    intervalDays: 0,
    dueAtMs: 0,
    alts: [],
    masteryStage: 1,
    readOk: slot.readDone ? 1 : 0,
    writeOk: slot.writeDone ? 1 : 0,
    listenOk: slot.listenDone ? 1 : 0,
    speakOk: slot.speakDone ? 1 : 0,
    activeSkill: "read",
    posHint: null,
    isConsolidation: false,
  };
}

export function useDailyStudy(mode: StudyMode | null) {
  const [batch, setBatch] = useState<Batch>();
  const [index, setIndex] = useState(0);
  const [pickedReadWord, setPickedReadWord] = useState<string | null>(null);
  const [answer, setAnswer] = useState("");
  const [feedback, setFeedback] = useState<Feedback>();
  const [failure, setFailure] = useState("");
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [advancingDay, setAdvancingDay] = useState(false);
  const [reload, setReload] = useState(0);
  const [drillModePreference, setDrillModePreference] = useState<VocabDrillMode | null>(null);
  const [noSpeakingPreference, setNoSpeakingPreference] = useState<boolean | null>(null);
  const [savingPreference, setSavingPreference] = useState(false);
  const [hintedCard, setHintedCard] = useState<string>();
  const pending = useRef(false);
  const preferencePending = useRef(false);
  const revision = useRef(0);
  const requestedDrill = mode === "vocab" ? drillModePreference : null;
  const requestedNoSpeaking = mode === "vocab" ? noSpeakingPreference : null;

  useEffect(() => {
    if (mode !== "vocab") {
      if (noSpeakingPreference !== null) setNoSpeakingPreference(null);
      if (drillModePreference !== null) setDrillModePreference(null);
    }
  }, [mode, noSpeakingPreference, drillModePreference]);

  useLayoutEffect(() => {
    const request = ++revision.current;
    setBatch(undefined);
    setIndex(0);
    setPickedReadWord(null);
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
        setIndex(0);
        setBatch(loaded);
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
  const vocabBatch = current?.mode === "vocab" ? current.data : undefined;
  const drillMode: VocabDrillMode = drillModePreference ?? (vocabBatch?.drillMode ?? "smartCycle");
  const pickedSlot = vocabBatch && drillMode === "readOnly" && pickedReadWord
    ? vocabBatch.dailySlots.find((s) => s.word === pickedReadWord)
    : undefined;
  const word = vocabBatch
    ? (pickedSlot
      ? slotToReadCard(pickedSlot, vocabBatch.items.find((item) => item.word === pickedSlot.word))
      : vocabBatch.items[index])
    : undefined;
  const pattern = current?.mode === "pattern" ? current.data.items[index] : undefined;
  const cardKey = word
    ? JSON.stringify([vocabBatch?.dateKey, vocabBatch?.dayRound, drillMode, index, pickedReadWord, word.word, word.activeSkill, word.isConsolidation])
    : undefined;
  const usedHint = cardKey !== undefined && cardKey === hintedCard;
  const answerRetry = word && feedback?.mode === "vocab" && feedback.retryAnswer ? feedback : undefined;
  const attempted = (word || pattern) && !answerRetry ? feedback : undefined;
  const noSpeakingMode = noSpeakingPreference ?? (vocabBatch?.noSpeakingMode ?? false);

  function changeDrillMode(value: VocabDrillMode) {
    if (mode === "vocab" && !pending.current && !preferencePending.current) {
      setPickedReadWord(null);
      setDrillModePreference(value);
      void commands.patchPetUi({ vocabDrillMode: value }, null).catch(() => undefined);
    }
  }

  function selectReadWord(targetWord: string) {
    if (mode !== "vocab" || drillMode !== "readOnly" || pending.current) return;
    setPickedReadWord(targetWord);
    setAnswer("");
    setFeedback(undefined);
    setFailure("");
  }

  async function changeNoSpeakingMode(value: boolean) {
    if (current?.mode !== "vocab" || value === noSpeakingMode || pending.current || preferencePending.current) return;
    const request = revision.current;
    preferencePending.current = true;
    setSavingPreference(true);
    setFailure("");
    try {
      const saved = await commands.patchPetUi({ vocabNoSpeakingMode: value }, null);
      if (request === revision.current) setNoSpeakingPreference(saved.petUi.vocabNoSpeakingMode);
    } catch (error) {
      if (request === revision.current) setFailure(errorMessage(error));
    } finally {
      preferencePending.current = false;
      setSavingPreference(false);
    }
  }

  async function advanceDay() {
    if (current?.mode !== "vocab" || !current.data.canAdvanceDay || pending.current || preferencePending.current) return;
    const request = revision.current;
    pending.current = true;
    setAdvancingDay(true);
    setFailure("");
    try {
      const nextBatch = await commands.advanceVocabDay(drillMode, noSpeakingMode);
      if (request !== revision.current) return;
      setPickedReadWord(null);
      setIndex(0);
      setAnswer("");
      setFeedback(undefined);
      setBatch({ mode: "vocab", data: nextBatch });
    } catch (error) {
      if (request === revision.current) setFailure(errorMessage(error));
    } finally {
      pending.current = false;
      setAdvancingDay(false);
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
    if ((giveUp && !word) || (confirm && !silentReading)) return;
    if (word && action === "answer") {
      const voiceOnly = !noSpeakingMode && (word.activeSkill === "speak" || word.activeSkill === "read");
      if (voiceOnly !== Boolean(input?.fromVoice)) return;
    }
    const text = giveUp ? "" : confirm ? "__confirm__" : (accepted?.submitted ?? input?.text ?? answer).trim();
    if (!text && !giveUp) return;
    if (!word && !pattern) return;

    const request = revision.current;
    pending.current = true;
    setSubmitting(true);
    setFailure("");
    try {
      if (current.mode === "vocab" && word) {
        const fromVoice = accepted?.fromVoice ?? input?.fromVoice ?? false;
        const answerRequest: VocabAnswerRequest_Serialize = {
          word: word.word, userAnswer: text, forceAccept, skill: word.activeSkill,
          drillMode: current.data.drillMode, usedHint, giveUp, isConsolidation: word.isConsolidation,
          noSpeakingMode, fromVoice,
        };
        const result = await commands.submitVocabAnswer(answerRequest);
        const retryAnswer = result.allowRetry ||
          (word.activeSkill === "read" && !giveUp && !result.correct && !result.srsSettled && !result.showReviewCard);
        if (request !== revision.current) return;
        setFeedback({ mode: "vocab", result, submitted: text, fromVoice, retryAnswer,
          queuedConsolidation: result.queuedConsolidation || !!accepted?.queuedConsolidation });
        // Refresh backend counters & dailySlots while keeping the current card visible until "下一题".
        if (!retryAnswer) {
          const refreshed = await commands.getVocabDailyBatch(drillMode, noSpeakingMode);
          if (request !== revision.current) return;
          setBatch({
            mode: "vocab",
            data: {
              ...refreshed,
              // Keep the current card mounted while showing feedback; `next()` advances to the refreshed queue.
              items: current.data.items,
            },
          });
        }
      } else if (current.mode === "pattern" && pattern) {
        const completedCount = Math.max(current.data.completedCount, index + 1);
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

  async function next() {
    if (!attempted || pending.current) return;
    if (current?.mode === "vocab") {
      const request = revision.current;
      pending.current = true;
      setFailure("");
      try {
        const refreshed = await commands.getVocabDailyBatch(drillMode, noSpeakingMode);
        if (request !== revision.current) return;
        setPickedReadWord(null);
        setIndex(0);
        setAnswer("");
        setFeedback(undefined);
        setBatch({ mode: "vocab", data: refreshed });
      } catch (error) {
        if (request === revision.current) setFailure(errorMessage(error));
      } finally {
        pending.current = false;
      }
      return;
    }
    setIndex(index + 1);
    setAnswer("");
    setFeedback(undefined);
    setFailure("");
  }

  return {
    mode, batch: current?.data, vocabBatch, word, pattern, answer, setAnswer, feedback: attempted, answerRetry,
    failure, loading, submitting, advancingDay, submit, advanceDay, selectReadWord, pickedReadWord,
    cardKey, usedHint, revealHint: () => setHintedCard(cardKey), drillMode, changeDrillMode,
    noSpeakingMode, changeNoSpeakingMode, savingPreference,
    retry: () => setReload((value) => value + 1),
    next: () => { void next(); },
  };
}

export type StudySpeechOptions = { mode?: StudyMode; instructionOverride?: string; expectedRuby?: RubySpan[]; speedScale?: number };
export type StudyVoiceMode = "jpKana" | "jpSentence";
export type StudyVoiceState = "idle" | "starting" | "recording" | "processing";

type StudyCardProps = {
  study: ReturnType<typeof useDailyStudy>;
  blocked: boolean;
  speak: (text: string, options?: StudySpeechOptions) => void;
  speaking?: boolean;
  furigana?: boolean;
  themeStyle?: CSSProperties;
  backdrop?: CardBackdrop;
  studyVoiceState: StudyVoiceState;
  hardMuted?: boolean;
  onStartStudyVoice: (mode: StudyVoiceMode) => Promise<string | null>;
  onStopStudyVoice: () => void;
  onCancelStudyVoice: () => void;
  onClose?: () => void;
};

function stageName(stage: number) {
  if (stage === 5) return "长期复习";
  const skill = skillsByStage[stage - 1];
  return skill ? `第${stage}阶·${skillLabels[skill]}` : `第${stage}阶`;
}

function VocabFeedbackCard({ feedback, retry = false }: { feedback: VocabFeedback; retry?: boolean }) {
  const { result, queuedConsolidation } = feedback;
  const { word, reading, glossZh } = result.updated;
  const regressed = result.nextStage < result.previousStage;
  return (
    <div className="pet-study-feedback" role="status" data-result={retry ? "retry" : result.correct ? "ok" : "bad"}>
      <p className="pet-study-feedback-text">{result.feedbackZh}</p>
      {result.showReviewCard && <div className="pet-study-review" role="group" aria-label="复盘卡">
        <p className="pet-study-review-word"><strong lang="ja">{word}</strong> <span lang="ja">{reading}</span></p>
        <p className="pet-translation">{glossZh}</p>
        <p className="pet-study-muted pet-study-stage-change" data-trend={regressed ? "down" : "keep"}>{regressed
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

function StudyVoiceControls({ props, mode, label, disabled, actions }: {
  props: StudyCardProps; mode: StudyVoiceMode; label: string; disabled: boolean; actions?: ReactNode;
}) {
  const { study, studyVoiceState, onStartStudyVoice, onStopStudyVoice, onCancelStudyVoice } = props;
  const [status, setStatus] = useState("");
  const active = useRef(false);
  const pending = useRef(false);
  const cancelled = useRef(false);
  const gesture = useRef<{ pointerId: number; started: boolean; time: number } | null>(null);
  const cancelVoice = useRef(onCancelStudyVoice);
  useLayoutEffect(() => { cancelVoice.current = onCancelStudyVoice; });
  useLayoutEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
      if (pending.current) {
        cancelled.current = true;
        cancelVoice.current();
      }
    };
  }, []);

  const recording = studyVoiceState === "recording" || studyVoiceState === "starting";
  const processing = studyVoiceState === "processing";
  async function start() {
    if (pending.current || disabled || props.hardMuted) return;
    pending.current = true;
    cancelled.current = false;
    setStatus("");
    try {
      const recorded = (await onStartStudyVoice(mode))?.trim();
      if (!active.current || cancelled.current) return;
      const text = recorded && mode === "jpKana" ? await spokenKana(recorded) : recorded;
      if (!active.current || cancelled.current) return;
      if (text) {
        study.setAnswer(text);
        await study.submit("answer", { text, fromVoice: true });
      } else {
        setStatus("没有识别到有效答案，本次不计错。");
      }
    } catch (failure) {
      if (active.current && !cancelled.current) setStatus("收音或识别失败，本次不计错。" + errorMessage(failure));
    } finally {
      pending.current = false;
    }
  }
  function cancel() {
    cancelled.current = true;
    onCancelStudyVoice();
  }
  function pointerDown(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0 || gesture.current) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    gesture.current = { pointerId: event.pointerId, started: !recording, time: event.timeStamp };
    if (!recording) void start();
  }
  function pointerEnd(event: PointerEvent<HTMLButtonElement>) {
    const press = gesture.current;
    if (!press || event.pointerId !== press.pointerId) return;
    gesture.current = null;
    if (event.type !== "pointerup") cancel();
    else if (!press.started || event.timeStamp - press.time >= 240) onStopStudyVoice();
  }

  return <>
    <div className="pet-study-actions pet-study-dock pet-study-voice">
      <button type="button" className={recording ? "pet-study-stop" : "pet-study-primary"}
        title={props.hardMuted ? "已彻底闭麦（麦克风已断开）" : undefined}
        disabled={props.hardMuted || processing || (!recording && disabled)}
        onPointerDown={pointerDown} onPointerUp={pointerEnd} onPointerCancel={pointerEnd} onLostPointerCapture={pointerEnd}
        onClick={(event) => {
          if (event.detail !== 0) return;
          if (recording) onStopStudyVoice();
          else void start();
        }}>
        {processing ? "识别中…" : recording ? "⏹ 结束录音" : "🎤 " + label}
      </button>
      {recording ? <button type="button" onClick={cancel}>取消</button> : actions}
    </div>
    {status && <p className="pet-study-voice-status" role="status">{status}</p>}
  </>;
}

function VocabStudyCard(props: StudyCardProps) {
  const { study, blocked, speak, speaking = false, studyVoiceState } = props;
  const { vocabBatch: batch, word, answerRetry, noSpeakingMode, usedHint, submitting, savingPreference, advancingDay } = study;
  const feedback = study.feedback?.mode === "vocab" ? study.feedback : undefined;
  const busy = blocked || studyVoiceState !== "idle" || submitting || savingPreference || advancingDay;
  const skill = word?.activeSkill;
  const silentReading = skill === "read" && noSpeakingMode;
  const canUseVoice = !noSpeakingMode && (skill === "read" || skill === "speak");
  const canType = noSpeakingMode || skill === "listen" || skill === "write";
  const activeModeSkill = drillModeSkill[study.drillMode];
  const remainingSkills: VocabSkill[] = batch
    ? (["read", "write", "listen", "speak"] as const).filter(
      (s) => batch.dailySlots.some((slot) => !slotDone(slot, s)),
    )
    : [];

  const visibleFeedback = feedback ?? answerRetry;
  const reading = word?.reading && word.reading !== word.word ? word.reading : undefined;
  const skip = <button type="button" className="pet-study-skip" disabled={busy} onClick={() => void study.submit("skip")}>跳过</button>;
  return <>
    <div className="pet-study-actions pet-study-toolbar">
      <select aria-label="专项模式" value={study.drillMode} disabled={busy || study.loading}
        onChange={(event) => study.changeDrillMode(event.target.value as VocabDrillMode)}>
        {Object.entries(drillModes).map(([mode, label]) => <option key={mode} value={mode}>{label}</option>)}
      </select>
      <label className="inline-flex w-fit items-center gap-1 cursor-pointer">
        <input type="checkbox" checked={noSpeakingMode} disabled={busy || !batch}
          onChange={(event) => void study.changeNoSpeakingMode(event.target.checked)} />
        免开口模式
      </label>
    </div>

    {batch && study.drillMode === "readOnly" && batch.dailySlots.length > 0 && (
      <div className="pet-study-word-pills" role="group" aria-label="本日单词列表">
        {batch.dailySlots.map((slot) => {
          const active = word?.word === slot.word;
          return (
            <button key={slot.word} type="button"
              className={active ? "pet-study-pill-active" : undefined}
              data-done={slot.readDone ? "true" : undefined}
              disabled={busy}
              aria-pressed={active}
              title={`${slot.word}（${slot.reading}）— ${slot.glossZh}`}
              onClick={() => study.selectReadWord(slot.word)}>
              <span lang="ja">{slot.word}</span>{slot.readDone ? " ✓" : ""}
            </button>
          );
        })}
      </div>
    )}

    {word && skill ? <>
      {word.isConsolidation && (
        <div className="pet-study-actions pet-study-meta">
          <strong className="pet-study-queue-note">轮末巩固（仅巩固不升阶）</strong>
        </div>
      )}
      <div className="pet-study-stage" data-skill={skill} data-feedback={visibleFeedback ? "true" : undefined}>
        <span className="pet-study-stage-corner">{skillLabels[skill]} · {stageName(word.masteryStage)}</span>
        {skill === "read" && <div className="pet-study-read-prompt">
          <button type="button" className="pet-study-word-trigger" lang="ja" title="点击原速朗读日语"
            disabled={busy || speaking}
            onClick={() => speak(word.word, {
              mode: "vocab",
              expectedRuby: reading ? [{ text: word.word, reading }] : undefined,
            })}>
            <strong>{word.word}</strong>{reading && <span>{reading}</span>}
          </button>
          <p className="pet-translation">{word.glossZh}</p>
          <div className="pet-study-read-audio">
            <button type="button" className="pet-study-audio-chip pet-study-speak-btn" disabled={busy || speaking}
              onClick={() => speak(word.word, {
                mode: "vocab",
                expectedRuby: reading ? [{ text: word.word, reading }] : undefined,
              })}>原速朗读</button>
            <button type="button" className="pet-study-audio-chip pet-study-slow-chip" disabled={busy || speaking}
              onClick={() => speak(word.word, {
                mode: "vocab",
                speedScale: 0.75,
                expectedRuby: reading ? [{ text: word.word, reading }] : undefined,
              })}>0.75× 慢速</button>
          </div>
        </div>}
        {skill === "write" && <strong className="pet-study-word" lang="ja">{word.word}</strong>}
        {skill === "write" && usedHint && <p className="pet-study-muted pet-study-hint" lang="ja">{word.reading}</p>}
        {skill === "speak" && (
          <p className={visibleFeedback ? "pet-translation" : "pet-translation pet-study-speak-prompt"} lang="zh">
            {word.glossZh}
          </p>
        )}
        {skill === "listen" && word.posHint && <p className="pet-study-muted pet-study-hint-tag">提示 · {word.posHint}</p>}
        {skill === "listen" && <div className="pet-study-actions pet-study-audio">
          <button type="button" className="pet-study-play" disabled={busy || speaking} onClick={() => speak(word.word, {
            mode: "vocab",
            expectedRuby: reading ? [{ text: word.word, reading }] : undefined,
          })}>播放题目</button>
          <button type="button" className="pet-study-slow" disabled={busy || speaking} onClick={() => speak(word.word, {
            mode: "vocab",
            speedScale: 0.75,
            expectedRuby: reading ? [{ text: word.word, reading }] : undefined,
          })}>0.75× 慢速重播</button>
        </div>}
      </div>
      {visibleFeedback && <VocabFeedbackCard feedback={visibleFeedback} retry={!feedback} />}
      {feedback ? <div className="pet-study-actions pet-study-dock">
        {skill === "listen" && !feedback.result.correct && feedback.submitted && (
          <button type="button" disabled={busy} onClick={() => void study.submit("accept")}>意思相近，算我答对</button>
        )}
        <button type="button" className="pet-study-primary" disabled={busy} onClick={study.next}>下一题</button>
      </div> : <>
        {canUseVoice && <StudyVoiceControls props={props} mode="jpKana"
          label={skill === "read" ? "语音跟读" : "语音说出日语"} disabled={busy || speaking} actions={skip} />}
        {canType && <form className="pet-study-actions pet-study-dock pet-study-answer-row" onSubmit={(event) => {
          event.preventDefault();
          if (!busy) void study.submit("answer");
        }}>
          <input className="pet-study-answer" type="text"
            aria-label={skill === "listen" ? "中文意思" : "假名答案"}
            placeholder={skill === "listen" ? "输入中文意思" : skill === "speak" ? "免开口模式：输入日语假名" : "输入假名"}
            lang={skill === "listen" ? "zh" : "ja"}
            value={study.answer} disabled={busy} onChange={(event) => study.setAnswer(event.target.value)} />
          <button type="submit" disabled={busy || !study.answer.trim()}>提交</button>
          {skill === "write" && !usedHint && (
            <button type="button" disabled={busy} onClick={study.revealHint}>看提示</button>
          )}
          {silentReading && <button type="button" disabled={busy}
            onClick={() => void study.submit("confirm")}>已记住</button>}
          {skip}
        </form>}
      </>}
    </> : batch && (
      <div className="pet-study-feedback" role="status"
        data-variant={batch.canAdvanceDay ? "done" : activeModeSkill ? "cap" : "empty"}>
        {batch.canAdvanceDay ? <>
          <p><strong>今日全部 {batch.completedCount} / {batch.totalTarget} 已完成！</strong></p>
          <p className="pet-study-muted">今日 5 个单词的听说读写已全部达标，可以推进到下一天继续学习 5 个新词。</p>
          <div className="pet-study-actions">
            <button type="button" className="pet-study-primary" disabled={busy}
              onClick={() => void study.advanceDay()}>
              {advancingDay ? "正在准备下一天…" : "推进到下一天（新 5 词）"}
            </button>
          </div>
        </> : activeModeSkill ? <>
          <p><strong>今日「{skillLabels[activeModeSkill]}」已达上限（{batch.skillCompletedCount} / {batch.skillTarget}）</strong></p>
          <p className="pet-study-muted">
            {activeModeSkill === "read"
              ? "可点击上方本日单词列表随时复读，或切换其他项完成今日全部 20 题。"
              : "今日总进度尚未完成，请切换到其余未完成项继续练习这 5 个词。"}
          </p>
          {remainingSkills.length > 0 && <div className="pet-study-actions">
            {remainingSkills.map((nextSkill) => (
              <button key={nextSkill} type="button" className="pet-study-skill-switch" data-skill={nextSkill} disabled={busy}
                onClick={() => study.changeDrillMode(skillToDrillMode[nextSkill])}>
                切到「{skillLabels[nextSkill]}」
              </button>
            ))}
          </div>}
        </> : <p>{batch.dailySlots.length ? "本批练习已完成。" : "今天没有待练题目。"}</p>}
      </div>
    )}
  </>;
}

function PatternStudyCard(props: StudyCardProps & { pattern: PatternEntry }) {
  const { pattern, furigana, study, blocked, speaking = false, speak, studyVoiceState } = props;
  const busy = blocked || study.submitting || studyVoiceState !== "idle";
  const label = pattern.pattern.match(/^(.+?)\s*([（(][^（）()]+[）)])$/u);
  const feedback = study.feedback?.mode === "pattern" ? study.feedback.result : undefined;
  const corrected = feedback?.correctedJp;
  return <>
    <div className="pet-study-stage" data-skill="pattern" data-feedback={feedback ? "true" : undefined}>
      <span className="pet-study-stage-corner">{pattern.jlptLevel} 句型</span>
      <div className="pet-study-actions pet-study-pattern-head">
        <strong className="pet-study-pattern-main"><span lang="ja">{label?.[1] ?? pattern.pattern}</span>{label && <span className="pet-study-pattern-note" lang="zh">{label[2]}</span>}</strong>
        <button type="button" className="pet-study-speak-btn" disabled={blocked || speaking}
          onClick={() => speak(pattern.patternSpeechText || pattern.pattern, {
            mode: "pattern",
            instructionOverride: `Pronounce the Japanese grammar pattern "${pattern.pattern}" clearly (example: ${pattern.exampleJp}). ` +
              "Read topic particle は as wa, direction particle へ as e, and object particle を as o.",
          })}>朗读句型</button>
      </div>
      <p className="pet-translation pet-study-pattern-gloss">{pattern.jlptLevel} · {pattern.glossZh}</p>
      {(pattern.exampleJp.trim() || pattern.exampleZh) && <div className="pet-study-example-block">
        {pattern.exampleJp.trim() && <div className="pet-study-actions pet-study-example-row">
          <p className="pet-study-example"><JapaneseText text={pattern.exampleJp} ruby={pattern.exampleRuby} showFurigana={furigana ?? true} /></p>
          <button type="button" className="pet-study-speak-btn" disabled={blocked || speaking}
            onClick={() => speak(pattern.exampleJp, { mode: "pattern", expectedRuby: pattern.exampleRuby })}>朗读例句</button>
        </div>}
        {pattern.exampleZh && <p className="pet-translation">{pattern.exampleZh}</p>}
      </div>}
    </div>
    {!feedback && <StudyVoiceControls props={props} mode="jpSentence" label="语音造句" disabled={busy || speaking}
      actions={<form className="pet-study-actions pet-study-answer-row" onSubmit={(event) => {
        event.preventDefault();
        if (!busy) void study.submit("answer");
      }}>
        <input className="pet-study-answer" type="text" lang="ja" aria-label="日语造句" placeholder="用这个句型造句"
          value={study.answer} disabled={busy} onChange={(event) => study.setAnswer(event.target.value)} />
        <button type="submit" disabled={busy || !study.answer.trim()}>提交</button>
      </form>} />}
    {feedback && <div className="pet-study-feedback">
      <div role="status" data-passed={feedback.passed ? "true" : "false"}>
        <p className="pet-study-verdict"><strong>{feedback.passed ? "通过" : "未通过"}</strong> · {feedback.feedbackZh}</p>
        {corrected && <p className="pet-study-corrected" lang="ja">{corrected}</p>}
      </div>
      <div className="pet-study-actions pet-study-dock">
        {corrected && <button type="button" className="pet-study-speak-btn" disabled={blocked || speaking} onClick={() => speak(corrected)}>朗读修改句</button>}
        <button type="button" className="pet-study-primary" disabled={blocked} onClick={study.next}>下一题</button>
      </div>
    </div>}
  </>;
}

function fitStudyCard(card: HTMLElement) {
  const style = card.style;
  const baseSize = parseFloat(getComputedStyle(card).getPropertyValue("--study-font-size")) || 13.5;
  const setSize = (size: number) => style.setProperty("--study-fit-font-size", `${size}px`);
  const fits = () => card.scrollHeight <= card.clientHeight;

  style.overflowY = "hidden";
  let upper = Math.max(MIN_STUDY_FONT_PX, baseSize);
  setSize(upper);
  if (fits()) return;

  let lower = MIN_STUDY_FONT_PX;
  setSize(lower);
  if (!fits()) {
    style.overflowY = "auto";
    return;
  }
  while (upper - lower > 0.25) {
    const middle = (upper + lower) / 2;
    setSize(middle);
    if (fits()) lower = middle;
    else upper = middle;
  }
  setSize(lower);
}

export function DailyStudyCard(props: StudyCardProps) {
  const { study, themeStyle, onClose } = props;
  const { mode, batch, pattern, failure, loading, submitting } = study;
  const cardRef = useRef<HTMLElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    if (cardRef.current) fitStudyCard(cardRef.current);
  });

  useLayoutEffect(() => {
    const card = cardRef.current;
    const content = contentRef.current;
    if (!card || !content) return;
    const observer = new ResizeObserver(() => fitStudyCard(card));
    observer.observe(card);
    observer.observe(content);
    return () => observer.disconnect();
  }, []);

  const vocabBatch = study.vocabBatch;
  const progressBatch = mode === "vocab" ? vocabBatch : mode === "pattern" ? batch : undefined;
  const activeModeSkill = drillModeSkill[study.drillMode];

  return (
    <section ref={cardRef} className="pet-study"
      style={props.backdrop ? { ...themeStyle, ...cardBackdropVars(props.backdrop) } : themeStyle}
      data-frosted={props.backdrop?.glassEnabled ? "true" : undefined}
      data-mode={mode}
      data-skill={pattern ? "pattern" : mode === "vocab" ? study.word?.activeSkill : undefined}
      aria-label={mode === "vocab" ? "单词练习" : mode === "pattern" ? "句型练习" : "每日练习"}>
      {props.backdrop?.url && <div className="pet-study-bg-layer" aria-hidden="true">
        <img src={props.backdrop.url} alt="" draggable={false} />
      </div>}
      <div ref={contentRef} className="pet-study-content">
        <div className="pet-study-header">
          <span className="pet-study-header-spacer" aria-hidden="true" />
          <div className="pet-study-heading">
            <p className="pet-card-label pet-study-title">
              {mode === "vocab" ? "单词练习" : mode === "pattern" ? "句型练习" : "每日练习"}
              {mode === "pattern" && batch ? ` · 今日进度 ${batch.completedCount} / ${batch.totalTarget}` : ""}
            </p>
            {mode === "vocab" && vocabBatch && <p className="pet-card-label pet-study-progress">
              今日进度 {vocabBatch.completedCount} / {vocabBatch.totalTarget}
              {activeModeSkill && ` · 本项 ${vocabBatch.skillCompletedCount} / ${vocabBatch.skillTarget}`}
              {vocabBatch.dayRound > 1 && ` · 第${vocabBatch.dayRound}天`}
            </p>}
          </div>
          {onClose ? (
            <button
              type="button"
              className="pet-study-close"
              aria-label="关闭练习卡片"
              title="关闭练习卡片"
              onClick={onClose}
            >×</button>
          ) : <span className="pet-study-header-spacer" aria-hidden="true" />}
          {progressBatch && progressBatch.totalTarget > 0 && <span className="pet-study-progressbar" aria-hidden="true"
            style={{ "--p": Math.min(1, progressBatch.completedCount / progressBatch.totalTarget) } as CSSProperties} />}
        </div>
        {mode === "vocab" && <VocabStudyCard key={study.cardKey} {...props} />}
        {pattern && <PatternStudyCard key={pattern.id} {...props} pattern={pattern} />}
        {submitting && <p role="status">{pattern ? "判分中…" : "保存答案中…"}</p>}
        {failure && <p className="pet-study-error" role="alert">{failure}</p>}
        {loading && <p role="status">正在加载每日练习…</p>}
        {!loading && !batch && failure && <button type="button" onClick={study.retry}>重试</button>}
        {mode === "pattern" && batch && !pattern && <p>{batch.items.length ? "今日句型练习已完成。" : "今天没有待练句型。"}</p>}
      </div>
    </section>
  );
}
