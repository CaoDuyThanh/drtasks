// Applies the remembered theme before the page paints, so a person who chose dark does not see a
// white flash. It is a separate file because the Content-Security-Policy forbids inline scripts.
(function () {
  try {
    var theme = localStorage.getItem("drtasks-theme");
    if (theme === "light" || theme === "dark") document.documentElement.setAttribute("data-theme", theme);
  } catch {
    /* storage is blocked: the system setting applies */
  }
})();
