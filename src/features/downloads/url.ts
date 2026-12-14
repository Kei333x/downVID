/** `true` if the text looks like an http(s) link to analyze. */
export function isLikelyUrl(text: string): boolean {
  const value = text.trim();
  if (value === "" || /\s/.test(value)) return false;
  try {
    const url = new URL(value);
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}
