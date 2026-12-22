// Applies the last saved theme before the first paint: the app's module runs too late for that.
// The key and the values are those of `rememberTheme` in src/features/settings/appearance.ts.
(() => {
  let theme = null;
  try {
    theme = localStorage.getItem("downvid.theme");
  } catch {
    // Without storage the theme arrives with the settings.
  }
  const dark =
    theme === "dark" || (theme !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.classList.toggle("dark", dark);
  document.documentElement.style.colorScheme = dark ? "dark" : "light";
})();
