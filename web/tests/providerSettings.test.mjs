import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import * as jsxRuntime from "react/jsx-runtime";
import ts from "typescript";
import { cloudVoiceMode, normalizedCloudVoice, refreshVoiceDraft, switchCloudVoiceMode } from "../src/pages/settings/cloudVoiceSettings.ts";

test("a character voice update refreshes untouched draft fields and keeps an edited cloud slot together", () => {
  const previous = { cloudVoiceMode: "preset", cloudBaseUrl: "https://preset.example", cloudModel: "tts-1",
    cloudApiKey: "fixture-preset", cloudVoice: "alloy", cloudInactiveVoice: null, volumeScale: 1 };
  const saved = { ...previous, cloudModel: "tts-1-hd", cloudVoice: "nova" };
  assert.deepEqual(refreshVoiceDraft(previous, saved, { ...previous, volumeScale: 0.8 }),
    { ...saved, volumeScale: 0.8 });
  const cloneDraft = { ...previous, ...switchCloudVoiceMode(previous, "clone"), cloudVoice: "custom" };
  assert.deepEqual(refreshVoiceDraft(previous, saved, cloneDraft), cloneDraft);
});
import { providerDraftKey } from "../src/pages/settings/providerDraftKey.ts";

function loadComponent(file, modules) {
  const source = readFileSync(new URL("../src/pages/settings/" + file, import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  });
  const exports = {};
  new Function("exports", "require", outputText)(exports, (name) => {
    if (name === "react/jsx-runtime") return jsxRuntime;
    assert.ok(Object.hasOwn(modules, name), name);
    return modules[name];
  });
  return exports;
}

function elements(node, match) {
  if (Array.isArray(node)) return node.flatMap((child) => elements(child, match));
  if (!node?.props) return [];
  return [...(match(node) ? [node] : []), ...elements(node.props.children, match)];
}

function hooks() {
  const values = [];
  let cursor = 0;
  return {
    render(component, props) {
      cursor = 0;
      return component(props);
    },
    react: {
      useState(initial) {
        const index = cursor++;
        if (!(index in values)) values[index] = typeof initial === "function" ? initial() : initial;
        return [values[index], (next) => {
          values[index] = typeof next === "function" ? next(values[index]) : next;
        }];
      },
      useId: () => "test",
      useRef: (current) => ({ current }),
      useEffect: () => {},
      useCallback: (callback) => callback,
    },
  };
}

const pathPicker = { fieldStyle: "field", primaryButton: "primary", BrowseButton: () => null };
const providerModels = {
  useProviderModels: (_kind, baseUrl) => ({ canDetect: !!baseUrl }),
  DetectModels: () => null,
  ProviderModelField: () => null,
  ReasoningEffortField: () => null,
};
const main = { baseUrl: "https://dashscope.aliyuncs.com", apiKey: "fixture-main" };
const reload = (value) => JSON.parse(JSON.stringify(value));

test("Token Plan host and key show a warning while allowing clone voice refresh and preview", () => {
  for (const [cloudBaseUrl, cloudApiKey] of [
    ["https://token-plan.cn-beijing.aliyuncs.com", "fixture"],
    ["https://dashscope.aliyuncs.com", "sk-sp-fixture"],
  ]) {
    const { render, react } = hooks();
    const { VoiceClonePanel, cloneConnectionError } = loadComponent("VoiceClonePanel.tsx", {
      react, "./providerDraftKey": { providerDraftKey }, "../../bindings": {}, "../../errors": {},
      "./PathPicker": pathPicker, "./ProviderModels": providerModels,
    });
    assert.equal(cloneConnectionError(cloudBaseUrl, cloudApiKey), "");
    assert.ok(cloneConnectionError("https://dashscope.aliyuncs.com", " "));
    assert.ok(cloneConnectionError("https://token-plan.example.com", cloudApiKey));
    const tree = render(VoiceClonePanel, { tts: {
      cloudBaseUrl, cloudApiKey, cloudModel: "qwen-audio-3.1-tts-flash",
      cloudVoice: "qwen-audio-3.1-tts-flash-test-1", cloudVoiceLabels: {},
    }, llm: main });
    assert.ok(elements(tree, ({ props }) => props.role === "status" && props.children?.includes?.("Token Plan")).length);
    assert.equal(elements(tree, ({ props }) => props.role === "alert").length, 0);
    for (const text of ["刷新", "日语试听"]) {
      const button = elements(tree, ({ type, props }) => type === "button" && props.children === text)[0];
      assert.ok(button, text);
      assert.equal(button.props.disabled, false);
    }
    const [detect] = elements(tree, ({ type }) => type === providerModels.DetectModels);
    assert.equal(detect.props.state.canDetect, true);
    const [field] = elements(tree, ({ type }) => type === providerModels.ProviderModelField);
    assert.deepEqual(field.props.builtInModels.map(({ id }) => id), [
      "qwen-audio-3.1-tts-plus", "qwen-audio-3.1-tts-flash", "qwen-audio-3.0-tts-plus",
    ]);
  }
});

test("TTS profile switches survive saving and clearing an override keeps the other profile intact", () => {
  const preset = { cloudBaseUrl: "https://speech.example", cloudApiKey: "fixture-preset", cloudModel: "tts-1", cloudVoice: "nova" };
  const clone = { cloudBaseUrl: main.baseUrl, cloudApiKey: "fixture-clone", cloudModel: "qwen-audio-3.1-tts-flash", cloudVoice: "qwen-audio-3.1-tts-flash-name-1" };
  const select = (tts, mode) => ({ ...tts, ...switchCloudVoiceMode(tts, mode) });
  const tts = reload({ ...select(preset, "clone"), ...clone });
  assert.equal(cloudVoiceMode(clone), "clone");
  const reloadedPreset = reload(select(tts, "preset"));
  assert.deepEqual(normalizedCloudVoice(reloadedPreset), preset);
  const reloadedClone = reload(select(reloadedPreset, "clone"));
  assert.deepEqual(normalizedCloudVoice(reloadedClone), clone);
  const cleared = reload({ ...reloadedClone, ...normalizedCloudVoice({ ...reloadedClone, cloudApiKey: " " }) });
  assert.equal(cleared.cloudApiKey, null);
  assert.equal(providerDraftKey(main, cleared.cloudBaseUrl, cleared.cloudApiKey), main.apiKey);
  assert.deepEqual(normalizedCloudVoice(select(cleared, "preset")), preset);
});

test("cloud ASR reuse toggle edits only the flag and restores independent inputs after reload", () => {
  const { AsrSettingsFields } = loadComponent("AsrSettingsFields.tsx", {
    "./settingsNav": { useSettingsNav: () => () => {} },
    "./PathPicker": pathPicker, "./ProviderModels": providerModels,
  });
  let asr = { providerMode: "cloudAi", language: "ja", cloudReuseLlm: false,
    cloudBaseUrl: "https://speech.example", cloudApiKey: "fixture-asr", cloudModel: "asr-test" };
  const original = { ...asr };
  const render = () => AsrSettingsFields({ asr, reuseLlm: asr.cloudReuseLlm, resources: { assets: [] },
    patch: (change) => { asr = { ...asr, ...change }; } });
  const toggle = (checked) => elements(render(), ({ props }) => props.type === "checkbox")[0].props.onChange({ target: { checked } });
  toggle(true);
  asr = reload(asr);
  assert.equal(asr.cloudApiKey, original.cloudApiKey);
  assert.equal(elements(render(), ({ props }) => props.type === "password").length, 0);
  toggle(false);
  assert.deepEqual(asr, original);
  assert.equal(elements(render(), ({ props }) => props.type === "password")[0].props.value, original.cloudApiKey);
});

test("vision reuse keeps independent URL, key, model and reasoning in the submitted config", async () => {
  const original = { visionReuseLlm: false, visionBaseUrl: "https://vision.example", visionApiKey: "fixture-vision",
    visionModel: "vision-test", visionReasoningEffort: "low", autoIntervalMins: 10, blockedWindowKeywords: [] };
  let initial = original;
  function mount() {
    const { render, react } = hooks();
    const { ScreenPeekSettings } = loadComponent("ScreenPeekSettings.tsx", {
      react, "./PathPicker": pathPicker, "./ProviderModels": providerModels,
      "./StickySaveBar": { StickySaveBar: () => null },
    });
    const view = () => render(ScreenPeekSettings, { initial, llm: main,
      save: async (draft) => ({ screenPeek: (initial = reload(draft)) }) });
    return {
      toggle(checked) {
        elements(view(), ({ props }) => props.type === "checkbox").at(-1).props.onChange({ target: { checked } });
      },
      submit() {
        return elements(view(), ({ type }) => type === "form")[0].props.onSubmit({ preventDefault() {} });
      },
      view,
    };
  }
  const before = mount();
  before.toggle(true);
  await before.submit();
  assert.deepEqual(initial, { ...original, visionReuseLlm: true });
  const after = mount();
  after.toggle(false);
  assert.equal(elements(after.view(), ({ props }) => props.type === "password")[0].props.value, original.visionApiKey);
  await after.submit();
  assert.deepEqual(initial, original);
});

test("the model picker keeps built-ins first, deduplicates detections and accepts custom input", () => {
  const { render, react } = hooks();
  const { ProviderModelField } = loadComponent("ProviderModels.tsx", {
    react, "./providerDraftKey": { providerDraftKey }, "../../bindings": {}, "./PathPicker": pathPicker,
  });
  const plus = { id: "qwen-audio-3.1-tts-plus", ownedBy: null, recommended: true };
  const detected = { id: "cosyvoice-v3-plus", ownedBy: null, recommended: false };
  const builtInModels = [{ ...plus, label: "推荐 · 高质量" }];
  let value = plus.id;
  const view = () => render(ProviderModelField, { value, label: "目标合成模型", builtInModels,
    state: { result: { models: [detected, plus] } }, onChange: (id) => { value = id; } });
  const input = () => elements(view(), ({ type }) => type === "input")[0];
  input().props.onClick();
  assert.deepEqual(elements(view(), ({ props }) => props.role === "option").map(({ key }) => key), [plus.id, detected.id]);
  input().props.onChange({ target: { value: "custom-tts" } });
  assert.equal(value, "custom-tts");
});
