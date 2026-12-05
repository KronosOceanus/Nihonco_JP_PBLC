import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer } from 'vite';

test('one compound reading spans clickable tokenizer boundaries', async () => {
  const vite = await createServer({
    root: fileURLToPath(new URL('../', import.meta.url)), configFile: false,
    optimizeDeps: { noDiscovery: true, include: [] },
    esbuild: { jsx: 'automatic' }, server: { middlewareMode: true, hmr: false, watch: null },
  });
  try {
    const { JapaneseTextContent } = await vite.ssrLoadModule('/src/pages/pet/JapaneseText.tsx');
    const render = (showFurigana) => renderToStaticMarkup(createElement(JapaneseTextContent, {
      text: '東京都です。', ruby: [{ text: '東京都', reading: 'とうきょうと' }],
      tokens: ['東京', '都', 'です'].map((surface) => ({ surface, pos: '名詞' })),
      showFurigana, onLookup() {},
    }));
    const shown = render(true);
    assert.match(shown, /<ruby><span[^>]*aria-label="查词 東京"[^>]*>東京<\/span><span[^>]*aria-label="查词 都"[^>]*>都<\/span><rt>とうきょうと<\/rt><\/ruby>/u);
    assert.equal(shown.replace(/<rt>.*?<\/rt>|<[^>]+>/gu, ''), '東京都です。');
    assert.doesNotMatch(render(false), /<rt>/u);
  } finally {
    await vite.close();
  }
});
