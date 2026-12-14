/** Second level that, with a two-letter TLD, forms a compound suffix (`co.uk`, `com.au`). */
const SECOND_LEVEL = new Set(["co", "com", "org", "net", "gov", "edu", "ac", "ne", "or", "go"]);

/**
 * Registrable domain of a host: the last two labels, three for `co.uk` and similar.
 * Same idea as `cookie_domain` in Rust. IP addresses and dotless hosts are left unchanged.
 */
export function cookieDomain(host: string): string {
  const clean = host.trim().toLowerCase().replace(/\.$/, "");
  if (/^\d+(\.\d+){3}$/.test(clean) || clean.includes(":")) return clean;
  const labels = clean.split(".").filter((l) => l !== "");
  if (labels.length <= 2) return labels.join(".");
  const tld = labels[labels.length - 1] ?? "";
  const second = labels[labels.length - 2] ?? "";
  const take = tld.length === 2 && SECOND_LEVEL.has(second) ? 3 : 2;
  return labels.slice(-take).join(".");
}

/** Registrable domain of a download's URL, or `null` if the URL is invalid. */
export function domainOfUrl(url: string): string | null {
  try {
    const host = new URL(url).hostname;
    return host === "" ? null : cookieDomain(host);
  } catch {
    return null;
  }
}

/**
 * Normalizes the typed site: `youtube.com`, `www.youtube.com` or a full URL.
 * Without a scheme `https://` is added. `null` if the value is not a valid site.
 */
export function normalizeSite(input: string): string | null {
  const text = input.trim();
  if (text === "" || /\s/.test(text)) return null;
  const withScheme = /^[a-z][a-z0-9+.-]*:\/\//i.test(text) ? text : `https://${text}`;
  try {
    const url = new URL(withScheme);
    if (url.protocol !== "https:" && url.protocol !== "http:") return null;
    if (!url.hostname.includes(".")) return null;
    return url.toString();
  } catch {
    return null;
  }
}

/** Alias domains that share the main site's cookies (as in the backend). */
const DOMAIN_ALIASES: Record<string, string> = {
  "youtu.be": "youtube.com",
  "youtube-nocookie.com": "youtube.com",
  "fb.watch": "facebook.com",
  "twitter.com": "x.com",
  "redd.it": "reddit.com",
};

/** Sign-in site for yt-dlp extractors whose domain is not obvious from the name. */
const EXTRACTOR_SITES: Record<string, string> = {
  youtube: "youtube.com",
  vimeo: "vimeo.com",
  instagram: "instagram.com",
  facebook: "facebook.com",
  tiktok: "tiktok.com",
  twitch: "twitch.tv",
  twitter: "x.com",
  reddit: "reddit.com",
};

/** Maps a domain to the main site the sign-in belongs to (`youtu.be` -> `youtube.com`). */
export function canonicalDomain(domain: string): string {
  return DOMAIN_ALIASES[domain] ?? domain;
}

/**
 * Site to sign in to for a download: from the yt-dlp extractor when known (`youtube:tab` ->
 * `youtube.com`), otherwise from the URL's domain with aliases resolved.
 */
export function loginSiteFor(extractor: string | null | undefined, url: string): string | null {
  const name = (extractor ?? "").toLowerCase().split(":")[0] ?? "";
  const known = EXTRACTOR_SITES[name];
  if (known) return known;
  const domain = domainOfUrl(url);
  return domain === null ? null : canonicalDomain(domain);
}

// `rateLimited` includes YouTube's anti-bot check ("Sign in to confirm you’re not a bot"),
// which is passed by signing in with an account.
const LOGIN_CODES = new Set(["loginRequired", "ageRestricted", "private", "rateLimited"]);

/** True if the error (a `UserError` code) can be overcome by signing in with an account. */
export function needsLogin(code: string): boolean {
  return LOGIN_CODES.has(code);
}

/** Save date in relative form ("3 days ago"), in the given language. */
export function formatSavedAt(savedAt: number | null, now: number, language: string): string {
  if (savedAt === null) return "–";
  const rtf = new Intl.RelativeTimeFormat(language, { numeric: "auto" });
  const seconds = Math.round((savedAt - now) / 1000);
  const steps: Array<[Intl.RelativeTimeFormatUnit, number]> = [
    ["day", 86_400],
    ["hour", 3_600],
    ["minute", 60],
  ];
  for (const [unit, size] of steps) {
    if (Math.abs(seconds) >= size) return rtf.format(Math.trunc(seconds / size), unit);
  }
  return rtf.format(Math.trunc(seconds / 60), "minute");
}
