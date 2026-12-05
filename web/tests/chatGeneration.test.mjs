import assert from 'node:assert/strict';
import test from 'node:test';
import { ChatGeneration, MicCommandQueue } from '../src/pages/pet/chatGeneration.ts';

// The two windows may receive a new payload, its clear event, and a previous
// generation's delayed clear in different orders.
test('new content survives duplicate and reordered clear deliveries', () => {
  for (const clearFirst of [true, false]) {
    const pet = new ChatGeneration();
    const bubble = new ChatGeneration();
    let audioStops = 0;
    let text = 'old';
    const wipe = () => { text = ''; };
    pet.observe('2', () => { audioStops++; });
    if (clearFirst) bubble.observe('2', wipe);
    if (bubble.observe(pet.current, wipe)) text = 'new';
    for (const late of ['1', '0', '2']) {
      bubble.observe(late, wipe);
      pet.observe(late, () => { audioStops++; });
    }
    assert.equal(bubble.observe('1', wipe), false);
    assert.equal(text, 'new');
    assert.equal(audioStops, 1);
  }
});

test('native cancel drains after a late start and before the next generation records', async () => {
  const mic = new MicCommandQueue();
  const generation = new ChatGeneration();
  const first = Promise.withResolvers();
  const started = Promise.withResolvers();
  const calls = [];
  const oldStart = mic.run(async () => {
    calls.push('old-start');
    started.resolve();
    await first.promise;
  });
  await started.promise;
  generation.observe('1', () => { void mic.run(async () => { calls.push('old-cancel'); }); });
  const newStart = mic.run(async () => { calls.push('new-start'); });
  generation.observe('1', () => { throw Error('late clear cancelled the new turn'); });
  assert.deepEqual(calls, ['old-start']);
  first.resolve();
  await Promise.all([oldStart, newStart]);
  assert.deepEqual(calls, ['old-start', 'old-cancel', 'new-start']);
});

test('failed cleanup still releases the recorder for the new generation', async () => {
  const mic = new MicCommandQueue();
  const cancel = mic.run(async () => { throw Error('recorder already stopped'); });
  const start = mic.run(async () => 'recording');
  await assert.rejects(cancel);
  assert.equal(await start, 'recording');
});

test('malformed or out-of-range IPC generations cannot move the window watermark', () => {
  const generation = new ChatGeneration();
  for (const value of ['01', -1, 99, '18446744073709551616']) {
    assert.equal(generation.observe(value, assert.fail), false);
  }
  let advances = 0;
  generation.observe('9007199254740993', () => { advances++; });
  generation.observe('9007199254740992', assert.fail);
  assert.equal(advances, 1);
});
