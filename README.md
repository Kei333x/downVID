<p align="center">
  <img src="assets/icon.svg" width="96" alt="downVID icon">
</p>

<h1 align="center">downVID</h1>

<p align="center">
  A fast, lightweight desktop video downloader for Windows.<br>
  A friendly interface on top of <a href="https://github.com/yt-dlp/yt-dlp">yt-dlp</a> and <a href="https://ffmpeg.org">FFmpeg</a>.
</p>

<p align="center">
  <img src="docs/screenshots/main.png" width="820" alt="downVID main window with the download queue">
</p>

## What it does

Paste a link, pick a quality, get the file. downVID takes care of the rest: it runs yt-dlp and FFmpeg for you,
keeps a queue, and remembers your choices.

- **Many sites.** Works with the [sites yt-dlp supports](https://github.com/yt-dlp/yt-dlp/blob/master/supportedsites.md);
  availability depends on each site. Video up to 8K, HDR and 60 fps, with AVC, VP9 or AV1.
- **Audio only.** MP3, M4A, Opus, OGG, FLAC or WAV, at the source quality you choose.
- **A real queue.** Pause, resume, cancel, retry, and download several items in parallel.
- **Playlists and channels.** Load a whole playlist or channel and tick the items you want.
- **Videos inside other pages.** When yt-dlp does not know a site, downVID opens the page in a hidden window and
  looks for the video its player loads, or for a list of videos. If it needs a click to start, it shows you the window.
- **Link lists.** Import many links at once from a text list.
- **Subtitles.** Choose the languages; save them as separate files or embed them in the video.
- **Smart Mode.** Set your preferred format once; after that a pasted link starts downloading immediately.
- **Clipboard watcher** (optional, off by default). Copy a link and downVID offers to download it.
- **Subscriptions.** Follow a channel or a playlist and new videos are downloaded automatically.
- **Sign in when you need to.** Log in to a site in a built-in window to reach content that needs an account.
  Sign-in cookies are saved encrypted with Windows DPAPI in a folder with restricted permissions, and are
  only sent to the site they belong to.
- **Tidy files.** Metadata, cover art and chapters are embedded in the result where the format supports it.
- **Self-updating engine.** yt-dlp is kept up to date from inside the app (automatic by default, can be turned
  off), so downloads keep working when sites change.
- **Out of the way.** Closing the window keeps downVID in the tray (can be turned off), with Windows notifications when
  a download ends and, if you want, start with Windows, a speed limit and an HTTP or SOCKS proxy.
- **English and Italian**, light and dark theme, keyboard navigation and accessible labels.

<p align="center">
  <img src="docs/screenshots/download-dialog.png" width="400" alt="Choosing quality and format">
  <img src="docs/screenshots/settings.png" width="400" alt="Settings">
</p>

## Install

downVID runs on Windows 10 and 11 (x64). It uses the WebView2 runtime that ships with Windows 11 (the
installer fetches it on Windows 10 if it is missing).

There is no pre-built installer yet. To get one, [build it from source](#build-from-source): the result is a
per-user NSIS installer that needs no administrator rights.

## Build from source

You need:

- [Rust](https://rustup.rs) 1.90 or newer, with the Visual Studio Build Tools ("Desktop development with C++" workload);
- [Node.js](https://nodejs.org) 22.22.2 or newer in the 22.x line, 24.15 or newer in the 24.x line, or 26 and later, with [pnpm](https://pnpm.io) 10;
- PowerShell 7.

```powershell
git clone https://github.com/Kei333x/downVID.git
cd downVID
pnpm install

# Download the pinned yt-dlp, FFmpeg and Deno executables (checksums are verified)
pwsh scripts/fetch-sidecars.ps1

# Run in development mode
pnpm tauri dev

# Or build the installer: src-tauri/target/release/bundle/nsis/
pnpm tauri build
```

To give the installer to someone else, build it with `pwsh scripts/build-installer.ps1`: it keeps the names of your
folders, and so your Windows user name, out of the executable. Read
[If you redistribute an installer](THIRD-PARTY-NOTICES.md#if-you-redistribute-an-installer) first.

## How it is built

downVID is a [Tauri 2](https://tauri.app) application: a Rust back end and a React + TypeScript interface
rendered by WebView2. All site-specific work is delegated to yt-dlp, which downVID runs as a separate process
together with FFmpeg. The Rust side is split into small crates (queue engine, format selection, storage,
sidecar management, sign-in), and the typed bridge between Rust and TypeScript is generated, not hand-written.

See [docs/architecture.md](docs/architecture.md) for the details and [CONTRIBUTING.md](CONTRIBUTING.md) if you want to help.

### Checks

```powershell
pwsh scripts/check.ps1      # formatting, lints, Rust and TypeScript tests, generated bindings
                            # (uses cargo-nextest when installed, plain cargo test otherwise)
pwsh scripts/e2e.ps1 -Build # end-to-end tests against the real application
```

## Privacy

downVID has no telemetry and no account. Settings, download history and sign-in cookies are stored only on
your computer. It connects to the sites you download from (including their thumbnails), and to GitHub to check for
yt-dlp updates. With a proxy set, all of this goes through it and thumbnails are not loaded. The clipboard is
read only if you turn the clipboard watcher on.

## Responsible use

downVID is a tool for saving content you are allowed to save: your own uploads, public-domain and openly
licensed works, and anything else where you have the right or permission to keep a copy. You are
responsible for complying with copyright law and with the terms of service of the sites you use.

downVID does not circumvent DRM and will not download DRM-protected streams.

## License

downVID is released under the [MIT License](LICENSE).

It runs yt-dlp, FFmpeg and Deno as separate programs, each under its own license; see
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). downVID is an independent project and is not affiliated
with yt-dlp, FFmpeg, Deno, or any video site.

The screenshots show thumbnails of *Sintel* (© Blender Foundation, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/),
[durian.blender.org](https://durian.blender.org)) and of NASA videos (public domain).
