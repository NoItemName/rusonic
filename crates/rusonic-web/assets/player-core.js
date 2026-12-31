// Lógica pura del reproductor, sin DOM: testeable con node --test
// (crates/rusonic-web/assets/player-core.test.mjs). player.js la importa.

// Fisher-Yates: baraja `arr` in situ y lo devuelve.
export function shuffleArray(arr) {
  for (let i = arr.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [arr[i], arr[j]] = [arr[j], arr[i]];
  }
  return arr;
}

// Índice de la siguiente pista según el modo de repetición. 'one' repite la
// actual; al llegar al final con 'all' vuelve a 0; con 'off' no hay próxima
// pista (null). Fuera de rango devuelve null.
export function nextIndex(length, index, repeat) {
  if (index < 0 || index >= length) return null;
  if (repeat === 'one') return index;
  if (index + 1 < length) return index + 1;
  if (repeat === 'all') return 0;
  return null;
}

// Al apagar el aleatorio se restaura el orden original conservando la pista
// actual (buscada por path); si ya no está en la cola, la posición vuelve a 0.
// Devuelve la cola restaurada y el índice de la pista actual.
export function restoreOrder(original, current) {
  const queue = original.slice();
  const found = queue.findIndex((t) => t.path === current.path);
  return { queue, index: found < 0 ? 0 : found };
}