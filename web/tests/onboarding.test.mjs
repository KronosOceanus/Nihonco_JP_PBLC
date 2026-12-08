import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildOnboardingVoicePatch, getOnboardingAssetIds, getOnboardingAssets, initialAppliedOnboarding, onboardingSelectionMatchesApplied, shouldAutoOpenOnboarding,
} from '../src/pages/settings/onboardingModel.ts';

function freshConfig() {
  return {
    onboarding: { status: 'pending', selectedProfile: null },
    llm: { apiKey: '' },
    asr: { providerMode: 'reazonSpeechLocal', reazonVariant: 'int8', modelId: 'existing-model', language: 'ja' },
    tts: { mode: 'voicevoxBuiltin', externalUrl: null, aivis: { engineDir: null, port: 10101, autoStart: false } },
  };
}

function autoOpen(config, assets = [], assetsScanned = true) {
  return shouldAutoOpenOnboarding({ config, assets, assetsScanned });
}

test('CUDA stays optional in every onboarding profile and preserves saved preferences', () => {
  const config = freshConfig();
  config.tts.aivis = {
    ...config.tts.aivis, engineDir: 'C:/AivisSpeech', preferCuda: true, cudaEngineDir: 'C:/AivisCuda',
  };
  for (const profile of ['cloud', 'lightweight', 'heavy']) {
    const assets = getOnboardingAssetIds(profile, 'reazonInt8');
    assert.ok(!assets.includes('aivis-cuda128-pack'));
    const { tts } = buildOnboardingVoicePatch(config, profile, 'reazonInt8');
    assert.deepEqual(tts.aivis, config.tts.aivis);
  }
});

test('new setups wait for both config and the initial asset scan', () => {
  const config = freshConfig();
  assert.equal(autoOpen(config), true);
  assert.equal(autoOpen(config, [], false), false);
  assert.equal(autoOpen(null), false);
});

test('an interrupted selection resumes and lists only supported assets still missing', () => {
  const config = freshConfig();
  config.onboarding.selectedProfile = 'lightweight';
  config.llm.apiKey = 'configured';
  const voice = { id: 'voicevox-15-sayo', kind: 'voicevoxVvm', status: 'installed' };
  const dictionary = { id: 'open-jtalk-dict', kind: 'openJtalkDict', status: 'notInstalled' };
  const asr = { id: 'reazonspeech-ja-int8', kind: 'reazonSpeechModel', status: 'error' };
  const tokenizer = { id: 'lindera-ipadic', kind: 'linderaDict', status: 'installed' };
  const vad = { id: 'silero-vad', kind: 'sileroVadModel', status: 'downloading' };
  const assets = [asr, vad, dictionary, voice, { id: 'optional', status: 'notInstalled' }, tokenizer];
  assert.equal(autoOpen(config, assets), true);
  assert.deepEqual(getOnboardingAssets('lightweight', 'reazonInt8', assets), {
    installed: [voice, tokenizer], missing: [dictionary, asr, vad],
  });
  assert.deepEqual(getOnboardingAssets('cloud', undefined, assets), { installed: [], missing: [] });
});

test('configured legacy users and users with local voice assets upgrade quietly', () => {
  const config = freshConfig();
  for (const kind of ['reazonSpeechModel', 'whisperModel', 'voicevoxVvm', 'openJtalkDict']) {
    assert.equal(autoOpen(config, [{ kind, status: 'installed' }]), false, kind);
    assert.equal(autoOpen(config, [{ kind, status: 'notInstalled' }]), true, kind);
  }
  assert.equal(autoOpen(config, [{ kind: 'linderaDict', status: 'installed' }]), true);
  config.llm.apiKey = '   ';
  config.tts.aivis.engineDir = '   ';
  assert.equal(autoOpen(config), true);
  config.llm.apiKey = ' configured ';
  assert.equal(autoOpen(config), false);
  config.llm.apiKey = '';
  config.tts.aivis.engineDir = ' C:/AivisSpeech ';
  assert.equal(autoOpen(config), false);
});

test('completed and skipped setups do not reopen even with a saved selection', () => {
  const config = freshConfig();
  for (const status of ['completed', 'skipped']) {
    config.onboarding = { status, selectedProfile: 'lightweight' };
    assert.equal(autoOpen(config), false, status);
  }
});

test('the optional punctuation model is outside every onboarding profile', () => {
  const asset = { id: 'reazon-punct-ja', kind: 'reazonPunctModel', status: 'installed' };
  for (const profile of ['cloud', 'lightweight', 'heavy']) {
    for (const asr of ['reazonInt8', 'reazonFp32', 'whisperSmall', 'whisperLargeTurbo']) {
      assert.ok(!getOnboardingAssetIds(profile, asr).includes(asset.id));
      assert.deepEqual(getOnboardingAssets(profile, asr, [asset]), { installed: [], missing: [] });
    }
  }
  assert.equal(autoOpen(freshConfig(), [asset]), true);
});

const choices = [
  ['cloud', undefined, [], { mode: 'cloudAi' }, { providerMode: 'cloudAi', language: 'auto' }],
  ['lightweight', 'reazonInt8',
    ['voicevox-15-sayo', 'open-jtalk-dict', 'lindera-ipadic', 'reazonspeech-ja-int8', 'sherpa-onnx-win-x64', 'silero-vad'],
    { mode: 'voicevoxBuiltin' }, { providerMode: 'reazonSpeechLocal', reazonVariant: 'int8', language: 'ja' }],
  ['lightweight', 'whisperSmall',
    ['voicevox-15-sayo', 'open-jtalk-dict', 'lindera-ipadic', 'whisper-ggml-small-q5_1'],
    { mode: 'voicevoxBuiltin' }, { providerMode: 'localWhisper', modelId: 'ggml-small-q5_1', language: 'auto' }],
  ['heavy', 'reazonFp32', ['lindera-ipadic', 'reazonspeech-ja-fp32', 'sherpa-onnx-win-x64', 'silero-vad'],
    { mode: 'externalHttp', externalUrl: 'http://127.0.0.1:12345' },
    { providerMode: 'reazonSpeechLocal', reazonVariant: 'fp32', language: 'ja' }],
  ['heavy', 'whisperLargeTurbo', ['lindera-ipadic', 'whisper-ggml-large-v3-turbo-q5_0'],
    { mode: 'externalHttp', externalUrl: 'http://127.0.0.1:12345' },
    { providerMode: 'localWhisper', modelId: 'ggml-large-v3-turbo-q5_0', language: 'auto' }],
];

for (const [profile, asrChoice, assets, ttsPatch, asrPatch] of choices) {
  test(`${profile}${asrChoice ? ` / ${asrChoice}` : ''} uses the contracted assets and voice settings`, () => {
    const config = freshConfig();
    Object.assign(config.tts, {
      externalUrl: '  ', mode: 'cloudAi', cloudBaseUrl: 'https://tts.example/v1',
      cloudApiKey: 'tts-key', cloudModel: 'tts-model', cloudVoice: 'voice',
      aivis: { engineDir: 'C:/AivisSpeech', port: 12345, autoStart: true, useGpu: true },
    });
    Object.assign(config.asr, {
      providerMode: 'localWhisper', reazonVariant: 'fp32', language: 'zh',
      cloudBaseUrl: 'https://asr.example/v1', cloudApiKey: 'asr-key', cloudModel: 'asr-model',
    });
    const original = structuredClone(config);
    assert.deepEqual(getOnboardingAssetIds(profile, asrChoice), assets);
    assert.deepEqual(buildOnboardingVoicePatch(config, profile, asrChoice), {
      tts: { ...original.tts, ...ttsPatch }, asr: { ...original.asr, ...asrPatch },
    });
    assert.deepEqual(config, original);
  });
}

test('heavy setup overrides stale external URL and completion requires applying current selection', () => {
  const config = freshConfig();
  config.tts.externalUrl = 'https://old-voicevox.example/v1';
  assert.equal(buildOnboardingVoicePatch(config, 'heavy', 'reazonFp32').tts.externalUrl, 'http://127.0.0.1:10101');
  const applied = { profile: 'heavy', asrChoice: 'reazonFp32' };
  assert.equal(onboardingSelectionMatchesApplied('heavy', 'reazonFp32', applied), true);
  assert.equal(onboardingSelectionMatchesApplied('heavy', 'whisperLargeTurbo', applied), false);
  assert.equal(onboardingSelectionMatchesApplied('cloud', undefined, applied), false);
  assert.equal(onboardingSelectionMatchesApplied('heavy', 'reazonFp32', null), false);
  const savedHeavy = { ...config, ...buildOnboardingVoicePatch(config, 'heavy', 'reazonFp32'), onboarding: { status: 'pending', selectedProfile: 'heavy' } };
  assert.deepEqual(initialAppliedOnboarding(savedHeavy), { profile: 'heavy', asrChoice: 'reazonFp32' });
  assert.equal(initialAppliedOnboarding({ ...config, onboarding: { status: 'pending', selectedProfile: 'heavy' } }), null);
});
