import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer } from 'vite';

let vite, commands, PetPage, CompactPetBar, LlmSettingsPanel, clampCompactOffset, toolbarClearance;
before(async () => {
  vite = await createServer({
    root: fileURLToPath(new URL('../', import.meta.url)), configFile: false,
    optimizeDeps: { noDiscovery: true, include: [] }, esbuild: { jsx: 'automatic' },
    server: { middlewareMode: true, ws: false, hmr: false, watch: null },
    plugins: [{
      name: 'pet-toolbar-fixture',
      enforce: 'pre',
      transform(code, id) {
        if (id.endsWith('/pet/usePetState.ts')) {
          return code.replace('export function usePetState()', 'function originalState()').concat(
            '\nexport function usePetState() { return globalThis.petToolbarFixture(originalState()); }\n');
        }
      },
    }],
  });
  ({ commands } = await vite.ssrLoadModule('/src/bindings.ts'));
  ({ PetPage } = await vite.ssrLoadModule('/src/pages/pet/PetPage.tsx'));
  ({ CompactPetBar } = await vite.ssrLoadModule('/src/pages/pet/CompactPetBar.tsx'));
  ({ LlmSettingsPanel } = await vite.ssrLoadModule('/src/pages/settings/LlmSettingsPanel.tsx'));
  ({ clampCompactOffset, toolbarClearance } = await vite.ssrLoadModule('/src/pages/pet/usePetToolbar.ts'));
});
after(async () => { delete globalThis.petToolbarFixture; await vite?.close(); });

function find(nodes, match) {
  for (const node of [nodes].flat(Infinity)) {
    if (!node?.props) continue;
    if (match(node)) return node;
    const child = find(node.props.children, match);
    if (child) return child;
  }
}

function renderPet({ collapsed, studyMode = null, darkMode = false, hardMuted = false, continuous = false }) {
  const menu = { collapsed, compactOffsetY: 88, showSettingsButton: true };
  const config = { petUi: { menu, darkMode, bubble: {} }, asr: { language: 'ja' }, llm: { apiKey: 'fixture' } };
  globalThis.petToolbarFixture = state => {
    state.capture.current = { muted: hardMuted, continuous, generation: 0 };
    state.session.current = { config, alive: true, player: {} };
    return { ...state, config, menu, expanded: !collapsed, studyMode, hardMuted, continuous,
      phase: continuous ? 'listening' : 'idle', ready: true, canStartTurn: true };
  };
  let root, controls;
  function Probe() {
    root = PetPage();
    const bar = find(root, node => node.type === CompactPetBar);
    if (bar) controls = CompactPetBar(bar.props);
    return root;
  }
  const html = renderToStaticMarkup(createElement(Probe));
  return { html, root, controls };
}

test('compact mode renders the input and three controls, and the rainbow mic starts native conversation', async t => {
  const start = t.mock.method(commands, 'startContinuousConversation', async () => {});
  const { html, controls } = renderPet({ collapsed: true });
  assert.match(html, /pet-compact-bar/);
  assert.match(html, /aria-label="对话输入"/);
  assert.match(html, /aria-label="语音输入 · 按住说话，Esc 取消"/);
  assert.match(html, /aria-label="设置"/);
  assert.match(html, /placeholder="此处输入文字，回车发送"/);
  assert.match(html, /aria-label="开启连续对话"[^>]*><svg[^>]*data-rainbow="true"/);
  assert.equal((html.match(/<button[^>]*class="pet-compact-button/g) ?? []).length, 3);
  find(controls, node => node.props['aria-label'] === '开启连续对话').props.onClick();
  assert.equal(start.mock.callCount(), 1);
  assert.deepEqual(start.mock.calls[0].arguments[0], { language: 'ja', translate: false, studyMode: 'none' });
});

test('the compact gear isolates right drag, and full mode retains its ordinary settings button', t => {
  const openSettings = t.mock.method(commands, 'openSettingsWindow', async () => {});
  const compact = renderPet({ collapsed: true });
  const gear = find(compact.controls, node => node.props['aria-label'] === '设置');
  const captured = [];
  const pointer = { pointerId: 5, button: 2, clientY: 140, preventDefault() { captured.push('prevent'); },
    stopPropagation() { captured.push('stop'); }, currentTarget: { setPointerCapture(id) { captured.push(id); } } };
  gear.props.onPointerDown({ ...pointer, button: 0 });
  assert.deepEqual(captured, []);
  gear.props.onPointerDown(pointer);
  assert.deepEqual(captured, ['prevent', 'stop', 5]);
  gear.props.onPointerUp({ ...pointer, currentTarget: { hasPointerCapture: () => false } });
  gear.props.onClick({ button: 0, detail: 1 });
  assert.equal(openSettings.mock.callCount(), 0);
  gear.props.onPointerDown({ ...pointer, button: 0 });
  gear.props.onClick({ button: 0, detail: 1 });
  assert.equal(openSettings.mock.callCount(), 1);

  const full = renderPet({ collapsed: false });
  assert.doesNotMatch(full.html, /pet-compact-bar|按住右键上下拖动简洁栏/);
  const fullGear = find(full.root, node => node.type === 'button' && node.props.children === '设置');
  assert.equal(fullGear.props.onPointerDown, undefined);
  assert.doesNotMatch(renderPet({ collapsed: true, studyMode: 'vocab' }).html, /pet-compact-bar/);
});

test('compact mode exposes live phase, hard-mute recovery and the selected theme', async () => {
  const active = renderPet({ collapsed: true, darkMode: true, continuous: true });
  assert.match(active.html, /data-dark="true"/);
  assert.match(active.html, /aria-label="聆听中（可以说了） · 点击结束连续对话"/);
  assert.match(active.html, /data-continuous="true"/);
  const muted = renderPet({ collapsed: true, hardMuted: true });
  assert.doesNotMatch(muted.html, /data-dark="true"/);
  const recovery = find(muted.controls, node => node.props['data-muted']);
  assert.equal(recovery.props.disabled, false);
  assert.match(recovery.props.title, /点击解除/);
  const css = await readFile(new URL('../src/index.css', import.meta.url), 'utf8');
  assert.match(css, /\.pet\[data-dark="true"\] \.pet-compact-bar \{\s*--compact-surface:/);
});

test('compact offset respects both boundaries and only contributes to compact clearance', () => {
  assert.equal(clampCompactOffset(-1, 50, 350, 400), 0);
  assert.equal(clampCompactOffset(400, 50, 350, 400), 292);
  assert.equal(clampCompactOffset(350, 50, 500, 120), 70);
  assert.equal(clampCompactOffset(350, 50, 500, 45), 0);
  assert.equal(toolbarClearance(42, true, 8, 70), 120);
  assert.equal(toolbarClearance(72, false, 8, 70), 72);
});

test('the collapsed operation manual follows onboarding and precedes connection settings', async () => {
  const html = renderToStaticMarkup(createElement(LlmSettingsPanel, {
    draft: { baseUrl: '', apiKey: '', model: '', temperature: '0.7', timeoutSecs: '30', reasoningEffort: 'auto' },
    models: {}, status: { text: '' },
  }));
  assert.match(html, /<details class="group rounded-xl[^>]*>\s*<summary class="inline-flex w-fit justify-self-start[^>]*>.*<span>操作说明<\/span>/);
  assert.match(html, /按住鼠标右键上下拖动设置按钮（⚙）/);
  assert.match(html, /操作说明.*连接与模型/);
  const parent = await readFile(new URL('../src/pages/settings/SettingsPage.tsx', import.meta.url), 'utf8');
  assert.match(parent, /重新打开新手引导<\/button>\s*<\/div>\)\}\s*<LlmSettingsPanel/);
});
