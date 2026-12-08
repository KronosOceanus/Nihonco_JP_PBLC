import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { jsx, jsxs, Fragment } from "react/jsx-runtime";
import ts from "typescript";
import { computeReadinessChecklist } from "../src/pages/settings/resourceCatalog.ts";

const source = readFileSync(new URL("../src/pages/settings/CloudVoicePresetField.tsx", import.meta.url), "utf8");
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
});
const exports = {};
new Function("exports", "require", outputText)(exports, (module) => {
  assert.equal(module, "react/jsx-runtime");
  return { jsx, jsxs, Fragment };
});
const { CloudVoicePresetField } = exports;

function elements(node, type) {
  if (Array.isArray(node)) return node.flatMap((child) => elements(child, type));
  if (!node || typeof node !== "object") return [];
  return [...(node.type === type ? [node] : []), ...elements(node.props.children, type)];
}

test("cloud voice field hides presets without a supported model", () => {
  for (const cloudModel of [null, "", "  ", "custom-voice", "qwen-tts", "qwen3-tts-vc-2026-01-22",
    "qwen3-tts-unknown", "cosyvoice-unknown", "cosyvoice-v3.5-flash", "qwen-audio-3.0-asr-flash", "tts-1-preview"]) {
    const field = CloudVoicePresetField({ tts: { cloudModel, cloudBaseUrl: "https://dashscope.aliyuncs.com" } });
    assert.deepEqual(elements(field, "button"), [], cloudModel);
    assert.deepEqual(elements(field, "datalist"), [], cloudModel);
    assert.equal(elements(field, "input")[0].props.list, undefined);
  }
});

test("cloud voice shortcuts and suggestions follow the model, with a voice-only patch", () => {
  const openAi = ["coral", "nova", "shimmer", "sage", "alloy", "ballad", "verse", "ash", "echo", "onyx", "fable"];
  for (const [cloudModel, ids] of [
    ["qwen3-tts-flash", ["Cherry", "Serena", "Chelsie", "Momo", "Vivian", "Moon", "Ethan"]],
    ["qwen3-tts-flash-realtime", ["Cherry", "Serena", "Chelsie", "Momo", "Vivian", "Moon", "Ethan"]],
    ["qwen-audio-3.0-tts-plus", ["longanlingxin", "longanlufeng"]],
    ["qwen-audio-3.1-tts-flash", ["longanlingxin", "longanlufeng"]],
    ["cosyvoice-v2", ["loongtomoka_v2", "loongtomoya_v2"]],
    ["cosyvoice-v3-flash", ["loongtomoka_v2", "loongtomoya_v2"]],
    ...["gpt-4o-mini-tts", "tts-1", "tts-1-hd"].map((model) => [model, openAi]),
  ]) {
    const tts = { cloudModel, cloudVoice: ids.at(-1) };
    const patches = [];
    const field = CloudVoicePresetField({ tts, onChange: (patch) => patches.push(patch) });
    const [datalist] = elements(field, "datalist");
    const [input] = elements(field, "input");
    assert.equal(input.props.list, datalist.props.id);
    assert.ok(input.props.placeholder.includes(ids[0]));
    assert.deepEqual(elements(datalist, "option").map((option) => option.props.value), ids);
    const buttons = elements(field, "button");
    assert.deepEqual(buttons.map((button) => button.props.title), ids);
    assert.deepEqual(buttons.filter((button) => button.props["aria-pressed"]).map((button) => button.props.title), [ids.at(-1)]);
    buttons[0].props.onClick();
    assert.deepEqual(patches, [{ cloudVoice: ids[0] }]);
    assert.equal(tts.cloudModel, cloudModel);
    assert.equal(elements(field, "p").length, Number(cloudModel.startsWith("qwen-audio")));
  }
});

test("Reazon punctuation remains optional in the resource readiness checklist", () => {
  const id = "reazon-punct-ja";
  const assets = [{ id, kind: "reazonPunctModel", status: "notInstalled", sha256: "verified" }];
  for (const reazonPauseComma of [false, true]) {
    const checklist = computeReadinessChecklist({
      asr: { providerMode: "reazonSpeechLocal", reazonPauseComma },
      wakeWord: { enabled: false },
      tts: { mode: "cloudAi" },
      petUi: {},
    }, assets);
    assert.ok(!checklist.groups.flatMap(({ items }) => items).some((item) => item.id === id));
    assert.equal(checklist.totalMissingCount, 0);
  }
});
