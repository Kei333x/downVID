// Script for the video-finding window (src-tauri/src/capture.rs). It runs in every frame of
// the page, iframes included, before the site's own scripts.
//
// - Collects the addresses of the video files the page uses: `src` of <video>/<source> and
//   network requests for .mp4/.m3u8/.mpd/…, with the duration read from the player.
// - Tries to start the player with generic rules (Play buttons of the most common libraries,
//   poster images and player containers, muted `play()`). No rule is specific to a site.
// - Iframes send what they find to the top frame with `postMessage`; the top frame reports it
//   to the app in the document title (prefix `downvid-capture:`).
// - The top frame also reports the page's <a href> links (`links`) without smart filtering:
//   the app chooses the items of a list (dv-extractor/capture.rs).
(() => {
  if (window.__downvidCapture) return;
  window.__downvidCapture = true;

  const PREFIX = "downvid-capture:";
  const MEDIA_PATH = /\.(mp4|m4v|webm|mkv|mov|flv|m3u8|mpd)$/i;
  const MANIFEST_PATH = /\.(m3u8|mpd)$/i;
  const MAX_ITEMS = 30;
  // Minimum duration of the main video (same as `MAIN_VIDEO_MIN_S` in dv-extractor).
  const MAIN_SECONDS = 60;
  const isTop = window === window.top;
  const found = new Map();
  let changed = false;

  const durationOf = (item) =>
    item && Number.isFinite(item.duration) && item.duration > 0 ? item.duration : 0;

  const isManifest = (url) => {
    try {
      return MANIFEST_PATH.test(new URL(url).pathname);
    } catch {
      return false;
    }
  };

  // Value of an entry, highest first: main-video duration; manifests (HLS/DASH) of unknown or
  // short duration, because the player reads them only once and the duration assigned by the
  // frame may be that of an ad; files of unknown duration; known short files (previews, ads).
  // At the same level the longer duration wins.
  const rank = (item) => {
    const d = durationOf(item);
    if (d >= MAIN_SECONDS) return 3;
    if (item.manifest) return 2;
    return d === 0 ? 1 : 0;
  };
  // Negative if `a` is worth more than `b` (`sort` order).
  const compare = (a, b) => rank(b) - rank(a) || durationOf(b) - durationOf(a);

  // Full list: the least valuable entry makes room for the new one only if the new one is
  // strictly more valuable. A file never replaces a manifest. Replacements always raise the
  // value of the list: no rotation among equivalent entries (e.g. dozens of
  // `<video preload=none>` that `scan` offers again on every pass) and no needless title rewrite.
  const makeRoom = (candidate) => {
    let victim = null;
    for (const item of found.values()) {
      if (!candidate.manifest && item.manifest) continue;
      if (victim === null || compare(item, victim) > 0) victim = item;
    }
    if (victim === null || compare(candidate, victim) >= 0) return false;
    found.delete(victim.url);
    return true;
  };
  const mediaUrl = (raw) => {
    if (typeof raw !== "string" || raw === "" || raw.length > 4096) return null;
    try {
      const url = new URL(raw, location.href);
      if (url.protocol !== "http:" && url.protocol !== "https:") return null;
      return MEDIA_PATH.test(url.pathname) ? url.href : null;
    } catch {
      return null;
    }
  };

  const add = (raw, duration) => {
    const url = mediaUrl(raw);
    if (url === null) return;
    const d = Number.isFinite(duration) && duration > 0 ? duration : 0;
    const prev = found.get(url);
    if (prev === undefined) {
      const item = { url, duration: d, manifest: isManifest(url) };
      if (found.size >= MAX_ITEMS && !makeRoom(item)) return;
      found.set(url, item);
      changed = true;
    } else if (d > prev.duration) {
      prev.duration = d;
      changed = true;
    }
  };

  // All audio stays muted: the window is usually hidden.
  const nativePlay = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function play(...args) {
    this.muted = true;
    return nativePlay.apply(this, args);
  };

  const frameDuration = () => {
    let max = 0;
    for (const v of document.querySelectorAll("video")) {
      if (Number.isFinite(v.duration) && v.duration > max) max = v.duration;
    }
    return max;
  };

  const scan = () => {
    // A manifest read by hls.js/dash.js ends up in a <video> with `blob:`: the duration belongs
    // to the player. Done before the `add` calls so manifests compete with the updated duration.
    const d = frameDuration();
    for (const item of found.values()) {
      if (item.manifest && d > item.duration) {
        item.duration = d;
        changed = true;
      }
    }
    for (const v of document.querySelectorAll("video")) {
      add(v.currentSrc || v.src, v.duration);
      for (const s of v.querySelectorAll("source")) add(s.src, v.duration);
    }
  };

  try {
    performance.setResourceTimingBufferSize(5000);
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) add(entry.name, 0);
    }).observe({ type: "resource", buffered: true });
  } catch {
    // PerformanceObserver unavailable: the DOM and intercepted requests remain.
  }
  const nativeFetch = window.fetch;
  window.fetch = function fetch(input, ...rest) {
    try {
      add(typeof input === "string" ? input : input && input.url, 0);
    } catch {
      // unreadable address: ignored
    }
    return nativeFetch.call(this, input, ...rest);
  };
  const nativeOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function open(method, url, ...rest) {
    add(String(url), 0);
    return nativeOpen.call(this, method, url, ...rest);
  };

  // --- Starting the player ------------------------------------------------------------------
  // Play buttons of the most common player libraries.
  const PLAY_BUTTONS = [
    ".vjs-big-play-button",
    ".jw-display-icon-display",
    ".jw-icon-display",
    ".plyr__control--overlaid",
    ".fp-play",
    ".mejs__overlay-button",
    ".dplayer-mobile-play",
    ".art-control-play",
    "[class*='play-button' i]",
    "[class*='playbutton' i]",
    "[class*='btn-play' i]",
    "[aria-label*='play' i]",
    "[aria-label*='riproduci' i]",
  ].join(",");
  // Boxes that usually contain the player: click the center, as a person would.
  const PLAYER_BOXES = [
    "video",
    "[id*='player' i]",
    "[class*='player' i]",
    "[id*='cover' i]",
    "[class*='poster' i]",
  ].join(",");

  const area = (el) => {
    const r = el.getBoundingClientRect();
    return r.width * r.height;
  };

  const visible = (el) => {
    const r = el.getBoundingClientRect();
    return r.width >= 40 && r.height >= 30;
  };

  // Never links to another page or form submissions: only elements that start the player.
  const clickable = (el) => {
    if (el.closest("form")) return false;
    const link = el.closest("a[href]");
    if (link) {
      const href = link.getAttribute("href") || "";
      if (href !== "" && href !== "#" && !href.startsWith("javascript:")) return false;
    }
    return visible(el);
  };

  // Full sequence of pointer events: some players listen for `pointerdown`/`mousedown`.
  const press = (el, x, y) => {
    const init = { bubbles: true, cancelable: true, view: window, clientX: x, clientY: y };
    try {
      el.dispatchEvent(new PointerEvent("pointerdown", init));
      el.dispatchEvent(new MouseEvent("mousedown", init));
      el.dispatchEvent(new PointerEvent("pointerup", init));
      el.dispatchEvent(new MouseEvent("mouseup", init));
      el.dispatchEvent(new MouseEvent("click", init));
    } catch {
      // element removed in the meantime
    }
  };

  const pressCenter = (el) => {
    el.scrollIntoView({ block: "center", inline: "center" });
    const r = el.getBoundingClientRect();
    const x = r.left + r.width / 2;
    const y = r.top + r.height / 2;
    const top = document.elementFromPoint(x, y);
    // An iframe handles itself: the script runs inside it too.
    if (top === null || top.tagName === "IFRAME" || !clickable(top)) return;
    press(top, x, y);
  };

  let attempts = 0;
  const tryPlay = () => {
    if (attempts >= 5) return;
    attempts += 1;
    for (const v of document.querySelectorAll("video")) {
      v.muted = true;
      try {
        const p = v.play();
        if (p && typeof p.catch === "function") p.catch(() => {});
      } catch {
        // the player refuses to start: the clicks remain
      }
    }
    // Keep going until the main video is found: a short background video or ad is not enough.
    if ([...found.values()].some((item) => item.duration >= 60)) return;
    const button = [...document.querySelectorAll(PLAY_BUTTONS)]
      .filter(clickable)
      .sort((a, b) => area(b) - area(a))[0];
    if (button) {
      const r = button.getBoundingClientRect();
      press(button, r.left + r.width / 2, r.top + r.height / 2);
      return;
    }
    // Largest box first (the player fills the middle of the page, menus are small), then the
    // next ones on later attempts.
    const boxes = [...document.querySelectorAll(PLAYER_BOXES)]
      .filter(visible)
      .sort((a, b) => area(b) - area(a));
    if (boxes.length > 0) pressCenter(boxes[(attempts - 1) % Math.min(boxes.length, 3)]);
  };

  // --- Page links (top frame only) ----------------------------------------------------------
  // The title reaches the app truncated to 4096 characters (a Chromium limit; beyond it the
  // JSON breaks and the report is lost). The report stays under TITLE_BUDGET: videos first,
  // then links in order while there is room (~60 profile links of ~60 characters).
  const TITLE_BUDGET = 4000;
  const MAX_LINKS = 200;
  const MAX_LINK_LENGTH = 512;
  // Last two labels of the host: enough to drop links to other sites (ads, shares); the app
  // does the exact domain check.
  const siteOf = (host) => host.split(".").slice(-2).join(".");
  let links = [];
  let linksKey = "";

  const collectLinks = () => {
    const page = location.href.split("#")[0];
    const site = siteOf(location.hostname);
    const seen = new Set();
    const list = [];
    for (const a of document.querySelectorAll("a[href]")) {
      if (list.length >= MAX_LINKS) break;
      let url;
      try {
        url = new URL(a.getAttribute("href") || "", document.baseURI);
      } catch {
        continue;
      }
      if (url.protocol !== "http:" && url.protocol !== "https:") continue;
      if (siteOf(url.hostname) !== site) continue;
      url.hash = "";
      const href = url.href;
      if (href.length > MAX_LINK_LENGTH || href === page || seen.has(href)) continue;
      seen.add(href);
      list.push(href);
    }
    const key = list.join("\n");
    if (key !== linksKey) {
      linksKey = key;
      links = list;
      changed = true;
    }
  };

  // Grids loaded on demand: a few steps toward the bottom, only while the page shows no
  // video (a player is never scrolled away).
  let scrolls = 0;
  const scrollForMore = () => {
    if (scrolls >= 4 || found.size > 0 || frames.size > 0 || links.length === 0) return;
    scrolls += 1;
    window.scrollBy(0, window.innerHeight);
  };

  // --- Report -------------------------------------------------------------------------------
  const frames = new Map();
  let pageTitle = "";

  const meta = (name) => {
    const el = document.querySelector(`meta[property='${name}'], meta[name='${name}']`);
    return el ? el.getAttribute("content") : null;
  };

  // The most valuable entries, in order (stable sort: equal values keep arrival order).
  // Entries from frames are untrusted (any script can post them): the address goes through the
  // same check as those found here and `manifest` is recomputed.
  const best = (items) =>
    items
      .map((item) => ({ url: mediaUrl(item && item.url), duration: durationOf(item) }))
      .filter((item) => item.url !== null)
      .map((item) => ({ ...item, manifest: isManifest(item.url) }))
      .sort(compare)
      .slice(0, MAX_ITEMS);

  // Only the fields the app reads: keeps the title short.
  const plain = (items) => items.map(({ url, duration }) => ({ url, duration }));

  // At most `max` characters without splitting an emoji: half a surrogate pair is not valid JSON
  // for the app. A pair already broken by the site becomes U+FFFD.
  const shorten = (text, max) => {
    const short = [...text].slice(0, max).join("");
    return typeof short.toWellFormed === "function" ? short.toWellFormed() : short;
  };

  const publish = () => {
    if (!document.title.startsWith(PREFIX)) pageTitle = document.title;
    const items = [...found.values()];
    for (const list of frames.values()) items.push(...list);
    if (items.length === 0 && links.length === 0) return;
    const title = meta("og:title") || pageTitle || null;
    const image = meta("og:image");
    const report = {
      title: title === null ? null : shorten(title, 200),
      image: image !== null && image.length <= 2048 ? image : null,
      items: plain(best(items)),
      links: [],
    };
    const text = () => PREFIX + JSON.stringify(report);
    // Entries are already ordered by value: drop from the end. The last one gives way only if
    // it does not fit even without the image.
    while (report.items.length > 1 && text().length > TITLE_BUDGET) report.items.pop();
    if (text().length > TITLE_BUDGET) report.image = null;
    if (text().length > TITLE_BUDGET) report.items = [];
    let size = text().length;
    for (const link of links) {
      size += JSON.stringify(link).length + 1;
      if (size > TITLE_BUDGET) break;
      report.links.push(link);
    }
    document.title = text();
  };

  if (isTop) {
    window.addEventListener("message", (event) => {
      const data = event.data;
      if (data && Array.isArray(data.downvidCapture) && event.source) {
        frames.set(event.source, best(data.downvidCapture));
        publish();
      }
    });
  }

  const tick = () => {
    scan();
    if (isTop) collectLinks();
    if (!changed) return;
    changed = false;
    if (isTop) {
      publish();
    } else {
      window.top.postMessage({ downvidCapture: [...found.values()] }, "*");
    }
  };

  const start = () => {
    setInterval(tick, 700);
    setTimeout(tryPlay, 1500);
    setInterval(tryPlay, 3500);
    if (isTop) setInterval(scrollForMore, 1500);
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
})();
