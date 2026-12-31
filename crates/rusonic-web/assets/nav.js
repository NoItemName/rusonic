// Navegación: los links y formularios con hx-boost reemplazan solo #main.
// Se configura acá y no con hx-target/hx-select en <body> porque esos
// atributos se heredan y romperían los hx-post que piden un fragmento.
// Script clásico con defer: sus funciones y constantes viven en el alcance
// global (los usa el script del diálogo de agregar).
const noticeEl = document.getElementById('notice');
const scrollByPath = new Map();
let currentNav = null; // XHR de la navegación en curso

function showNotice(text) {
  noticeEl.textContent = text;
  noticeEl.hidden = !text;
}

// Una navegación nueva cancela la anterior: gana el último click.
function startNavigation(xhr) {
  if (currentNav) currentNav.abort();
  currentNav = xhr;
  cancelRefreshes();
}

// Los refrescos periódicos (hx-get) paran mientras se navega: una respuesta
// tardía pisaría la URL y el título de la página nueva. Si la navegación
// falla, siguen solos. Los POST no se cortan: se perdería el cambio.
function cancelRefreshes() {
  for (const el of document.querySelectorAll('#main [hx-get].htmx-request')) {
    htmx.trigger(el, 'htmx:abort');
  }
}

function navigating() {
  const { UNSENT, DONE } = XMLHttpRequest;
  return currentNav && currentNav.readyState !== UNSENT && currentNav.readyState !== DONE;
}

document.body.addEventListener('htmx:beforeRequest', (e) => {
  if (e.target.matches('#main [hx-get]') && navigating()) e.preventDefault();
});

document.body.addEventListener('htmx:beforeSend', (e) => {
  if (e.detail.boosted) startNavigation(e.detail.xhr);
});

document.body.addEventListener('htmx:beforeSwap', (e) => {
  if (!e.detail.boosted || !e.detail.shouldSwap) return;
  showNotice('');
  e.detail.target = document.getElementById('main');
  e.detail.selectOverride = '#main';
  // settle:0ms sube el scroll junto con el reemplazo, sin parpadeo.
  e.detail.swapOverride = 'outerHTML settle:0ms show:window:top';
});

const CONNECTION_ERROR = 'No se pudo conectar con el servidor.';
// Los 409 y 422 traen el mensaje para el usuario en el cuerpo.
function errorText({ status, responseText }) {
  return status === 409 || status === 422
    ? responseText
    : 'El servidor respondió con un error (' + status + ').';
}

document.body.addEventListener('htmx:responseError', (e) => {
  showNotice(errorText(e.detail.xhr));
});
document.body.addEventListener('htmx:sendError', () => {
  showNotice(CONNECTION_ERROR);
});

// Atrás/adelante: htmx pide la página de nuevo; acá se recuerda el scroll
// y se cubren los errores, que htmx deja con el contenido anterior.
function historyError(text) {
  const p = document.createElement('p');
  p.className = 'muted';
  p.textContent = text;
  document.getElementById('main').replaceChildren(p);
}

document.body.addEventListener('htmx:beforeHistorySave', (e) => {
  scrollByPath.set(e.detail.path, window.scrollY);
});
document.body.addEventListener('htmx:historyCacheMiss', (e) => {
  startNavigation(e.detail.xhr);
  e.detail.xhr.addEventListener('error', () => {
    historyError(CONNECTION_ERROR);
  });
});
document.body.addEventListener('htmx:historyRestore', (e) => {
  showNotice('');
  window.scrollTo(0, scrollByPath.get(e.detail.path) || 0);
});
document.body.addEventListener('htmx:historyCacheMissLoadError', (e) => {
  const login = e.detail.xhr.getResponseHeader('HX-Redirect');
  if (login) {
    location.href = login;
  } else {
    historyError('No se pudo cargar la página (' + e.detail.xhr.status + ').');
  }
});