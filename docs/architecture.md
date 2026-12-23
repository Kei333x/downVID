# Architecture

downVID is a [Tauri 2](https://tauri.app) desktop application for Windows. The interface is a React +
TypeScript single-page app rendered by the system WebView2; everything else is Rust. Site extraction and media
processing are not reimplemented: they are done by yt-dlp and FFmpeg, which downVID runs as child processes.

```
┌──────────────────────────────────────────────────────────────────┐
│                     WebView2 (React + TypeScript)                │
│  Downloads │ Link analysis │ Playlists │ Subscriptions │ Settings│
└───────────────▲─────────────────────────────┬────────────────────┘
                │ typed events                │ typed commands
┌───────────────┴─────────────────────────────▼────────────────────┐
│                         Rust core (Tauri)                        │
│   api (commands) · queue · extractor · media · store             │
│   subscriptions · sidecar manager · sign-in / cookies            │
└───────────────────────────────────────┬──────────────────────────┘
                                        │ child processes (Job Object)
                         ┌──────────────┼──────────────┐
                         ▼              ▼              ▼
                     yt-dlp.exe     ffmpeg.exe      deno.exe
```

## Design principles

- **yt-dlp is the extraction engine.** downVID contains no per-site extractors. Its value is the user
  experience, the queue and the post-processing.
- **No DRM circumvention.** Protected streams are reported as such and never downloaded.
- **Small and native-feeling.** WebView2 is already part of Windows, so the installer carries only the
  application and its helper programs.
- **Typed bridge.** Commands and events exchanged between Rust and TypeScript are described once in Rust;
  `src/bindings.ts` is generated from them with `pnpm gen:bindings` and never edited by hand.
- **Local by default.** Settings, history and sign-in cookies stay on the computer. Cookies are encrypted
  with the Windows Data Protection API (DPAPI) and the folders that hold them are restricted to the current
  user and `SYSTEM`.
- **A proxy covers everything.** When one is set, yt-dlp, its updater and the sign-in and page search windows go
  through it, WebRTC included, and thumbnails are not loaded. A window that cannot use that kind of proxy does not
  open: nothing falls back to the direct connection.

## Repository layout

| Path | Contents |
|---|---|
| `src/` | The interface. `app/` holds layout and providers, `features/<name>/` one folder per area (`downloads`, `analyze`, `playlist`, `subscriptions`, `accounts`, `components`, `settings`), `i18n/` the English and Italian strings. |
| `src/bindings.ts` | Generated TypeScript types and command wrappers. |
| `public/` | Files served unchanged: `theme.js` applies the saved theme before the first paint. |
| `src-tauri/src/` | The Tauri application: thin `#[tauri::command]` functions in `api/`, typed events, window management. |
| `src-tauri/crates/` | The Rust libraries listed below. |
| `src-tauri/binaries/` | Helper executables, downloaded by `scripts/fetch-sidecars.ps1` (not stored in git). |
| `src-tauri/installer-hooks.nsh` | Addition to the uninstaller: removes downVID's data folders if the user asks for it. |
| `src-tauri/sidecars.lock.json` | Pinned versions, URLs and SHA-256 checksums of the helper executables. |
| `scripts/` | Checks, end-to-end and regression runners, fixture capture, helper download, license file generators. |
| `licenses/` | License texts of the bundled helper programs and of the compiled-in libraries, plus the source locations of the helper programs (`SOURCES.md`). Shipped with the installer. |
| `tests/fixtures/` | Sanitized samples of yt-dlp and ffprobe output used by the parser tests. |
| `tests/e2e/` | End-to-end scenarios that drive the real application through the Chrome DevTools Protocol. |
| `tests/regress-urls.txt` | The public videos of the regression run, described in `tests/regress/README.md`. |

## Rust crates

| Crate | Responsibility |
|---|---|
| `dv-core` | Domain types, errors, settings and the job state machine. Performs no I/O. |
| `dv-extractor` | Wrapper around yt-dlp: argument builder, parsers for its JSON and progress output, format selection, error classification. |
| `dv-media` | Runs ffprobe to verify finished files. |
| `dv-queue` | The download queue: scheduling, concurrency limits, retries, pause and resume. |
| `dv-store` | SQLite persistence (history, queue state, subscriptions). |
| `dv-subs` | Subscriptions and their periodic checks: the latest 15 items of a channel, the whole of a playlist. |
| `dv-sidecar` | Locating the helper executables, checking their versions and updating yt-dlp. |
| `dv-auth` | Sign-in cookies: stored encrypted, exported to a temporary file for yt-dlp only while an analysis, a download or a subscription check needs them. The sign-in window they are read from is in `src-tauri/src/auth.rs`. |

## How a download flows

1. The user pastes a link. The interface calls the `analyze_url` command (`analyzeUrl` in the bindings).
2. `dv-extractor` runs `yt-dlp -J` and parses the result into a typed description of the available formats,
   subtitles and playlist entries. If yt-dlp does not support the site, or only finds a video embedded from
   another one, `src-tauri/src/capture.rs` opens the page in a separate WebView2 window and `capture.js` reports the
   media files its player requests, or its links when the page is a list of videos. What the page reports is
   untrusted: only `http(s)` addresses outside this computer and the local network (unless the page itself is in it) are
   passed on to yt-dlp, a "video" must have the extension of a media file, and it gets the user's cookies only if it is on the
   same site as the link the user gave. The check looks at the address: redirects and DNS answers are not covered.
   The download keeps the page link and, beside it, the address found. A manual retry searches the page again, since that
   address may have expired, and goes back to the old one if the search finds nothing and it still works.
3. The user picks quality and format, and the choice is turned into a yt-dlp format selector. With Smart Mode
   the saved preset is applied and the link is queued directly, without the dialog.
4. `dv-queue` schedules the job, starts yt-dlp inside a Windows Job Object so that no helper process
   outlives the application, and parses its progress lines into typed events for the interface. Network errors and rate
   limits are retried automatically. Closing the application pauses the running downloads; the next start resumes
   those, and only those, if the user turned that setting on.
5. yt-dlp calls FFmpeg to merge, convert and embed metadata as required, and moves the file to the chosen
   folder. downVID then runs ffprobe on the result and records the job in the history. Only an unreadable file is
   deleted, so that a retry can download it again. A readable file that is not what was requested is kept and reported as
   an error, and a video without sound completes with a notice.

## Testing

- **Unit and integration tests** run offline. Parser tests read the fixtures in `tests/fixtures/`; queue tests
  use a fake yt-dlp executable built from the test sources, so that timing, failures and cancellation can be
  reproduced exactly.
- **End-to-end tests** (`scripts/e2e.ps1`) start the real application with temporary profile folders and
  drive it through its accessible names.
- **Regression tests** (`scripts/regress.ps1`) download a short list of public, openly licensed videos to
  catch changes in yt-dlp or in the sites.

`pwsh scripts/check.ps1` runs everything that does not need the network.
