import { useEffect } from "react";
import { speechRuby, splitChatSpeech, splitSpeech } from "../../avatar/audio_player";
import { commands, type AivisStatus_Serialize, type AppConfig_Serialize, type RubySpan } from "../../bindings";
import { errorMessage } from "../../errors";
import type { StudySpeechOptions } from "./DailyStudy";
import { clamp } from "./dialogLayout";
import {
  isCurrent, MissingVoiceModel, setPetExpression, wakeAvatar, type Session, type SpeechMode, type
  Turn, type VoiceResource,
} from "./petSession";
import type { PetState } from "./usePetState";
import type { PetTurns } from "./usePetTurns";

function voiceSignature(config: AppConfig_Serialize | null) {
  if (!config) return "";
  const { tts, llm } = config;
  return JSON.stringify([
    config.persona?.name,
    config.persona?.readingKana,
    tts.mode,
    tts.speakerId,
    tts.vvmFile,
    tts.externalUrl,
    tts.cloudBaseUrl?.trim() || llm.baseUrl,
    tts.cloudModel,
    tts.cloudVoice,
    tts.mode === "cloudAi" && tts.cloudSplitSentences,
    tts.mode === "cloudAi" && [
      tts.cloudSteadyPaceEnabled,
      Math.round((tts.cloudSteadyPaceTargetMoraPerSec ?? 6.8) * 10),
      tts.cloudMaxSpeedScale,
    ],
    tts.speedScale,
    tts.pitchScale,
    tts.cloudPitchScale,
    tts.intonationScale,
    tts.volumeScale,
    tts.autoEmotionStyle,
    tts.voiceRules,
  ]);
}

export function sameVoice(previous: AppConfig_Serialize, current: AppConfig_Serialize) {
  return voiceSignature(previous) === voiceSignature(current) &&
    (previous.tts.cloudApiKey?.trim() || previous.llm.apiKey) ===
    (current.tts.cloudApiKey?.trim() || current.llm.apiKey);
}

export function bubbleAudioKey(config: AppConfig_Serialize | null, source: SpeechMode, text: string) {
  return JSON.stringify([voiceSignature(config), source, text]);
}
const greetings = [
  [["おはようございます！", "早上好！"], ["おはよう！ 今日もよろしくね。", "早呀！今天也请多关照。"]],
  [["こんにちは〜", "你好呀～"], ["こんにちは！ 今日もよろしくね。", "你好！今天也请多关照。"]],
  [["こんばんは！今日もお疲れさま〜", "晚上好！今天也辛苦啦～"], ["こんばんは〜。お疲れさまです！", "晚上好～辛苦了！"]],
] as const;
// A fallback can also indicate a runtime failure. Confirm installation before offering a download.
export async function reportUnavailableVoice(kind: VoiceResource): Promise<never> {
  const models = (await commands.listAssetManifest()).filter((item) => item.kind === kind);
  if (models.length && models.every((item) => item.status === "notInstalled")) throw new MissingVoiceModel(kind);
  throw new Error(kind === "whisperModel" ? "语音识别暂时不可用，请检查语音设置。" : "本地配音暂时不可用，请检查语音设置。");
}

export function isTtsStarting(error: unknown): boolean {
  return typeof error === "object" && error !== null && "code" in error && error.code === "TTS_STARTING";
}

function isAivisConnectionError(message: string): boolean {
  return message.includes("POST /audio_query failed");
}

function isManagedAivisTts(tts: AppConfig_Serialize["tts"]): boolean {
  if (tts.mode !== "externalHttp") return false;
  const raw = tts.externalUrl?.trim();
  if (!raw) return false;
  try {
    const parsed = new URL(raw);
    const port = parsed.port ? Number(parsed.port) : (parsed.protocol === "https:" ? 443 : 80);
    return parsed.protocol === "http:"
      && (parsed.hostname === "127.0.0.1" || parsed.hostname === "localhost")
      && port === tts.aivis.port;
  } catch {
    return false;
  }
}

async function synthesizeSpeech(runtime: Session, request: Parameters<typeof commands.synthesizeTts>[0]) {
  const speech = await commands.synthesizeTts(request);
  if (runtime.config?.tts.mode === "voicevoxBuiltin" && speech.engineId === "mock-tts") {
    await reportUnavailableVoice("voicevoxVvm");
  }
  return speech.wavBase64;
}

function pickGreeting(config?: AppConfig_Serialize) {
  const character = config?.characters?.find((item) => item.id === config?.activeCharacterId);
  if (character?.greetingJa?.trim()) return [character.greetingJa, character.greetingZh ?? ""] as const;
  const hour = new Date().getHours();
  const options = hour >= 5 && hour < 11 ? greetings[0] :
    hour >= 11 && hour < 18 ? greetings[1] : greetings[2];
  return options[Math.floor(Math.random() * options.length)];
}

function playGreetingIfReady(runtime: Session) {
  if (!runtime.alive || runtime.turn || runtime.clearing || !runtime.startupGreeting?.wav ||
      !runtime.config?.tts.startupGreeting || !runtime.player.unlocked) return Promise.resolve();
  const wav = runtime.startupGreeting.wav;
  runtime.startupGreeting = undefined;
  setPetExpression(runtime, "neutral");
  return runtime.player.playWavBase64(wav);
}

const notifyPlayback = async (id: number, playing: boolean) => {
  await commands.notifyTtsPlaybackState(id, playing);
};

export function usePetVoice(state: PetState, turns: PetTurns) {
  const {
    session, touchBusyRef, touchVoiceRevision, lastBubbleAudioRef, speakLockRef,
    autoPeekGenerationRef, ready, setStage, setTouchTtsBusy, errorRef, setError, setVoiceNotice,
    reply, setReply, screenReply, touchReaction, config, resourceHint, setResourceHint, activeScene,
    studyMode, canStartTurn,
  } = state;

  const { setTurnStage, beginTurn, reportVoiceFailure, endTurn, completeTurn } = turns;
  useEffect(() => {
    if (!resourceHint || !config) return;
    let active = true;
    void commands.getAppHealth().then((health) => {
      const restored = resourceHint.kind === "whisperModel" ? health.asr.kind !== "mock" :
        config.tts.mode !== "voicevoxBuiltin" || health.ttsEngineId !== "mock-tts";
      if (active && restored) setResourceHint(undefined);
    }).catch(console.error);
    return () => { active = false; };
  }, [resourceHint, config]);
  async function restartAivis() {
    const runtime = session.current;
    const tts = runtime?.config?.tts;
    if (!tts || !isManagedAivisTts(tts)) return;
    state.setAivisFailure("");
    try {
      const status = await commands.startAivisEngine(tts.aivis, tts.speakerId);
      if (runtime?.alive && runtime.config?.tts === tts && status.phase === "failed") {
        state.setAivisFailure(status.message || "配音引擎启动失败");
      }
    } catch (failure) {
      if (runtime?.alive && runtime.config?.tts === tts) state.setAivisFailure(errorMessage(failure));
    }
  }

  async function replayCurrentBubble() {
    const runtime = session.current;
    if (!runtime?.config || !ready || studyMode) return;
    if (runtime.turn?.stage === "playing" || runtime.player.playing || touchBusyRef.current) {
      touchVoiceRevision.current++;
      runtime.player.stop();
      setPetExpression(runtime, "neutral");
      if (runtime.turn?.stage === "playing") {
        endTurn(runtime);
      }
      setTouchTtsBusy(false);
      return;
    }
    if (runtime.turn || speakLockRef.current) return;
    if (screenReply?.speechText.trim()) {
      await speakWord(screenReply.speechText, "screenPeek", {
        expression: screenReply.expression,
        expectedRuby: screenReply.ruby,
        bubbleKey: bubbleAudioKey(runtime.config, "screenPeek", screenReply.speechText),
      });
    } else if (reply?.response.speechText.trim()) {
      await speakWord(reply.response.speechText, reply.effectiveMode, {
        expression: reply.response.expression,
        expectedRuby: reply.response.ruby,
        bubbleKey: bubbleAudioKey(runtime.config, reply.effectiveMode, reply.response.speechText),
      });
    } else if (touchReaction?.jp.trim()) {
      await speakWord(touchReaction.jp, "chat", {
        expression: touchReaction.expression,
        useCache: true,
        preserveTouchBubble: true,
      });
    }
  }

  async function speakWord(
    text: string,
    speechMode: SpeechMode,
    options?: StudySpeechOptions & {
      expression?: string | null;
      useCache?: boolean;
      preserveTouchBubble?: boolean;
      bubbleKey?: string;
    },
  ) {
    const runtime = session.current;
    if (
      !runtime?.config ||
      state.capture.current.continuous ||
      !canStartTurn ||
      speakLockRef.current ||
      touchBusyRef.current ||
      runtime.turn
    ) {
      return;
    }
    const startedIn = runtime.generation.current;
    speakLockRef.current = true;
    runtime.startupGreeting = undefined;
    const unlock = runtime.player.unlock();
    const turn: Turn = { stage: "playing", mode: speechMode, requestedEnd: null, touchReplay: options?.preserveTouchBubble };
    if (options?.preserveTouchBubble || options?.bubbleKey) {
      autoPeekGenerationRef.current++;
      runtime.turn = turn;
      runtime.player.stop();
      wakeAvatar(runtime);
      setStage("playing");
    } else {
      beginTurn(runtime, turn);
    }
    turn.expressionRevision = setPetExpression(runtime, options?.expression ?? "neutral");
    try {
      await completeTurn(runtime, turn, async () => {
        await unlock;
        if (isCurrent(runtime, turn)) {
          const cached = lastBubbleAudioRef.current;
          if (cached && options?.bubbleKey === cached.key) {
            await runtime.player.playSequence(cached.wavs, async (wav) => wav);
            return;
          }
          await playSpeech(runtime, turn, text, options?.expression ?? null, {
            instructionOverride: options?.instructionOverride,
            expectedRuby: options?.expectedRuby,
            speedScale: options?.speedScale,
            useCache: options?.useCache,
            bubbleKey: options?.bubbleKey,
          });
        }
      });
    } finally {
      if (runtime.generation.current === startedIn) speakLockRef.current = false;
    }
  }

  async function playWakeReply(runtime: Session, text: string, generation: number, chimeEnabled: boolean) {
    const { player } = runtime;
    const replies = runtime.config?.characters?.find((character) => character.id === runtime.config?.activeCharacterId)?.wake.wakeReplies
      .map((reply) => reply.trim()).filter(Boolean) ?? [];
    const reply = replies.length ? replies[Math.floor(Math.random() * replies.length)] : text;
    const revision = touchVoiceRevision.current;
    const stillListening = () => runtime.alive && !runtime.turn && !runtime.clearing &&
      touchVoiceRevision.current === revision && state.capture.current.continuous &&
      !state.capture.current.muted && state.capture.current.generation === generation;
    try {
      if ((!player.unlocked && !await player.tryStartupUnlock()) || !stillListening() || player.playing) return;
      await player.playSequence([reply], async (phrase) => {
        const speech = await commands.synthesizeWakeReply(phrase);
        if (!stillListening() || speech.engineId === "mock-tts" || !speech.wavBase64) {
          throw new Error("唤醒短回应不可用");
        }
        return speech.wavBase64;
      }, { requireAudible: true });
    } catch {
      if (chimeEnabled && stillListening() && !player.playing) await player.chime().catch(() => undefined);
    }
  }

  async function playSpeech(
    runtime: Session,
    turn: Turn,
    text: string,
    expression: string | null = null,
    options?: {
      sceneIdOverride?: string | null;
      instructionOverride?: string;
      expectedRuby?: RubySpan[];
      speedScale?: number;
      useCache?: boolean;
      bubbleKey?: string;
    },
  ) {
    const tts = runtime.config?.tts;
    const sentences = tts?.mode === "cloudAi" && !tts.cloudSplitSentences
      ? (text.trim() ? [text] : [])
      : turn.mode === "chat" || turn.mode === "explain" ? splitChatSpeech(text) : splitSpeech(text);
    if (!sentences.length) return;
    const sceneId = options?.sceneIdOverride !== undefined ? options.sceneIdOverride : activeScene;

    setTurnStage(turn, "playing");
    setVoiceNotice("");
    const ruby = speechRuby(text, sentences, options?.expectedRuby);
    const wavs: string[] = [];
    const voiceRevision = touchVoiceRevision.current;
    const completed = await runtime.player.playSequence(sentences, async (sentence, index) => {
      const voiceConfig = turn.touchReplay ? await commands.getConfig() : null;
      const request = await commands.resolveTtsRequest({
        text: sentence,
        mode: turn.mode,
        sceneId,
        expression,
        instructionOverride: options?.instructionOverride ?? null,
        expectedRuby: ruby[index] ?? null,
        useCache: options?.useCache ?? false,
      });
      if (options?.speedScale !== undefined && Number.isFinite(options.speedScale)) {
        const baseSpeed = request.speedScale ?? runtime.config?.tts.speedScale ?? 1.0;
        request.speedScale = clamp(baseSpeed * options.speedScale, 0.5, 2.0);
      }
      const wav = await synthesizeSpeech(runtime, request);
      if (voiceConfig && (!sameVoice(voiceConfig, await commands.getConfig()) ||
          voiceRevision !== touchVoiceRevision.current) && isCurrent(runtime, turn)) {
        runtime.player.stop();
      }
      if (options?.bubbleKey) wavs.push(wav);
      return wav;
    }, { skipSilent: !!turn.continuousTurn });
    if (completed && isCurrent(runtime, turn) && options?.bubbleKey && voiceRevision === touchVoiceRevision.current) {
      lastBubbleAudioRef.current = { key: options.bubbleKey, wavs };
    }
  }

  function attachStartupVoice(runtime: Session, waitForAvatar: () => Promise<void>, report: (failure: unknown) => void) {
    let startupStarted = false;
    const [greetingJp, greetingZh] = pickGreeting(config);
    let deferredStartupGreeting = false;
    let sawAivisStarting = false;
    let aivisStartingNotice = "";
    let aivisStatus: AivisStatus_Serialize | undefined;
    let aivisReadyNoticeTimer: number | undefined;
    const clearAivisNoticeTimer = () => {
      window.clearTimeout(aivisReadyNoticeTimer);
      aivisReadyNoticeTimer = undefined;
    };

    const prepareStartupVoice = async (tts: AppConfig_Serialize["tts"]) => {
      if (tts.preloadOnStartup) {
        try {
          await commands.preloadTts(tts.speakerId);
        } catch (failure) {
          console.error(failure);
        }
      }
      const greeting = runtime.startupGreeting;
      if (!greeting || !runtime.alive || !tts.startupGreeting || !runtime.config?.tts.startupGreeting) return;
      const statusAtRequest = aivisStatus;
      let wav: string;
      try {
        const request = await commands.resolveTtsRequest({ text: greetingJp, mode: "chat", sceneId: null, expression: null });
        if (!runtime.alive || runtime.startupGreeting !== greeting) return;
        wav = await synthesizeSpeech(runtime, request);
      } catch (failure) {
        const currentTts = runtime.config?.tts;
        if (!runtime.alive || runtime.startupGreeting !== greeting || !currentTts?.startupGreeting) return;
        if (isManagedAivisTts(currentTts) && (isTtsStarting(failure)
          || (currentTts.aivis.autoStart && isAivisConnectionError(errorMessage(failure))))) {
          deferredStartupGreeting = true;
          if (aivisStatus?.phase === "running" && aivisStatus !== statusAtRequest) {
            applyAivisStatus(aivisStatus);
          } else if (isTtsStarting(failure) || aivisStatus?.phase === "starting") {
            sawAivisStarting = true;
            if (aivisStatus?.phase !== "starting") {
              aivisStartingNotice = "配音引擎正在启动中…";
              setVoiceNotice(aivisStartingNotice);
            }
          } else {
            throw failure;
          }
          return;
        }
        throw failure;
      }
      await waitForAvatar();
      if (!runtime.alive || runtime.startupGreeting !== greeting || !runtime.config?.tts.startupGreeting) return;
      greeting.wav = wav;
      if (!runtime.turn && await runtime.player.tryStartupUnlock()) await playGreetingIfReady(runtime);
    };

    const playStartupVoice = (tts: AppConfig_Serialize["tts"]) => {
      void prepareStartupVoice(tts).catch((failure) => {
        if (runtime.alive) reportVoiceFailure(failure);
      });
    };

    const clearAivisStartingNotice = () => {
      const notice = aivisStartingNotice;
      aivisStartingNotice = "";
      if (notice) setVoiceNotice((current) => current === notice ? "" : current);
    };

    const applyAivisStatus = (status: AivisStatus_Serialize) => {
      const tts = runtime.config?.tts;
      if (!runtime.alive || !tts || !isManagedAivisTts(tts)) return;
      if (status.endpoint && Number(new URL(status.endpoint).port) !== tts.aivis.port) return;
      state.setAivisFailure(status.phase === "failed" ? (status.message || "配音引擎启动失败") : "");
      if (status.phase === "starting") {
        sawAivisStarting = true;
        clearAivisNoticeTimer();
        setError("");
        aivisStartingNotice = status.message || "配音引擎正在启动中…";
        setVoiceNotice(aivisStartingNotice);
        return;
      }
      if (status.phase === "running") {
        const connectionFailed = isAivisConnectionError(errorRef.current);
        if (sawAivisStarting || connectionFailed || deferredStartupGreeting) {
          sawAivisStarting = false;
          aivisStartingNotice = "";
          setError("");
          setVoiceNotice("配音引擎已启动");
          clearAivisNoticeTimer();
          aivisReadyNoticeTimer = window.setTimeout(() => {
            aivisReadyNoticeTimer = undefined;
            if (runtime.alive) setVoiceNotice((current) => current === "配音引擎已启动" ? "" : current);
          }, 4000);
          const replayGreeting = deferredStartupGreeting && tts.startupGreeting && runtime.startupGreeting;
          deferredStartupGreeting = false;
          if (replayGreeting) playStartupVoice(tts);
        }
        return;
      }
      sawAivisStarting = false;
      deferredStartupGreeting = false;
      clearAivisStartingNotice();
    };

    const onInteraction = (event: Event) => {
      if (!event.isTrusted) return;
      wakeAvatar(runtime);
      if (!runtime.config?.tts.startupGreeting || runtime.player.unlocked) {
        void playGreetingIfReady(runtime).catch(report);
        return;
      }
      void runtime.player.tryStartupUnlock().then((unlocked) => {
        if (unlocked) return playGreetingIfReady(runtime);
      }).catch(report);
    };
    function configure(config: AppConfig_Serialize, previous: AppConfig_Serialize | null) {
      const managedTts = isManagedAivisTts(config.tts);
      const managedEndpointChanged = !previous || !isManagedAivisTts(previous.tts)
        || previous.tts.aivis.port !== config.tts.aivis.port;
      if (!managedTts || managedEndpointChanged) {
        state.setAivisFailure("");
        sawAivisStarting = false;
        deferredStartupGreeting = false;
        clearAivisStartingNotice();
      }
      if (managedTts && managedEndpointChanged && aivisStatus) applyAivisStatus(aivisStatus);
      if (!startupStarted) {
        startupStarted = true;
        if (runtime.startupGreeting && config.tts.startupGreeting && !runtime.turn &&
            (config.companionMode === "chatOnly" || config.mode === "chat" || config.mode === "explain")) {
          const now = Date.now();
          setReply({
            isStartupGreeting: true,
            effectiveMode: "chat",
            response: {
              turnId: `greeting-${now}`, createdAtMs: now, motionHint: null, replyJp: greetingJp, replyZh: greetingZh,
              speechText: greetingJp, ruby: [], correction: null, echoJp: null, echoRuby: [], explanationZh: null, expression: null,
            },
          });
        }
        if (managedTts && sawAivisStarting) {
          deferredStartupGreeting = config.tts.startupGreeting;
        } else {
          playStartupVoice(config.tts);
        }
      }
    }

    function receiveStatus(status: AivisStatus_Serialize) {
      aivisStatus = status;
      applyAivisStatus(status);
    }

    function receiveSnapshot(snapshot?: AivisStatus_Serialize) {
      aivisStatus ??= snapshot;
      if (aivisStatus) applyAivisStatus(aivisStatus);
    }
    return { configure, receiveStatus, receiveSnapshot, onInteraction, clearAivisNoticeTimer };
  }

  function applyVoiceConfig(runtime: Session, previous: AppConfig_Serialize | null, config: AppConfig_Serialize) {
    runtime.player.onReferenceEnvelope = config.wakeWord?.bargeInEnabled
      ? async (id, frames) => { await commands.pushTtsReferenceEnvelope(id, frames).catch(console.error); }
      : undefined;
    if (previous && !sameVoice(previous, config)) {
      runtime.startupGreeting = undefined;
      touchVoiceRevision.current++;
      lastBubbleAudioRef.current = undefined;
      if (touchBusyRef.current || runtime.turn?.touchReplay) runtime.player.stop();
    }
  }

  return { restartAivis, notifyPlayback, applyVoiceConfig, replayCurrentBubble, speakWord, playSpeech, playWakeReply, attachStartupVoice };
}

export type PetVoice = ReturnType<typeof usePetVoice>;
