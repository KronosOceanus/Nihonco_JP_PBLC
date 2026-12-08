import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { setImmediate as flush } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer } from 'vite';

// Exercise the actual pet hooks. SSR supplies React's hook dispatcher, while the
// test controls native IPC promises, engine notifications and audio completion.
let vite, commands, ChatGeneration, Live2dAvatar, usePetState, usePetTurns, usePetVoice, usePetChat, usePetRecording, useLive2dBridge;
before(async () => {
  vite = await createServer({
    root: fileURLToPath(new URL('../', import.meta.url)), configFile: false,
    optimizeDeps: { noDiscovery: true, include: [] }, esbuild: { jsx: 'automatic' },
    server: { middlewareMode: true, ws: false, hmr: false, watch: null },
  });
  ({ commands } = await vite.ssrLoadModule('/src/bindings.ts'));
  ({ ChatGeneration } = await vite.ssrLoadModule('/src/pages/pet/chatGeneration.ts'));
  ({ Live2dAvatar } = await vite.ssrLoadModule('/src/avatar/live2d.ts'));
  [usePetState, usePetTurns, usePetVoice, usePetChat, usePetRecording, useLive2dBridge] = await Promise.all(
    ['usePetState', 'usePetTurns', 'usePetVoice', 'usePetChat', 'usePetRecording', 'useLive2dBridge'].map(async (name) =>
      (await vite.ssrLoadModule(`/src/pages/pet/${name}.ts`))[name]),
  );
  globalThis.window = { setTimeout, clearTimeout };
});
after(async () => { delete globalThis.window; await vite?.close(); });

function fixture(t, options = {}) {
  const config = { petUi: { bubble: {} }, mode: 'explain', companionMode: 'balanced', asr: { providerMode: 'cloudAi' },
    screenPeek: { autoEnabled: true, captureScope: 'primaryScreen', sendWindowTitle: true, blockedWindowKeywords: [] },
    llm: { apiKey: 'fixture' }, tts: { mode: 'externalHttp', externalUrl: 'http://localhost:10101',
      aivis: { port: 10101, autoStart: true }, startupGreeting: true } };
  const writes = [], audio = [], expressions = [];
  const runtime = { config, turn: null, alive: true, generation: new ChatGeneration(),
    expressionRevision: 0, startupGreeting: {}, avatar: { setExpression: e => expressions.push(e), playMotion() {} },
    player: { stop() {}, unlock: async () => {}, unlocked: true, tryStartupUnlock: async () => true,
      playWavBase64: async wav => { audio.push(wav); },
      playSequence: async (parts, synth) => { for (const [i, part] of parts.entries()) audio.push(await synth(part, i)); return true; } } };
  let hooks;
  function Probe() {
    const state = { ...usePetState(), config, mode: 'explain', ready: true, canStartTurn: true,
      setReply: value => writes.push(typeof value === 'function' ? value(undefined) : value), ...options };
    state.session.current = runtime;
    const turns = usePetTurns(state);
    const voice = usePetVoice(state, turns);
    const chat = usePetChat(state, turns, voice);
    const bridge = useLive2dBridge(state);
    hooks = { state, turns, voice, chat, bridge, recording: usePetRecording(state, turns, chat.respond, { ...bridge, ...chat, ...options.controls }, voice.playWakeReply) };
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  const mock = (name, fn) => t.mock.method(commands, name, fn);
  mock('getChatGeneration', async () => runtime.generation.current);
  mock('matchVoiceCommand', async () => null);
  mock('reportAvatarCapabilities', async () => {});
  mock('resolveTtsRequest', async request => request);
  mock('synthesizeTts', async request => ({ wavBase64: request.text }));
  mock('synthesizeWakeReply', async text => ({ wavBase64: text, engineId: 'fixture-tts' }));
  mock('ackContinuousUtterance', async (_gen, _id, accept) => accept);
  mock('releaseContinuousTurn', async () => {});
  mock('acceptWakeReply', async () => true);
  mock('finishWakeReply', async () => {});
  t.after(() => clearTimeout(runtime.expressionResetTimer));
  return { ...hooks, mock, config, runtime, writes, audio, expressions };
}

test('clearing a pending native start drains its cancel before a new study capture', async t => {
  const { mock, recording, runtime, turns } = fixture(t, { studyMode: 'vocab', canRecordStudy: true });
  const first = Promise.withResolvers(), started = Promise.withResolvers();
  const order = [];
  mock('startMicRecording', async () => {
    order.push('start');
    if (order.length === 1) { started.resolve(); await first.promise; }
  });
  mock('cancelMicRecording', async () => { order.push('cancel'); });
  mock('stopMicAndTranscribe', async ({studyMode}) => {
    assert.equal(studyMode, 'jpKana'); order.push('submit');
    return { asr: { backend: {kind: 'cpu'}, text: ' ねこ ' } };
  });
  const old = recording.captureStudyVoice('jpKana');
  await started.promise;
  turns.observeGeneration(runtime, '1');
  const fresh = recording.captureStudyVoice('jpKana');
  assert.equal(await old, null);
  await flush(); assert.deepEqual(order, ['start']);
  first.resolve(); await flush();
  assert.equal(runtime.turn.stage, 'recording');
  await recording.finishRecording();
  assert.equal(await fresh, 'ねこ');
  assert.deepEqual(order, ['start', 'cancel', 'start', 'submit']);
});

test('switching to chat only discards an in-flight learning answer and its TTS', async t => {
  const { mock, chat, turns, runtime, config, audio, writes } = fixture(t);
  const delayed = Promise.withResolvers();
  const reply = text => ({ speechText: text, replyJp: text, echoJp: '学習カード', ruby: [] });
  let count = 0;
  mock('runChatTurn', async () => ++count === 1 ? delayed.promise : reply('新しい返事。'));
  const old = { stage: 'processing', mode: 'explain', requestedEnd: null };
  turns.beginTurn(runtime, old);
  const waiting = chat.respond(runtime, old, 'old');
  runtime.config = { ...config, companionMode: 'chatOnly' };
  chat.applyChatConfig(runtime, config, runtime.config);
  delayed.resolve(reply('古い返事。')); await waiting;
  assert.equal(writes.filter(Boolean).length, 0); assert.deepEqual(audio, []);
  turns.observeGeneration(runtime, '1');
  const next = { stage: 'processing', mode: 'explain', requestedEnd: null };
  turns.beginTurn(runtime, next); await chat.respond(runtime, next, 'new');
  assert.equal(writes.at(-1).effectiveMode, 'chat'); assert.deepEqual(audio, ['新しい返事。']);
});

test('replay uses the saved effective mode, body ruby and matching cached audio', async t => {
  const response = { speechText: '人気の店。', echoJp: '人気がない。', ruby: [{text:'人気', reading:'にんき'}, {text:'の店。'}] };
  const { mock, voice, state, runtime, audio } = fixture(t, { mode:'chat', reply:{ effectiveMode:'explain', response } });
  const calls = [];
  mock('resolveTtsRequest', async req => { calls.push(req); return req; });
  await voice.replayCurrentBubble();
  assert.equal(calls.length, 1); assert.equal(calls[0].mode, 'explain'); assert.equal(calls[0].text, response.speechText);
  assert.deepEqual(calls[0].expectedRuby, response.ruby);
  const key = state.lastBubbleAudioRef.current.key;
  runtime.config = { ...runtime.config, companionMode: 'chatOnly' };
  await voice.replayCurrentBubble();
  assert.equal(state.lastBubbleAudioRef.current.key, key); assert.equal(calls.length, 1);
  assert.deepEqual(audio, [response.speechText, response.speechText]);
});

test('replay refreshes cloud audio when steady pace settings change', async t => {
  const response = { speechText: '明日はお休みです。', ruby: [] };
  const { mock, voice, state, runtime, audio } = fixture(t, { reply: { effectiveMode: 'chat', response } });
  runtime.config.tts = { ...runtime.config.tts, mode: 'cloudAi', cloudSteadyPaceEnabled: false,
    cloudSteadyPaceTargetMoraPerSec: 6.8, cloudMaxSpeedScale: null };
  let synthesized = 0;
  mock('synthesizeTts', async () => ({ wavBase64: `pass ${++synthesized}`, engineId: 'cloud-ai-tts' }));
  await voice.replayCurrentBubble();
  const previousKey = state.lastBubbleAudioRef.current.key;
  runtime.config.tts = { ...runtime.config.tts, cloudSteadyPaceEnabled: true };
  await voice.replayCurrentBubble();
  assert.notEqual(state.lastBubbleAudioRef.current.key, previousKey);
  await voice.replayCurrentBubble();
  runtime.config.tts = { ...runtime.config.tts, cloudSteadyPaceTargetMoraPerSec: 7.2 };
  await voice.replayCurrentBubble();
  runtime.config.tts = { ...runtime.config.tts, cloudMaxSpeedScale: 0.9 };
  await voice.replayCurrentBubble();
  assert.deepEqual(audio, ['pass 1', 'pass 2', 'pass 2', 'pass 3', 'pass 4']);
});

for (const interrupt of ['idle', 'mic', 'text', 'unmount']) {
  test(`cold HTTP greeting with ${interrupt} before the engine becomes ready`, async t => {
    const { mock, voice, runtime, config, recording, chat, audio, writes } = fixture(t, { input: '新しい話' });
    const admit = Promise.withResolvers();
    mock('getChatGeneration', () => admit.promise);
    const startup = voice.attachStartupVoice(runtime, async () => {}, assert.fail);
    t.after(() => startup.clearAivisNoticeTimer());
    startup.receiveStatus({phase:'starting'}); startup.configure(config, null);
    assert.equal(writes.at(-1).isStartupGreeting, true); assert.deepEqual(audio, []);
    let pending;
    if (interrupt === 'mic') pending = recording.startRecording();
    if (interrupt === 'text') pending = chat.submitText({preventDefault() {}});
    if (interrupt === 'unmount') runtime.alive = false;
    startup.receiveStatus({phase:'running'}); startup.receiveStatus({phase:'running'});
    await flush();
    assert.equal(audio.length, interrupt === 'idle' ? 1 : 0);
    runtime.alive = false; admit.resolve('0'); await pending;
  });
}

test('clearing during study transcription settles the callback exactly once', async t => {
  const { mock, recording, runtime, turns } = fixture(t, { studyMode: 'vocab', canRecordStudy: true });
  const delayed = Promise.withResolvers(), started = Promise.withResolvers(), received = [];
  mock('startMicRecording', async () => {});
  mock('stopMicAndTranscribe', () => { started.resolve(); return delayed.promise; });
  await recording.startRecording({ voiceMode: 'jpKana', resolve: text => received.push(text), reject: assert.fail });
  const pending = recording.finishRecording();
  await started.promise;
  turns.observeGeneration(runtime, '1');
  delayed.resolve({ asr: { backend: { kind: 'cpu' }, text: 'old' } });
  await pending;
  assert.deepEqual(received, [null]);
});

test('new recording and touch invalidate the previous expression hold', async t => {
  const { mock, recording, runtime, bridge, turns } = fixture(t);
  mock('startMicRecording', async () => {});
  const hold = () => {
    runtime.turn = { stage: 'playing', expressionRevision: runtime.expressionRevision };
    turns.endTurn(runtime);
    assert.ok(runtime.expressionResetTimer);
  };
  hold(); await recording.startRecording();
  assert.equal(runtime.expressionResetTimer, undefined);
  hold(); runtime.turn = { stage: 'recording' };
  bridge.handleTouchReaction('tapHead');
  assert.equal(runtime.expressionResetTimer, undefined);
});

test('avatar bridge routes native drag, wheel and mouth once and ignores late audio after disposal', async t => {
  const { mock, runtime, state, bridge } = fixture(t);
  const parent = new EventTarget(), doc = new EventTarget();
  const wheel = new Event('wheel', { cancelable: true });
  Object.assign(wheel, { deltaY: -100, deltaMode: 0, clientX: 20, clientY: 20 });
  parent.closest = () => null;
  const viewport = { clientWidth: 420, clientHeight: 540, parentElement: parent };
  state.host.current = viewport;
  globalThis.document = doc;
  globalThis.WheelEvent = { DOM_DELTA_LINE: 1, DOM_DELTA_PAGE: 2 };
  globalThis.ResizeObserver = class { observe() {} disconnect() {} };
  globalThis.requestAnimationFrame = () => 1;
  globalThis.cancelAnimationFrame = () => {};
  window.devicePixelRatio = 2;
  t.after(() => { for (const k of ['document','WheelEvent','ResizeObserver','requestAnimationFrame','cancelAnimationFrame']) delete globalThis[k]; });
  const calls = [], mouth = [];
  let onMouth;
  Object.assign(runtime.player, { onMouth: fn => { onMouth = fn; }, onPlaying() {} });
  Object.assign(runtime.avatar, { mount: async () => {}, dispose() {}, hitTest: () => true, setMouth: v => mouth.push(v) });
  runtime.zoomScale = 1; runtime.offsetY = 0; runtime.lastActivity = 0;
  mock('zoomPetWindow', async factor => { calls.push('wheel'); return factor; });
  mock('beginPetDrag', async (x,y) => { calls.push([x,y]); });
  mock('setPetHoverPttActive', async () => {});
  const attached = bridge.attachAvatar(runtime, runtime.avatar, viewport, assert.fail);
  const down = { button: 0, clientX: 20, clientY: 20, pointerId: 1, target: parent,
    currentTarget: { setPointerCapture() {}, hasPointerCapture: () => false }, preventDefault() {} };
  bridge.onAvatarDown(down); bridge.onAvatarMove({ ...down, clientX: 25 });
  await flush(); parent.dispatchEvent(wheel); await flush();
  onMouth(0.5); assert.deepEqual(mouth, [0.5]);
  runtime.alive = false;
  attached.stopPolling(); attached.disconnectLayout(); attached.detachHover(); attached.dispose();
  onMouth(1); parent.dispatchEvent(wheel); await flush();
  assert.deepEqual(mouth, [0.5]); assert.deepEqual(calls, [[40,40], 'wheel']);
});

test('cold Live2D startup shows the built-in sprite only when the model fails to load', async t => {
  const errors = [];
  const { mock, runtime, bridge } = fixture(t, { setAvatarError: message => { if (message) errors.push(message); } });
  const viewport = { parentElement: new EventTarget() };
  globalThis.document = new EventTarget();
  globalThis.ResizeObserver = class { observe() {} disconnect() {} };
  globalThis.requestAnimationFrame = () => 1;
  globalThis.cancelAnimationFrame = () => {};

  const model = Promise.withResolvers();
  const badModel = Promise.withResolvers();
  const liveMount = t.mock.method(Live2dAvatar.prototype, 'mount', () => model.promise);
  mock('setPetHoverPttActive', async () => {});
  Object.assign(runtime.player, { onMouth() {}, onPlaying() {} });
  const fallback = Object.assign(runtime.avatar, {
    mount: async () => {}, dispose() {}, setOffsetY() {}, setZoom() {},
  });
  const fallbackMount = t.mock.method(fallback, 'mount');
  const attached = bridge.attachAvatar(runtime, fallback, viewport, assert.fail);
  attached.stopPolling();
  t.after(() => {
    runtime.alive = false;
    attached.disconnectLayout();
    attached.detachHover();
    attached.dispose();
    for (const name of ['document', 'ResizeObserver', 'requestAnimationFrame', 'cancelAnimationFrame']) delete globalThis[name];
  });

  const avatar = { mode: 'live2d', cubismCorePath: 'core.js', live2dModelPath: 'model.model3.json' };
  assert.equal(fallbackMount.mock.callCount(), 0);
  attached.configure({ avatar }, [60, 30]);
  assert.equal(liveMount.mock.callCount(), 1);
  assert.equal(fallbackMount.mock.callCount(), 0);
  model.resolve();
  await attached.waitForAvatar();
  assert.ok(runtime.avatar instanceof Live2dAvatar);
  assert.equal(fallbackMount.mock.callCount(), 0);

  liveMount.mock.mockImplementation(() => badModel.promise);
  attached.configure({ avatar: { ...avatar, live2dModelPath: 'missing.model3.json' } }, [60, 30]);
  assert.equal(fallbackMount.mock.callCount(), 0);
  badModel.reject(new Error('model load failed'));
  await attached.waitForAvatar();
  assert.equal(runtime.avatar, fallback);
  assert.equal(fallbackMount.mock.callCount(), 1);
  assert.deepEqual(errors, ['model load failed']);
});

test('clear invalidates a manual screen capture before its response is delivered', async t => {
  const screens = [], delayed = Promise.withResolvers(), started = Promise.withResolvers();
  const { mock, chat, turns, runtime, audio } = fixture(t, { setScreenReply: x => screens.push(x) });
  mock('captureAndPeekScreen', () => { started.resolve(); return delayed.promise; });
  const pending = chat.peekScreen(false); await started.promise;
  turns.observeGeneration(runtime,'1'); delayed.resolve({speechText:'古い画面。'}); await pending;
  assert.equal(screens.filter(Boolean).length,0); assert.deepEqual(audio,[]);
});

for (const auto of [false, true]) {
  test(`privacy changes discard a late ${auto ? 'automatic' : 'manual'} screen bubble and speech`, async t => {
    const screens = [], delayed = Promise.withResolvers(), started = Promise.withResolvers();
    const { mock, chat, state, config, runtime, audio } = fixture(t, { setScreenReply: x => screens.push(x) });
    state.lastInteractionEndedAt.current = -Infinity;
    mock('captureAndPeekScreen', () => { started.resolve(); return delayed.promise; });
    const pending = chat.peekScreen(auto);
    await started.promise;
    runtime.config = { ...config, screenPeek: { ...config.screenPeek, ...(auto ? { autoEnabled: false } : { sendWindowTitle: false }) } };
    chat.applyChatConfig(runtime, config, runtime.config);
    delayed.resolve({ speechText: '古い画面。' });
    await pending;
    assert.deepEqual(screens, []);
    assert.deepEqual(audio, []);
  });
}

test('a submitted conversation recording forwards one transcript and its duration', async t => {
  const { mock, recording, writes } = fixture(t);
  mock('startMicRecording', async () => {});
  let transcriptions = 0;
  mock('stopMicAndTranscribe', async (opts, ordinaryChat) => {
    assert.equal(opts.studyMode, 'none');
    assert.equal(ordinaryChat, true);
    transcriptions++;
    return { asr: { backend: { kind: 'cpu' }, text: '雨だから帰る。' }, chatText: '雨だから、帰る。', durationMs: 120 };
  });
  mock('matchVoiceCommand', async text => { assert.equal(text, '雨だから帰る。'); return null; });
  const chats = [];
  mock('runChatTurn', async req => {
    chats.push(req);
    return { replyJp: 'はい。', speechText: 'はい。', ruby: [] };
  });
  await recording.startRecording();
  await recording.finishRecording();
  assert.equal(transcriptions, 1);
  assert.deepEqual(chats, [{ mode: 'explain', userText: '雨だから、帰る。', audioDurationMs: 120 }]);
  assert.equal(writes.at(-1).response.replyJp, 'はい。');
});

for (const study of [false, true]) {
  test(`route change during ${study ? 'study' : 'conversation'} recording asks for a retake`, async t => {
    const errors = [], chats = [];
    const { mock, recording } = fixture(t, { studyMode: study ? 'vocab' : undefined,
      canRecordStudy: true, setError: text => { if (text) errors.push(text); } });
    mock('startMicRecording', async () => {});
    mock('stopMicAndTranscribe', async () => { throw new Error('识别服务已更改，本段录音已丢弃，请重新录音。'); });
    mock('runChatTurn', async req => { chats.push(req); });
    await recording.startRecording(study ? { voiceMode: 'jpKana', resolve: assert.fail, reject: err => errors.push(err.message) } : undefined);
    await recording.finishRecording();
    assert.equal(errors.length, 1);
    assert.match(errors[0], /重新录音/);
    assert.deepEqual(chats, []);
  });
}

test('continuous capture excludes study, manual PTT and both screen peek paths', async t => {
  const { recording, chat, state, mock, runtime } = fixture(t, { setMode: () => assert.fail('study mode entered') });
  let opened = 0;
  mock('startContinuousConversation', async () => { opened++; });
  mock('stopContinuousConversation', async () => ({}));
  mock('startMicRecording', () => assert.fail('PTT during continuous conversation'));
  mock('captureAndPeekScreen', () => assert.fail('screen peek during continuous conversation'));
  runtime.pendingRecord = {};
  await recording.toggleContinuous();
  assert.equal(opened, 0);
  runtime.pendingRecord = undefined;
  state.autoPeekInFlightRef.current = true;
  await recording.toggleContinuous();
  assert.equal(opened, 0);
  state.autoPeekInFlightRef.current = false;
  await recording.toggleContinuous();
  assert.equal(opened, 1);
  await recording.startRecording();
  await chat.peekScreen(true);
  await chat.peekScreen(false);
  chat.chooseMode('vocab');
  assert.equal(runtime.turn, null);
  await recording.toggleContinuous();
  assert.equal(state.capture.current.continuous, false);
});

test('learning mode blocks continuous entry and hard mute discards pending turns', async t => {
  const { recording, runtime, state, mock } = fixture(t, { studyMode: 'vocab' });
  mock('startContinuousConversation', () => assert.fail('continuous capture opened'));
  await recording.toggleContinuous();
  runtime.turn = { stage: 'recording', micStart: Promise.resolve() };
  runtime.pendingRecord = {};
  state.capture.current.continuous = true;
  recording.applyMute(true);
  assert.equal(runtime.pendingRecord.end, 'cancel');
  assert.equal(runtime.turn, null);
  assert.equal(state.capture.current.continuous, false);
  await recording.startRecording();
  recording.acceptUtterance(utterance(0, 1, { text: 'late' }));
  assert.equal(runtime.turn, null);
});

test('hard mute blocks fresh PTT and continuous sessions outside study mode', async t => {
  const { recording, mock, state, runtime } = fixture(t);
  mock('startMicRecording', () => assert.fail('mic opened'));
  mock('startContinuousConversation', () => assert.fail('continuous opened'));
  recording.applyMute(true);
  assert.equal(state.capture.current.muted, true);
  await recording.startRecording();
  await recording.toggleContinuous();
  assert.equal(runtime.turn, null);
  assert.equal(state.capture.current.continuous, false);
});

test('Whisper cold first transcription gets 90 seconds', async () => {
  const { transcribeTimeout } = await vite.ssrLoadModule('/src/pages/pet/usePetRecording.ts');
  assert.equal(transcribeTimeout('localWhisper', false), 90000);
  assert.equal(transcribeTimeout('localWhisper', true), 45000);
  assert.equal(transcribeTimeout('cloudAi', false), 45000);
});

test('real playback pairs notifications on completion, interruption and source error', async () => {
  const { AvatarAudioPlayer } = await vite.ssrLoadModule('/src/avatar/audio_player.ts');
  const previous = new Map(['AudioContext', 'requestAnimationFrame', 'cancelAnimationFrame'].map(k => [k, globalThis[k]]));
  try {
    globalThis.requestAnimationFrame = () => 1;
    globalThis.cancelAnimationFrame = () => { };
    for (const envelope of [false, true]) for (const outcome of ['finish', 'stop', 'error']) {
      const started = Promise.withResolvers(), notices = [];
      let source, reads = 0;
      const envelopes = [];
      globalThis.AudioContext = class {
        state = 'running'; currentTime = 0;
        createAnalyser() { return { connect() { }, getFloatTimeDomainData() { } }; }
        async decodeAudioData() { return { numberOfChannels: 1, sampleRate: 16000, duration: .25, length: 4000, getChannelData() { ++reads; return new Float32Array(4000).fill(0.5); } }; }
        createBufferSource() { return source = { connect() { }, disconnect() { }, stop() { }, start() { assert.equal(envelopes.length, Number(envelope)); started.resolve(); if (outcome === 'error') throw Error('source failed'); } }; }
      };
      const player = new AvatarAudioPlayer(async (id, on) => { notices.push([id, on]); });
      if (envelope) player.onReferenceEnvelope = (id, frames) => {
        assert.deepEqual(notices, [[id, true]]); assert.equal(frames.length, 13);
        assert.ok(frames.every(db => Math.abs(db + 6.0206) < 0.001)); envelopes.push(frames);
      };
      const done = envelope
        ? player.playSequence(['いるよ'], async () => 'AA==', { requireAudible: true })
        : player.playWavBase64('AA==');
      await started.promise;
      if (outcome === 'stop') player.stop();
      if (outcome === 'finish') source.onended();
      if (outcome === 'error') await assert.rejects(done, /source failed/); else await done;
      assert.equal(reads, envelope ? 3 : 1); // start-offset scan plus optional audibility and envelope
      assert.equal(notices.length, 2);
      assert.deepEqual(notices, [[notices[0][0], true], [notices[0][0], false]]);
    }
  } finally { for (const [key, value] of previous) { if (value === undefined) delete globalThis[key]; else globalThis[key] = value; } }
});

test('only the active continuous generation starts one reply while listening', async t => {
  const { recording, state, mock, runtime } = fixture(t);
  state.capture.current.continuous = true;
  state.capture.current.generation = 7;
  const calls = [], acks = [], released = [];
  const reply = Promise.withResolvers();
  mock('ackContinuousUtterance', async (...args) => { acks.push(args); return args[2]; });
  mock('releaseContinuousTurn', async (...args) => released.push(args));
  mock('runChatTurn', async request => { calls.push(request); return reply.promise; });
  const event = utterance(7, 2);
  recording.acceptUtterance(utterance(6));
  recording.acceptUtterance(utterance(7, 1, { text: ' ' }));
  assert.equal(calls.length,0);
  recording.acceptUtterance(event);
  recording.acceptUtterance(event);
  await flush();
  assert.deepEqual(acks, [[6, 1, false], [7, 1, false], [7, 2, true]]);
  assert.equal(calls.length,1);
  assert.equal(calls[0].audioDurationMs,830);
  recording.applyMute(true);
  reply.resolve({ speechText:'stale' });
  await flush();
  assert.deepEqual(released, [[7, 2]]);
  assert.equal(runtime.turn,null);
});

function utterance(sessionGen, utteranceId = 1, overrides = {}) {
  return { sessionGen, utteranceId, seq: utteranceId * 2, text: 'こんにちは', durationMs: 830, asrElapsedMs: 12, ...overrides };
}

let commandSeq = 0;
function matched(action, fastPath = false) {
  return { text: '测试口令', durationMs: 700, asrElapsedMs: 15, sessionGen: 3, seq: ++commandSeq, fastPath,
    binding: { id: 'fixture', label: '测试动作', aliases: ['测试口令'], enabled: true, fastPath, action } };
}

for (const studyMode of ['jpKana', 'jpSentence']) {
  test(`PTT keeps ${studyMode} on the baseline recording path`, async t => {
    const { mock, recording } = fixture(t, { studyMode: 'vocab', canRecordStudy: true });
    mock('startMicRecording', async () => {});
    mock('stopMicAndTranscribe', async (opts, ordinaryChat) => {
      assert.equal(opts.studyMode, studyMode === 'jpKana' ? 'jpKana' : 'none');
      assert.equal(ordinaryChat, false);
      return { asr: { text: '雨だから帰る', backend: { kind: 'cpu' } }, chatText: '雨だから、帰る' };
    });
    mock('matchVoiceCommand', assert.fail);
    mock('runChatTurn', assert.fail);
    const answer = Promise.withResolvers();
    await recording.startRecording({ voiceMode: studyMode, resolve: answer.resolve, reject: answer.reject });
    await recording.finishRecording();
    assert.equal(await answer.promise, '雨だから帰る');
  });
}

test('PTT consumes a local command without a chat key or a chat call', async t => {
  const notices = [];
  const { mock, runtime, recording } = fixture(t, { setVoiceNotice: message => notices.push(message) });
  runtime.config.llm.apiKey = '';
  runtime.config.voiceCommands = { enabled: true };
  const chat = mock('runChatTurn', assert.fail);
  const hit = matched({ kind: 'mediaPause' });
  mock('startMicRecording', async () => {});
  mock('stopMicAndTranscribe', async () => ({
    durationMs: 500, chatText: '音楽を止めて、ください！',
    asr: { text: ' 音楽を止めてください！ ', elapsedMs: 10, backend: { kind: 'cpu' } },
  }));
  mock('matchVoiceCommand', async text => { assert.equal(text, '音楽を止めてください！'); return hit.binding; });
  const media = mock('executeSmtcCommand', async action => {
    assert.deepEqual(action, hit.binding.action);
    return { ok: true, message: '已暂停' };
  });
  await recording.startRecording();
  await recording.finishRecording();
  assert.equal(media.mock.callCount(), 1);
  assert.equal(chat.mock.callCount(), 0);
  assert.equal(notices.at(-1), '已暂停');
  assert.equal(runtime.turn, null);
});

for (const [kind, expected] of [['openVocab','vocab'], ['openPattern','pattern'], ['peekScreen',false]]) {
  test('continuous ' + kind + ' releases mic before changing mode or peeking', async t => {
    const order = [], stopped = Promise.withResolvers();
    const { mock, recording, state } = fixture(t, { controls: {
      chooseMode: mode => order.push(mode), peekScreen: async auto => order.push(auto),
    } });
    Object.assign(state.capture.current, { generation: 3, continuous: true });
    const chat = mock('runChatTurn', assert.fail);
    mock('stopContinuousConversation', async () => { order.push('stop'); await stopped.promise; });
    const done = recording.acceptCommand(matched({ kind }, kind === 'openVocab'));
    assert.deepEqual(order, ['stop']);
    stopped.resolve();
    await done;
    assert.deepEqual(order, ['stop', expected]);
    assert.equal(state.capture.current.continuous, false);
    assert.equal(chat.mock.callCount(), 0);
  });
}

test('stale commands are ignored and hard mute terminates the live session immediately', async t => {
  const { mock, recording, state } = fixture(t);
  Object.assign(state.capture.current, { generation: 3, continuous: true });
  const chat = mock('runChatTurn', assert.fail), muted = Promise.withResolvers();
  const mute = mock('setHardMute', async value => { assert.equal(value, true); return muted.promise; });
  const event = matched({ kind: 'hardMute' });
  await recording.acceptCommand({ ...event, sessionGen: 2 });
  assert.equal(mute.mock.callCount(), 0);
  const done = recording.acceptCommand(event);
  assert.equal(state.capture.current.muted, true);
  assert.equal(state.capture.current.continuous, false);
  muted.resolve({ hardMuted: true });
  await done;
  assert.equal(mute.mock.callCount(), 1);
  assert.equal(chat.mock.callCount(), 0);
});

test('local avatar, zoom and hide commands work with missing motion groups', async t => {
  const calls = [], cleared = new Set(), notices = [];
  const fields = ['setReply','setScreenReply','setTouchReaction','setTranscript','setError','setVoiceNotice'];
  const { mock, recording, state, runtime, expressions } = fixture(t, {
    ...Object.fromEntries(fields.map(k => [k, v => { if (!v) cleared.add(k); if (k === 'setVoiceNotice') notices.push(v); }])),
    controls: { zoomBy: n => calls.push(n), resetZoom: () => calls.push('reset') },
  });
  const chat = mock('runChatTurn', assert.fail);
  Object.assign(state.capture.current, { generation: 3, continuous: true });
  runtime.avatar.getCapabilities = () => ({ motionGroups: ['wave'], expressionNames: ['happy'] });
  runtime.avatar.playMotion = group => calls.push(group);
  for (const action of [{kind:'zoomIn'},{kind:'zoomOut'},{kind:'resetZoom'},{kind:'setExpression',expression:'happy'},
    {kind:'playMotion',group:'wave'},{kind:'playMotion',group:'absent'}]) {
    await recording.acceptCommand(matched(action));
  }
  assert.deepEqual(calls, [1.15, 0.87, 'reset', 'wave']);
  assert.deepEqual(expressions, ['happy']);
  assert.match(notices.at(-1), /没有动作/);
  cleared.clear();
  await recording.acceptCommand(matched({kind:'hideBubble'}));
  assert.deepEqual(cleared, new Set(fields));
  assert.equal(chat.mock.callCount(), 0);
});

test('a natural reply uses an available motion group matching its hint', async t => {
  const { runtime, chat, turns, mock } = fixture(t);
  const groups = [];
  runtime.avatar.playMotion = group => groups.push(group);
  runtime.avatar.getCapabilities = () => ({ motionGroups: ['Idle', 'WaveHand'], expressionNames: [] });
  mock('runChatTurn', async () => ({ speechText: 'はい。', replyJp: 'はい。', ruby: [], motionHint: 'greet' }));
  const turn = { stage: 'processing', mode: 'chat', requestedEnd: null };
  turns.beginTurn(runtime, turn);
  await chat.respond(runtime, turn, '手を振ってください');
  assert.deepEqual(groups, ['WaveHand']);
});

test('a custom wake reply uses one draw for both the bubble and spoken text', async t => {
  const notices = [];
  const { recording, runtime, audio } = fixture(t, { setVoiceNotice: text => notices.push(text) });
  runtime.config = { ...runtime.config, activeCharacterId: 'b', characters: [
    { id: 'a', wake: { wakeReplies: ['別の役'] } },
    { id: 'b', wake: { wakeReplies: ['   ', ' おかえり ', 'どうぞ'] } },
  ] };
  const random = t.mock.method(Math, 'random', () => 0.1);
  recording.acceptWake({ sessionGen: 8, seq: 2, label: 'テスト', chimeEnabled: false, hasContinuation: false });
  await flush();
  assert.deepEqual(notices, ['おかえり']);
  assert.deepEqual(audio, notices);
  assert.equal(random.mock.callCount(), 1);
});

test('pure wakes pick and play only the three short replies without calling chat', async t => {
  const notices = [], fallback = [];
  const { recording, state, runtime, mock, audio } = fixture(t, { setVoiceNotice: text => notices.push(text) });
  const chatCall = mock('runChatTurn', async () => assert.fail('wake must not call chat'));
  const random = t.mock.method(Math, 'random', () => 0);
  runtime.player.chime = async () => { fallback.push('chime'); };
  let stops = 0;
  runtime.player.stop = () => ++stops;
  runtime.player.playbackId = 55;
  const hit = { sessionGen: 8, seq: 2, label: 'にほんこちゃん', chimeEnabled: true, hasContinuation: false };
  recording.acceptWake(hit);
  recording.acceptWake(hit);
  await flush();
  assert.deepEqual(audio, ['どうしたの？']);
  assert.equal(state.capture.current.continuous, true);
  recording.acceptBarge({ sessionGen: 7, seq: 3, playbackId: 55 });
  recording.acceptBarge({ sessionGen: 8, seq: 3, playbackId: 54 });
  assert.equal(stops, 0);
  recording.acceptBarge({ sessionGen: 8, seq: 3, playbackId: 55 });
  assert.equal(stops, 1);
  recording.acceptWake({ ...hit, sessionGen: 9, hasContinuation: true });
  random.mock.mockImplementation(() => 0.5);
  recording.acceptWake({ ...hit, sessionGen: 10, chimeEnabled: false });
  await flush();
  assert.deepEqual(audio, ['どうしたの？', 'いるよ']);
  random.mock.mockImplementation(() => 0.99);
  mock('synthesizeWakeReply', async () => { throw new Error('cache miss'); });
  recording.acceptWake({ ...hit, sessionGen: 11 });
  await flush();
  assert.deepEqual(notices, ['どうしたの？', 'いるよ', 'なになに']);
  assert.deepEqual(fallback, ['chime']);
  assert.equal(chatCall.mock.callCount(), 0);
  assert.equal(state.capture.current.continuous, true);
});

test('study and screen capture release their independent wake holds', async t => {
  const { wakeHold } = await vite.ssrLoadModule('/src/pages/pet/usePetRecording.ts');
  const calls = []; t.mock.method(commands, 'setWakeExclusiveHold', async (...args) => calls.push(args));
  const endStudy = wakeHold('study', true), endScreen = wakeHold('screenPeek', true);
  endStudy(); endScreen();
  assert.deepEqual(calls, [['study', true], ['screenPeek', true], ['study', false], ['screenPeek', false]]);
});

test('managed engine failure exposes a retry and running clears the recovery prompt', async t => {
  const notices = [];
  const { voice, mock, runtime, config } = fixture(t, {setAivisFailure: value => notices.push(value)});
  const monitor = voice.attachStartupVoice(runtime, async () => {}, assert.fail);
  const failed = {phase:'failed', endpoint:'http://localhost:10101', message:'端口占用'};
  monitor.receiveStatus(failed);
  assert.equal(notices.at(-1), '端口占用');
  const start = mock('startAivisEngine', async (settings, speaker) => {
    assert.equal(settings, config.tts.aivis);
    assert.equal(speaker, config.tts.speakerId);
    return {phase:'running'};
  });
  await voice.restartAivis();
  assert.equal(start.mock.callCount(), 1);
  monitor.receiveStatus({phase:'running', endpoint:failed.endpoint});
  assert.equal(notices.at(-1), '');
  monitor.clearAivisNoticeTimer();
});

test('chat playback keeps a short first sentence and preserves internal commas', async t => {
  const { mock, chat, turns, runtime, audio } = fixture(t);
  mock('runChatTurn', async () => ({ speechText:'うん。今日は、いい天気だね。', expression:'happy', ruby:[] }));
  const turn = {stage:'processing', mode:'chat', requestedEnd:null};
  turns.beginTurn(runtime, turn);
  await chat.respond(runtime, turn, 'こんにちは');
  assert.deepEqual(audio, ['うん。', '今日は、いい天気だね。']);
});

test('closing the current bubble stops playback and clears its content', t => {
  const { chat, runtime, writes, state } = fixture(t);
  const stop = t.mock.method(runtime.player, 'stop', () => {});
  const revision = state.touchVoiceRevision.current;
  chat.dismissBubble('1');
  assert.equal(stop.mock.callCount(), 0);
  chat.dismissBubble(runtime.generation.current);
  assert.equal(stop.mock.callCount(), 1);
  assert.equal(state.touchVoiceRevision.current, revision + 1);
  assert.deepEqual(writes, [undefined]);
});

test('starting and canceling PTT stops speech while leaving the previous bubble readable', async t => {
  const { recording, runtime, writes, mock } = fixture(t);
  const stop = t.mock.method(runtime.player, 'stop', () => {});
  mock('startMicRecording', async () => {});
  mock('cancelMicRecording', async () => {});
  await recording.startRecording();
  assert.equal(stop.mock.callCount(), 1);
  assert.equal(runtime.turn.stage, 'recording');
  assert.deepEqual(writes, []);
  await recording.finishRecording('cancel');
  assert.deepEqual(writes, []);
});

test('bottom menu respects both preferences and keeps active session and mute recovery controls', async () => {
  const { petMicMenuVisibility } = await vite.ssrLoadModule('/src/pages/pet/PetPage.tsx');
  assert.deepEqual(petMicMenuVisibility(undefined, false, false), { continuousButton: true, hardMuteButton: false });
  const hidden = { showContinuousButton: false, showHardMuteButton: false };
  assert.deepEqual(petMicMenuVisibility(hidden, false, false), { continuousButton: false, hardMuteButton: false });
  assert.deepEqual(petMicMenuVisibility(hidden, true, true), { continuousButton: true, hardMuteButton: true });
  const visible = { showContinuousButton: true, showHardMuteButton: true };
  assert.deepEqual(petMicMenuVisibility(visible, false, false), { continuousButton: true, hardMuteButton: true });
});

test('disabling cloud sentence splitting synthesizes the whole reply once', async t => {
  const { chat, turns, runtime, mock, audio } = fixture(t);
  runtime.config.tts.mode = 'cloudAi';
  runtime.config.tts.cloudSplitSentences = false;
  const speechText = 'うん。今日は、いい天気だね。';
  mock('runChatTurn', async () => ({ speechText, expression: 'happy', ruby: [] }));
  const turn = { stage: 'processing', mode: 'chat', requestedEnd: null };
  turns.beginTurn(runtime, turn);
  await chat.respond(runtime, turn, 'こんにちは');
  assert.deepEqual(audio, [speechText]);
});

test('out-of-order hard mute notifications ignore stale sequence numbers', t => {
  const states = [];
  const { recording, state } = fixture(t, { setHardMuted: value => states.push(value) });
  recording.applyMute(true, 2);
  recording.applyMute(false, 3);
  recording.applyMute(true, 1);
  assert.equal(state.capture.current.muted, false);
  assert.deepEqual(states, [true, false]);
});

test('global PTT starts and submits without waiting on AudioContext unlock', async t => {
  const { mock, recording, runtime } = fixture(t);
  const unlock = Promise.withResolvers();
  runtime.player.unlock = () => unlock.promise;
  mock('startMicRecording', async () => ({ recording: true, muteSeq: 0 }));
  const stop = mock('stopMicAndTranscribe', async () => ({
    asr: { text: 'こんにちは', elapsedMs: 12 }, durationMs: 500, micStatus: { recording: false, muteSeq: 0 },
  }));
  mock('matchVoiceCommand', async () => null);
  mock('runChatTurn', async () => ({ speechText: '', replyJp: 'やあ', ruby: [] }));
  await recording.startRecording();
  assert.equal(runtime.turn?.stage, 'recording');
  await recording.finishRecording('submit');
  assert.equal(stop.mock.callCount(), 1);
});

test('exiting study mode cancels an active study recording and rejects wake during processing', async t => {
  const { mock, recording, turns, runtime } = fixture(t);
  const stopContinuous = mock('stopContinuousConversation', async () => ({ continuousActive: false, muteSeq: 0 }));
  turns.beginTurn(runtime, { stage: 'processing', mode: 'chat', requestedEnd: null });
  recording.acceptWake({ sessionGen: 10, label: 'にほんこちゃん', chimeEnabled: true, hasContinuation: false });
  assert.equal(stopContinuous.mock.callCount(), 1);

  const study = fixture(t, { mode: 'vocab', studyMode: 'vocab' });
  const cancel = study.mock('cancelMicRecording', async () => ({ recording: false, muteSeq: 0 }));
  let resolved = 'unset';
  const studyTurn = {
    stage: 'recording', mode: 'vocab', requestedEnd: null,
    micStart: Promise.resolve(), studyResolve: value => { resolved = value; },
  };
  study.turns.beginTurn(study.runtime, studyTurn);
  study.chat.chooseMode('chat');
  assert.equal(resolved, null);
  assert.equal(study.runtime.turn, null);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(cancel.mock.callCount(), 1);
});

test('stopping continuous mode preserves an in-flight cloud reply while hard mute clears transcript', async t => {
  const transcripts = [];
  const { recording, state, mock, runtime, writes, audio } = fixture(t, {
    setTranscript: value => transcripts.push(value),
  });
  Object.assign(state.capture.current, { continuous: true, generation: 5 });
  const delayed = Promise.withResolvers();
  mock('stopContinuousConversation', async () => ({ continuousActive: false, muteSeq: 0 }));
  mock('runChatTurn', async () => delayed.promise);

  recording.acceptUtterance(utterance(5, 1, { text: 'だってさ金いないし', durationMs: 6216, asrElapsedMs: 120 }));
  await flush();
  assert.equal(runtime.turn?.chatPending, true);
  assert.equal(transcripts.at(-1), 'だってさ金いないし');

  // Clicking end continuous stops listening without dropping the in-flight cloud reply.
  await recording.toggleContinuous();
  assert.equal(state.capture.current.continuous, false);
  assert.equal(runtime.turn?.continuous, false);
  assert.equal(runtime.turn?.chatPending, true);

  delayed.resolve({ replyJp: 'そっか、大変だね。', speechText: 'そっか、大変だね。', ruby: [] });
  await flush();
  assert.equal(writes.at(-1)?.response?.replyJp, 'そっか、大変だね。');
  assert.deepEqual(audio, ['そっか、大変だね。']);
  assert.equal(runtime.turn, null);

  // Hard mute still aborts an in-flight continuous reply and clears stale transcript.
  Object.assign(state.capture.current, { continuous: true, generation: 6 });
  const mutedDelayed = Promise.withResolvers();
  mock('runChatTurn', async () => mutedDelayed.promise);
  recording.acceptUtterance(utterance(6, 1, { text: '聞こえる？', durationMs: 1000, asrElapsedMs: 40 }));
  await flush();
  recording.applyMute(true);
  assert.equal(runtime.turn, null);
  assert.equal(transcripts.at(-1), '');
  mutedDelayed.resolve({ replyJp: '遅れた返事', speechText: '遅れた返事', ruby: [] });
  await flush();
  assert.deepEqual(writes.filter(Boolean).map(item => item.response.replyJp), ['そっか、大変だね。']);
});

test('continuous phases follow native sample boundaries and actual player output', async t => {
  const { continuousPhaseLabel: label } = await vite.ssrLoadModule('/src/pages/pet/PetPage.tsx');
  const phases = [];
  const { mock, recording } = fixture(t, { setPhase: phase => phases.push(phase) });
  mock('startContinuousConversation', async () => {});
  await recording.toggleContinuous();
  assert.deepEqual(phases, ['preparing']);
  const status = (seq, phase, sessionGen = 4) => recording.acceptState({ sessionGen, seq, phase, active: true, reason: '' });
  status(1, 'preparing');
  status(3, 'listening');
  status(2, 'preparing'); // delayed state must not undo current sample readiness
  status(9, 'speaking', 3);
  status(4, 'recognizing');
  status(5, 'thinking');
  status(6, 'playing');
  status(7, 'cooldown');
  status(8, 'listening');
  assert.deepEqual(phases, ['preparing', 'preparing', 'listening', 'recognizing', 'thinking', 'playing', 'cooldown', 'listening']);
  assert.equal(label('preparing', 'idle', false), '准备中');
  assert.equal(label('recognizing', 'idle', false), '识别中');
  assert.equal(label('thinking', 'processing', false), '思考中');
  assert.equal(label('thinking', 'playing', false), '准备播报');
  assert.equal(label('playing', 'playing', false), '准备播报');
  assert.equal(label('playing', 'playing', true), '播报中');
  assert.equal(label('cooldown', 'playing', false), '回声冷却中');
  assert.equal(label('listening', 'idle', false), '聆听中');
});

test('voice stop cancels before a racing native stopped event can detach the reply', async t => {
  const transcripts = [];
  const { mock, recording, state, runtime, writes } = fixture(t, { setTranscript: text => transcripts.push(text) });
  Object.assign(state.capture.current, { continuous: true, generation: 3 });
  const llm = Promise.withResolvers(), native = Promise.withResolvers(), released = [];
  mock('runChatTurn', () => llm.promise);
  mock('releaseContinuousTurn', async (...args) => released.push(args));
  mock('stopContinuousConversation', async gen => {
    assert.equal(gen, 3);
    assert.equal(runtime.turn, null);
    recording.acceptState({ sessionGen: 3, seq: 8, phase: 'idle', active: false, reason: 'stopped' });
    await native.promise;
  });
  recording.acceptUtterance(utterance(3));
  await flush();
  assert.equal(runtime.turn?.chatPending, true);
  const stopped = recording.acceptCommand(matched({ kind: 'stopContinuous' }));
  assert.equal(state.capture.current.continuous, false);
  assert.equal(transcripts.at(-1), '');
  assert.deepEqual(released, []);
  native.resolve();
  await stopped;
  llm.resolve({ speechText: '遅れた返事', ruby: [] });
  await flush();
  assert.deepEqual(released, [[3, 1]]);
  assert.deepEqual(writes.filter(Boolean), []);
});

for (const refusal of ['no LLM', 'clearing', 'touch', 'already turning', 'study']) {
  test(`continuous dispatch explicitly rejects ${refusal}`, async t => {
    const { mock, recording, state, runtime } = fixture(t, refusal === 'study' ? { studyMode: 'vocab' } : {});
    Object.assign(state.capture.current, { continuous: true, generation: 7 });
    if (refusal === 'no LLM') runtime.config.llm.apiKey = '';
    if (refusal === 'clearing') runtime.clearing = true;
    if (refusal === 'touch') state.touchBusyRef.current = true;
    if (refusal === 'already turning') runtime.turn = { stage: 'processing' };
    const acks = [];
    mock('ackContinuousUtterance', async (...args) => acks.push(args));
    mock('runChatTurn', assert.fail);
    mock('releaseContinuousTurn', assert.fail);
    recording.acceptUtterance(utterance(7));
    await flush();
    assert.deepEqual(acks, [[7, 1, false]]);
  });
}

for (const terminal of ['empty', 'LLM failure', 'TTS failure', 'cancel', 'chat generation', 'new session']) {
  test(`accepted continuous turn releases exactly once: ${terminal}`, async t => {
    const { mock, recording, state, turns, runtime } = fixture(t);
    const reply = Promise.withResolvers(), calls = [];
    Object.assign(state.capture.current, { continuous: true, generation: 7 });
    mock('ackContinuousUtterance', async (...args) => { calls.push(['ack', ...args]); return true; });
    mock('releaseContinuousTurn', async (...args) => calls.push(['release', ...args]));
    mock('runChatTurn', () => reply.promise);
    mock('synthesizeTts', async () => { throw new Error('TTS offline'); });
    // Status arrived first with a higher sequence. It cannot swallow the dispatch.
    recording.acceptState({ sessionGen: 7, seq: 3, phase: 'thinking', active: true, reason: '' });
    recording.acceptUtterance(utterance(7));
    await flush();
    assert.deepEqual(calls, [['ack', 7, 1, true]]);
    if (terminal === 'cancel') turns.cancelContinuousTurn(runtime);
    if (terminal === 'chat generation') turns.observeGeneration(runtime, '1');
    if (terminal === 'new session') {
      recording.acceptState({ sessionGen: 8, seq: 1, phase: 'preparing', active: true, reason: '' });
      recording.acceptState({ sessionGen: 7, seq: 99, phase: 'idle', active: false, reason: 'stopped' });
      assert.equal(state.capture.current.continuous, true);
    }
    if (terminal === 'LLM failure') reply.reject(new Error('LLM offline'));
    else reply.resolve({ speechText: terminal === 'empty' ? '' : 'はい。', ruby: [] });
    await flush();
    assert.deepEqual(calls, [['ack', 7, 1, true], ['release', 7, 1]]);
    assert.equal(runtime.turn, null);
  });
}

test('native refusal after a delayed ACK never starts an LLM turn', async t => {
  const { mock, recording, state, runtime } = fixture(t);
  Object.assign(state.capture.current, { continuous: true, generation: 7 });
  const ack = Promise.withResolvers(), released = [];
  mock('ackContinuousUtterance', () => ack.promise);
  mock('releaseContinuousTurn', async (...args) => released.push(args));
  mock('runChatTurn', assert.fail);
  recording.acceptUtterance(utterance(7));
  assert.ok(runtime.turn);
  ack.resolve(false);
  await flush();
  assert.equal(runtime.turn, null);
  assert.deepEqual(released, [[7, 1]]);
});

test('continuous turn stays owned through slow LLM, synthesis and playback completion', async t => {
  const stages = [], native = [];
  const { mock, recording, runtime, state } = fixture(t, { setStage: stage => stages.push(stage) });
  Object.assign(state.capture.current, { continuous: true, generation: 2 });
  const llm = Promise.withResolvers(), synth = Promise.withResolvers(), playback = Promise.withResolvers();
  mock('ackContinuousUtterance', async (gen, id, accept) => { native.push(['ack', gen, id]); return accept; });
  mock('releaseContinuousTurn', async (...args) => native.push(['release', ...args]));
  mock('runChatTurn', () => llm.promise);
  mock('synthesizeTts', () => synth.promise);
  runtime.player.playSequence = async ([part], synthesize) => {
    assert.equal(await synthesize(part, 0), 'wav');
    await playback.promise; // includes settlement of native playback-ended notification
    return true;
  };
  recording.acceptUtterance(utterance(2));
  await flush();
  assert.deepEqual(stages, ['processing']);
  assert.deepEqual(native, [['ack', 2, 1]]);
  llm.resolve({ speechText: 'はい。', ruby: [] });
  await flush();
  assert.deepEqual(stages, ['processing', 'playing']);
  assert.deepEqual(native, [['ack', 2, 1]]);
  synth.resolve({ wavBase64: 'wav' });
  await flush();
  assert.deepEqual(native, [['ack', 2, 1]]);
  playback.resolve();
  await flush();
  assert.deepEqual(native, [['ack', 2, 1], ['release', 2, 1]]);
  assert.deepEqual(stages, ['processing', 'playing', 'idle']);
});

test('cancel before native ACK releases pending ownership without starting chat', async t => {
  const { mock, recording, state, runtime, turns } = fixture(t);
  Object.assign(state.capture.current, { continuous: true, generation: 7 });
  const ack = Promise.withResolvers(), released = [];
  mock('ackContinuousUtterance', () => ack.promise);
  mock('releaseContinuousTurn', async (...args) => released.push(args));
  mock('runChatTurn', assert.fail);
  recording.acceptUtterance(utterance(7));
  turns.cancelContinuousTurn(runtime);
  assert.deepEqual(released, [[7, 1]]);
  ack.resolve(true);
  await flush();
  assert.deepEqual(released, [[7, 1]]);
});

test('all-zero continuous TTS is not announced as playback', async t => {
  const { AvatarAudioPlayer } = await vite.ssrLoadModule('/src/avatar/audio_player.ts');
  const previous = globalThis.AudioContext;
  globalThis.AudioContext = class {
    state = 'running';
    createAnalyser() { return { connect() {} }; }
    async decodeAudioData() { return { numberOfChannels: 1, getChannelData: () => new Float32Array(160) }; }
    createBufferSource() { assert.fail('silent clip started'); }
  };
  t.after(() => { if (previous) globalThis.AudioContext = previous; else delete globalThis.AudioContext; });
  const player = new AvatarAudioPlayer(assert.fail);
  assert.equal(await player.playSequence(['はい'], async () => 'AA==', { skipSilent: true }), false);
  assert.equal(player.playing, false);
});

test('thinking bubble only renders during processing and transient voice notices auto-hide', async () => {
  const { buildBubblePayload, shouldAutoHideVoiceNotice, VOICE_NOTICE_AUTO_HIDE_MS } =
    await vite.ssrLoadModule('/src/pages/pet/usePetChat.ts');
  const base = {
    studyMode: null, error: '', avatarError: '', peeking: false,
    screenReply: undefined, reply: undefined, chatOnly: false,
    transcript: 'だってさ金いないし', stage: 'processing',
    touchReaction: undefined, bubbleReplaying: false, voiceNotice: '',
  };
  assert.deepEqual(buildBubblePayload(base), {
    kind: 'status', statusText: '「だってさ金いないし」 · 思考中…',
  });
  // Once stage returns to idle, a leftover transcript must never freeze on "思考中…".
  assert.deepEqual(buildBubblePayload({ ...base, stage: 'idle' }), { kind: 'empty' });
  assert.deepEqual(
    buildBubblePayload({ ...base, stage: 'idle', voiceNotice: '已因闲置结束连续对话' }),
    { kind: 'status', statusText: '已因闲置结束连续对话' },
  );
  assert.equal(VOICE_NOTICE_AUTO_HIDE_MS, 5000);
  assert.equal(shouldAutoHideVoiceNotice('已因闲置结束连续对话'), true);
  assert.equal(shouldAutoHideVoiceNotice('どうしたの？'), true);
  assert.equal(shouldAutoHideVoiceNotice(''), false);
  assert.equal(shouldAutoHideVoiceNotice('配音引擎正在启动中…'), false);
  assert.equal(shouldAutoHideVoiceNotice('首次启用本地显卡识别正在编译加速组件，仅首次出现，后续约 0.2 秒…'), false);
});
