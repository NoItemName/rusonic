// Corre solo cuando la página de cuenta muestra una clave recién generada.
// Al salir del sitio el navegador puede conservar la página para "atrás",
// así que borramos la clave del DOM antes de que quede en el historial.
addEventListener('pagehide', () => document.getElementById('app-key')?.remove(), { once: true });