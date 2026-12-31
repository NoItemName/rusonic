// Reproductor: cola de pistas + navegación automática al terminar. Los datos
// de las pistas se escriben siempre con textContent, nunca como HTML.
// La lógica pura (shuffle, repeat, restauración de orden) vive en
// player-core.js; esto es el lado DOM (audio, MediaSession, localStorage).
import { shuffleArray, nextIndex, restoreOrder } from './player-core.js';

const player = document.getElementById('player');
const titleEl = document.getElementById('player-title');
const artistEl = document.getElementById('player-artist');
const coverEl = document.getElementById('player-cover');
const prevBtn = document.getElementById('player-prev');
const nextBtn = document.getElementById('player-next');
const queueBtn = document.getElementById('queue-toggle');
const queueEl = document.getElementById('queue');
const queueList = document.getElementById('queue-list');
const queueEmpty = document.getElementById('queue-empty');
const shuffleBtn = document.getElementById('player-shuffle');
const repeatBtn = document.getElementById('player-repeat');
let queue = [];
let index = -1;

// Repetición (off/all/one) y aleatorio: se recuerdan en el navegador; si no
// deja guardar, dura lo que la página.
const REPEAT_KEY = 'rusonic-repeat';
const SHUFFLE_KEY = 'rusonic-shuffle';
let repeat = 'off';
let shuffle = false;
try {
  repeat = localStorage.getItem(REPEAT_KEY) || 'off';
  shuffle = localStorage.getItem(SHUFFLE_KEY) === '1';
} catch {}
// Orden de la cola antes de barajar: se restaura al apagar el aleatorio.
let originalQueue = [];

// Las pistas de un álbum (misma carpeta, artista y nombre) usan la portada de
// la primera que sonó: así cambiar de pista no vuelve a pedirla.
const albumCovers = new Map();
function coverUrl(track, size) {
  let path = track.path;
  if (track.album) {
    const folder = path.slice(0, path.lastIndexOf('/'));
    const key = JSON.stringify([folder, track.artist, track.album]);
    if (!albumCovers.has(key)) albumCovers.set(key, path);
    path = albumCovers.get(key);
  }
  return '/cover?size=' + size + '&path=' + encodeURIComponent(path);
}

// Oculta hasta que carga: si la pista no tiene portada queda el marcador.
function showCover(url) {
  if (coverEl.getAttribute('src') === url) return;
  coverEl.hidden = true;
  coverEl.src = url;
}

// Calidad elegida en Ajustes: 'original', 'saver' o 'auto'. Se recuerda en el
// navegador; si no deja guardar, dura lo que la página.
const QUALITY_KEY = 'rusonic-quality';
const connection = navigator.connection; // Safari y Firefox no lo tienen
const playsOpus = player.canPlayType('audio/ogg; codecs=opus') !== '';
let quality = 'original';
try {
  quality = localStorage.getItem(QUALITY_KEY) || quality;
} catch {}

function savesData() {
  if (!playsOpus) return false;
  if (quality !== 'auto') return quality === 'saver';
  return Boolean(connection) && (connection.saveData
    || connection.type === 'cellular'
    || ['slow-2g', '2g', '3g'].includes(connection.effectiveType));
}

function streamUrl(track) {
  return '/stream?path=' + encodeURIComponent(track.path) + (savesData() ? '&quality=saver' : '');
}

// Hace que el servidor tenga lista la versión liviana, bajando un solo byte.
async function prepare(url) {
  if (!url.endsWith('&quality=saver')) return;
  try {
    await fetch(url, { headers: { Range: 'bytes=0-0' }, cache: 'no-store' });
  } catch {}
}

// Cambia el audio y sigue desde `position`, que se aplica recién cuando se
// conoce la duración. Si el servidor está convirtiendo, avisa.
let resumeAt = 0;
let waitTimer = 0;
function load(url, position) {
  stopPreload();
  resumeAt = position;
  player.src = url;
  clearTimeout(waitTimer);
  waitTimer = setTimeout(() => { artistEl.textContent = 'Preparando…'; }, 500);
}
function loaded() {
  clearTimeout(waitTimer);
  if (queue[index]) artistEl.textContent = queue[index].artist;
}

// Aplica la calidad a lo que está sonando sin perder la posición. Lo anterior
// sigue sonando hasta que lo nuevo está listo.
async function applyQuality() {
  const track = queue[index];
  if (!track) return;
  const url = streamUrl(track);
  if (player.getAttribute('src') === url) return;
  await prepare(url);
  // Mientras tanto pudo cambiar la pista o la calidad.
  if (queue[index] !== track || streamUrl(track) !== url) return;
  if (player.getAttribute('src') === url) return;
  const paused = player.paused;
  load(url, resumeAt || player.currentTime);
  if (!paused) player.play().catch(() => {});
}

// Próximo tema: a los pocos segundos se le pide al servidor que lo convierta
// (sin bajarlo), y recién cerca del final se baja, y solo ese. Al llegar su
// turno el reproductor lo toma de la caché del navegador.
const PREPARE_AFTER = 5; // segundos
const PRELOAD_BEFORE_END = 30;
const preloader = new Audio();
preloader.preload = 'auto';
let preparedUrl = '';

function prepareNext() {
  const next = queue[index + 1];
  if (!next) return;
  const url = streamUrl(next);
  if (player.currentTime > PREPARE_AFTER && preparedUrl !== url) {
    preparedUrl = url;
    prepare(url);
  }
  const left = player.duration - player.currentTime;
  if (left < PRELOAD_BEFORE_END && preloader.getAttribute('src') !== url) preloader.src = url;
}

// Corta la descarga: mientras dura, el navegador hace esperar a cualquier
// otra de la misma URL.
function stopPreload() {
  if (!preloader.hasAttribute('src')) return;
  preloader.removeAttribute('src');
  preloader.load();
}

// Selector de Ajustes; en las demás páginas no está.
function showQuality() {
  const select = document.getElementById('quality');
  if (!select) return;
  select.value = quality;
  let now = '';
  if (!playsOpus) {
    now = 'Este navegador no reproduce Opus: siempre se usa el original.';
  } else if (quality === 'auto') {
    now = connection
      ? 'Con la conexión actual: ' + (savesData() ? 'ahorro de datos.' : 'original.')
      : 'Este navegador no informa el tipo de conexión: se usa el original.';
  }
  document.getElementById('quality-now').textContent = now;
}

showQuality();
document.body.addEventListener('htmx:load', showQuality);
document.body.addEventListener('htmx:historyRestore', showQuality);
// En automática, un cambio de red vale desde el próximo tema.
if (connection) connection.addEventListener('change', showQuality);
document.addEventListener('change', (e) => {
  if (e.target.id !== 'quality') return;
  quality = e.target.value;
  try {
    localStorage.setItem(QUALITY_KEY, quality);
  } catch {}
  showQuality();
  applyQuality();
});

// Toca la pista `i` de la cola; fuera de rango no hace nada.
function playAt(i) {
  const t = queue[i];
  if (!t) return;
  index = i;
  load(streamUrl(t), 0);
  titleEl.textContent = t.title;
  artistEl.textContent = t.artist;
  showCover(coverUrl(t, 160));
  prevBtn.disabled = i === 0;
  nextBtn.disabled = i === queue.length - 1 && repeat === 'off';
  markCurrent();
  updateMediaSession(t);
  player.play().catch(() => {});
}
const playPrev = () => playAt(index - 1);
// Siguiente pista con repeat: 'one' repite la actual; 'all' vuelve al
// principio al llegar al final; 'off' se detiene.
function playNext() {
  const next = nextIndex(queue.length, index, repeat);
  if (next !== null) playAt(next);
}

function renderQueue() {
  queueList.replaceChildren(...queue.map(queueItem));
  queueEmpty.hidden = queue.length > 0;
}

// Sincroniza botones prev/next y el resaltado tras mover la cola.
function syncControls() {
  prevBtn.disabled = index <= 0;
  nextBtn.disabled = index === queue.length - 1 && repeat === 'off';
  markCurrent();
}

// Alterna el aleatorio: al encenderlo se baraja la cola conservando la pista
// actual (queda primera, sin reiniciarla); al apagarlo, se restaura el orden.
function setShuffle(on) {
  shuffle = on;
  try { localStorage.setItem(SHUFFLE_KEY, on ? '1' : '0'); } catch {}
  const label = on ? 'Aleatorio activado' : 'Aleatorio desactivado';
  shuffleBtn.setAttribute('aria-pressed', String(on));
  shuffleBtn.setAttribute('aria-label', label);
  shuffleBtn.title = label;
  if (!queue.length) return;
  const current = queue[index];
  if (on) {
    originalQueue = queue.slice();
    const rest = queue.filter((_, i) => i !== index);
    queue = [current, ...shuffleArray(rest)];
    index = 0;
  } else {
    const restored = restoreOrder(originalQueue, current);
    queue = restored.queue;
    originalQueue = [];
    index = restored.index;
  }
  renderQueue();
  syncControls();
}

// Ciclo de repetición: off -> all -> one.
const REPEAT_LABELS = {
  off: 'Repetición desactivada',
  all: 'Repetir toda la cola',
  one: 'Repetir esta pista',
};
function setRepeat(mode) {
  repeat = mode;
  try { localStorage.setItem(REPEAT_KEY, mode); } catch {}
  repeatBtn.dataset.mode = mode;
  repeatBtn.setAttribute('aria-label', REPEAT_LABELS[mode]);
  repeatBtn.title = REPEAT_LABELS[mode];
  nextBtn.disabled = index === queue.length - 1 && repeat === 'off';
}

// Reemplaza la cola y arranca en la pista `start`; con aleatorio encendido,
// la nueva cola también se baraja (conservando la pista de arranque).
function playQueue(tracks, start) {
  queue = tracks;
  originalQueue = [];
  if (shuffle) {
    const current = tracks[start];
    const rest = tracks.filter((_, i) => i !== start);
    queue = [current, ...shuffleArray(rest)];
    start = 0;
  }
  renderQueue();
  playAt(start);
}

function queueItem(track) {
  const title = document.createElement('span');
  title.className = 't';
  title.textContent = track.title;
  const artist = document.createElement('span');
  artist.className = 'a';
  artist.textContent = track.artist;
  const btn = document.createElement('button');
  btn.type = 'button';
  btn.append(title, artist);
  const item = document.createElement('li');
  item.append(btn);
  return item;
}

// Resalta la pista actual y la deja a la vista si la cola está abierta.
function markCurrent() {
  const old = queueList.querySelector('[aria-current]');
  if (old) old.removeAttribute('aria-current');
  const item = queueList.children[index];
  if (!item) return;
  item.firstElementChild.setAttribute('aria-current', 'true');
  if (!queueEl.hidden) item.scrollIntoView({ block: 'nearest' });
}

function toggleQueue(open) {
  queueEl.hidden = !open;
  queueBtn.setAttribute('aria-expanded', String(open));
  if (open) markCurrent();
}

// Datos y teclas multimedia del sistema. Play/pausa ya los maneja el
// navegador sobre el <audio>.
function updateMediaSession(track) {
  if (!('mediaSession' in navigator)) return;
  navigator.mediaSession.metadata = new MediaMetadata({
    title: track.title,
    artist: track.artist,
    album: track.album,
    artwork: [{ src: coverUrl(track, 512) }],
  });
  navigator.mediaSession.setActionHandler('previoustrack', prevBtn.disabled ? null : playPrev);
  navigator.mediaSession.setActionHandler('nexttrack', nextBtn.disabled ? null : playNext);
}

coverEl.addEventListener('load', () => { coverEl.hidden = false; });
player.addEventListener('ended', playNext);
player.addEventListener('playing', () => showNotice(''));
player.addEventListener('loadedmetadata', () => {
  loaded();
  if (resumeAt) player.currentTime = resumeAt;
  resumeAt = 0;
});
player.addEventListener('timeupdate', prepareNext);
player.addEventListener('error', () => {
  loaded();
  showNotice('No se pudo reproducir «' + titleEl.textContent + '».');
});
prevBtn.addEventListener('click', playPrev);
nextBtn.addEventListener('click', playNext);
shuffleBtn.addEventListener('click', () => setShuffle(!shuffle));
repeatBtn.addEventListener('click', () => {
  setRepeat(repeat === 'off' ? 'all' : repeat === 'all' ? 'one' : 'off');
});
// Aplica el estado guardado (etiquetas del botón de repetición y de aleatorio)
// al cargar; la cola arranca vacía en cada página, así que no se baraja nada.
setRepeat(repeat);
shuffleBtn.setAttribute('aria-pressed', String(shuffle));
{
  const label = shuffle ? 'Aleatorio activado' : 'Aleatorio desactivado';
  shuffleBtn.setAttribute('aria-label', label);
  shuffleBtn.title = label;
}
queueBtn.addEventListener('click', () => toggleQueue(queueEl.hidden));
queueList.addEventListener('click', (e) => {
  const item = e.target.closest('li');
  if (item) playAt([...queueList.children].indexOf(item));
});
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || queueEl.hidden) return;
  toggleQueue(false);
  queueBtn.focus();
});

// ▶ de una fila y "Reproducir todo": encolan todas las filas visibles. Se
// ubica la fila por posición porque una playlist puede repetir pistas.
document.addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-action]');
  if (!btn) return;
  const rows = [...document.querySelectorAll('tr[data-path]')];
  const start = btn.dataset.action === 'play' ? rows.indexOf(btn.closest('tr')) : 0;
  if (!rows.length) return;
  playQueue(rows.map(({ dataset: d }) => (
    { path: d.path, title: d.title, artist: d.artist, album: d.album }
  )), start);
});