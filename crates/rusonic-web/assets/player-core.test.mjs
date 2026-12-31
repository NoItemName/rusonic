// Tests de la lógica pura del reproductor: node --test crates/rusonic-web/assets/
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { shuffleArray, nextIndex, restoreOrder } from './player-core.js';

test('shuffleArray permuta sin perder ni duplicar elementos', () => {
  const arr = ['a', 'b', 'c', 'd', 'e', 'f'];
  const shuffled = shuffleArray(arr.slice());
  assert.deepEqual(shuffled.slice().sort(), arr.slice().sort());
  assert.equal(new Set(shuffled).size, arr.length);
});

test('shuffleArray no rompe arrays vacíos o de un elemento', () => {
  assert.deepEqual(shuffleArray([]), []);
  assert.deepEqual(shuffleArray(['x']), ['x']);
});

test('nextIndex: con repeat off al final no hay próxima pista', () => {
  assert.equal(nextIndex(3, 2, 'off'), null);
});

test('nextIndex: con repeat all al final vuelve a 0', () => {
  assert.equal(nextIndex(3, 2, 'all'), 0);
});

test('nextIndex: con repeat one vuelve la misma pista', () => {
  assert.equal(nextIndex(3, 1, 'one'), 1);
});

test('nextIndex: avanza hacia el final con off y all', () => {
  for (const mode of ['off', 'all']) {
    assert.equal(nextIndex(3, 0, mode), 1);
    assert.equal(nextIndex(3, 1, mode), 2);
  }
  // Con 'one' nunca avanza: vuelve la misma.
  assert.equal(nextIndex(3, 0, 'one'), 0);
});

test('nextIndex: fuera de rango no tiene próxima pista', () => {
  assert.equal(nextIndex(3, -1, 'off'), null);
  assert.equal(nextIndex(3, 3, 'all'), null);
});

test('restoreOrder conserva la pista actual en su posición original', () => {
  const original = [
    { path: 'a.mp3' },
    { path: 'b.mp3' },
    { path: 'c.mp3' },
  ];
  // Cola barajada: la actual (b) está primera; al apagar el shuffle el orden
  // vuelve al original y b queda en su posición (1).
  const shuffled = [{ path: 'b.mp3' }, { path: 'c.mp3' }, { path: 'a.mp3' }];
  const restored = restoreOrder(original, shuffled[0]);
  assert.deepEqual(restored.queue, original);
  assert.equal(restored.index, 1);
});

test('restoreOrder: si la pista actual ya no está, la posición vuelve a 0', () => {
  const original = [{ path: 'a.mp3' }, { path: 'b.mp3' }];
  const restored = restoreOrder(original, { path: 'z.mp3' });
  assert.deepEqual(restored.queue, original);
  assert.equal(restored.index, 0);
});

test('restoreOrder no muta la cola original', () => {
  const original = [{ path: 'a.mp3' }, { path: 'b.mp3' }];
  const current = original[1];
  restoreOrder(original, current);
  assert.equal(original.length, 2);
  assert.equal(original[0].path, 'a.mp3');
});