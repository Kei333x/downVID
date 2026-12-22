# Third-party notices

downVID itself is released under the [MIT License](LICENSE). It depends on, and its installer bundles,
third-party software. This file lists what is involved and where the licenses can be found.

## Programs bundled with the installer

These are separate executables that downVID starts as child processes. They are not linked into downVID,
they are not stored in this repository, and each one stays under its own license. The exact versions,
download URLs and checksums are pinned in [`src-tauri/sidecars.lock.json`](src-tauri/sidecars.lock.json) and
fetched by [`scripts/fetch-sidecars.ps1`](scripts/fetch-sidecars.ps1).

| Program | Used for | License | Source |
|---|---|---|---|
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | Reading video pages and downloading media | The Unlicense for yt-dlp's own code. The official Windows executable bundles third-party components under other licenses, including GPLv3+, so the executable as a whole is distributed under GPLv3+. Texts: [`licenses/yt-dlp-LICENSE.txt`](licenses/yt-dlp-LICENSE.txt), [`licenses/yt-dlp-THIRD_PARTY_LICENSES.txt`](licenses/yt-dlp-THIRD_PARTY_LICENSES.txt). | `https://github.com/yt-dlp/yt-dlp/tree/<tag>` |
| [FFmpeg](https://ffmpeg.org) (`ffmpeg`, `ffprobe` and their DLLs) | Merging, converting and inspecting media | GNU LGPL version 3 (the `lgpl-shared` build from FFmpeg-Builds/FFmpeg-Builds). Text: the `LICENSE.txt` from the build archive, installed next to the binaries. | `https://github.com/FFmpeg/FFmpeg/commit/<commit>` (the commit is the suffix of the pinned version), build scripts at `https://github.com/FFmpeg-Builds/FFmpeg-Builds/tree/<tag>` |
| [Deno](https://deno.com) | JavaScript runtime required by yt-dlp for some sites | MIT. Text: [`licenses/deno-LICENSE.md`](licenses/deno-LICENSE.md). | `https://github.com/denoland/deno/tree/<tag>` |

The versions, tags and commits to put in those links are the ones in `src-tauri/sidecars.lock.json`. The texts
in `licenses/` belong to the pinned versions: after `scripts/fetch-sidecars.ps1 -Update` changes the pins,
refresh them and regenerate `licenses/SOURCES.md` with `node scripts/gen-source-offer.mjs`.

FFmpeg is installed as a shared build: its DLLs sit next to `ffmpeg.exe` in the installation folder and can be
replaced with a compatible build of your own.

FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project. downVID is not affiliated with or
endorsed by the FFmpeg, yt-dlp or Deno projects.

### If you redistribute an installer

Building downVID for yourself needs nothing more. If you publish an installer, you are redistributing the
programs above and must comply with their licenses. The installer built from this repository ships `LICENSE`,
this file, everything in `licenses/` and FFmpeg's `LICENSE.txt`.

That does not cover the libraries built into the FFmpeg DLLs (LAME, Opus, libvpx, dav1d and others; run
`ffmpeg -buildconf` for the list). Their notices and, for the LGPL ones, their sources are not part of the build
archive: collect them from the FFmpeg-Builds scripts at the pinned tag and ship them too.

What also remains your responsibility is the source of the GPL and LGPL components (the yt-dlp executable and
FFmpeg). Both licenses let you satisfy this by offering the corresponding source from a network location next
to the binaries. `licenses/SOURCES.md` (bundled in the installer, generated from the pinned versions) lists the
exact upstream source locations. They are upstream URLs that may disappear, so archive copies of those sources
and build scripts and offer them next to the installer for as long as you offer the installer.

## Libraries compiled into downVID

downVID is built on [Tauri](https://tauri.app) (MIT or Apache-2.0), [React](https://react.dev) (MIT) and a
number of Rust crates and npm packages. All of them use permissive licenses (mostly MIT, Apache-2.0, BSD, ISC,
Zlib, Unicode-3.0) or the file-level copyleft MPL-2.0; none of them is under the GPL.

Their license texts and copyright notices are reproduced in
[`licenses/THIRD-PARTY-LIBRARIES.txt`](licenses/THIRD-PARTY-LIBRARIES.txt), which is generated from the lock
files and shipped with the installer. Regenerate it after changing dependencies:

```powershell
node scripts/gen-third-party-licenses.mjs
```

The MPL-2.0 crates (`cssparser`, `selectors`, `dtoa-short`, `option-ext` and their macros) are used unmodified;
their source is available from the repositories listed in that file.

## Test data

The files under `tests/fixtures/` are trimmed and sanitized samples of the output that yt-dlp and ffprobe
produce for publicly available videos. They contain no media, only metadata needed by the parser tests.
