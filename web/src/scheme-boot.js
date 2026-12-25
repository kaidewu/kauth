/* global document, localStorage */
// Classic script in <head>: applies the remembered theme before the first paint.
try {
  const scheme = localStorage.getItem("kauth-scheme");
  if (scheme === "light" || scheme === "dark") document.documentElement.style.colorScheme = scheme;
} catch {
  // Storage is blocked: the page follows the system.
}
