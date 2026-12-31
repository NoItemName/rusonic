const addDialog = document.getElementById('add-dialog');
const addTitle = document.getElementById('add-title');
const addError = document.getElementById('add-error');
const addList = document.getElementById('add-list');
const addNew = document.getElementById('add-new');
const toastEl = document.getElementById('toast');
let toastTimer;

// Confirmación breve. No se oculta con hidden: los lectores de pantalla solo
// anuncian cambios de una región que ya estaba visible.
function showToast(text) {
  clearTimeout(toastTimer);
  toastEl.textContent = text;
  toastTimer = setTimeout(() => { toastEl.textContent = ''; }, 5000);
}

document.addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-add]');
  if (!btn) return;
  const rows = btn.dataset.add === 'all'
    ? [...document.querySelectorAll('#main tr[data-path]')]
    : [btn.closest('tr')];
  addTitle.textContent = rows.length === 1
    ? 'Agregar «' + rows[0].dataset.title + '»'
    : 'Agregar ' + rows.length + ' pistas';
  document.getElementById('add-paths').replaceChildren(...rows.map((row) => {
    const input = document.createElement('input');
    input.type = 'hidden';
    input.name = 'path';
    input.value = row.dataset.path;
    return input;
  }));
  addNew.reset();
  addError.textContent = '';
  addList.textContent = 'Cargando…';
  addDialog.showModal();
  htmx.trigger(addList, 'load-options');
});

// Los errores van dentro del diálogo: lo que queda detrás no es accesible.
function dialogError(e, text) {
  e.stopPropagation();
  addError.textContent = text;
  if (e.target === addList) addList.textContent = '';
}
addDialog.addEventListener('htmx:responseError', (e) => dialogError(e, errorText(e.detail.xhr)));
addDialog.addEventListener('htmx:sendError', (e) => dialogError(e, CONNECTION_ERROR));

addDialog.addEventListener('htmx:afterRequest', (e) => {
  if (!e.detail.successful || e.detail.requestConfig.verb !== 'post') return;
  addDialog.close(); // antes del aviso: con el diálogo abierto no se anuncia
  showToast(e.detail.xhr.responseText);
});
document.body.addEventListener('htmx:historyRestore', () => addDialog.close());

// Quitar una pista reemplaza #main: el foco pasa al botón que quedó en ese
// lugar. La fila vieja ya no está en la página, pero conserva su índice; por
// eso el evento llega a <body> y el formulario se saca de requestConfig.
document.body.addEventListener('htmx:afterRequest', (e) => {
  const { successful, requestConfig } = e.detail;
  const elt = requestConfig.elt;
  if (!elt.matches('form.remove')) return;
  if (successful) showNotice('');
  showToast(successful ? 'Pista quitada de la playlist.' : '');
  if (document.activeElement !== document.body) return;
  const buttons = document.querySelectorAll('#main form.remove button');
  const next = buttons[elt.closest('tr').sectionRowIndex] || buttons[buttons.length - 1];
  if (next) next.focus({ preventScroll: true });
});
