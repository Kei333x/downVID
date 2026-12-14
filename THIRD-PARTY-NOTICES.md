# Third-party notices

downVID itself is released under the [MIT License](LICENSE). It depends on, and its installer bundles,
third-party software. This file lists what is involved and where the licenses can be found.

## Programs bundled with the installer

These are separate executables that downVID starts as child processes. They are not linked into downVID,
they are not stored in this repository, and each one stays under its own license. The exact versions,
download URLs and checksums are pinned in [`src-tauri/sidecars.lock.json`](src-tauri/sidecars.lock.json) and
fetched by [`scripts/fetch-sidecars.ps1`](scripts/fetch-sidecars.ps1).

| Program | Used for | License | Source of the pinned version |
|---|---|---|---|
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) 2026.12.06 | Reading video pages and downloading media | The Unlicense for yt-dlp's own code. The official Windows executable bundles third-party components under other licenses, including GPLv3+, so the executable as a whole is distributed under GPLv3+; see `THIRD_PARTY_LICENSES.txt` in the yt-dlp release. | <https://github.com/yt-dlp/yt-dlp/tree/2026.12.06> |
| [FFmpeg](https://ffmpeg.org) n9.0.2-36-g6882969ce9 (`ffmpeg`, `ffprobe` and their DLLs) | Merging, converting and inspecting media | GNU LGPL (the `lgpl-shared` build from BtbN/FFmpeg-Builds; the exact version of the license is stated in the `LICENSE.txt` inside the build archive) | <https://github.com/FFmpeg/FFmpeg/commit/6882969ce9>, build scripts at <https://github.com/BtbN/FFmpeg-Builds/tree/autobuild-2026-10-26-14-25> |
| [Deno](https://deno.com) v2.9.8 | JavaScript runtime required by yt-dlp for some sites | MIT | <https://github.com/denoland/deno/tree/v2.9.8> |

FFmpeg is installed as a shared build: its DLLs sit next to `ffmpeg.exe` in the installation folder and can be
replaced with a compatible build of your own.

FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project. downVID is not affiliated with or
endorsed by the FFmpeg, yt-dlp or Deno projects.

### If you redistribute an installer

Building downVID for yourself needs nothing more. If you publish an installer, you are redistributing the
programs above and must comply with their licenses. In particular, ship alongside the binaries:

- the `LICENSE.txt` from the FFmpeg build archive;
- yt-dlp's `LICENSE` and `THIRD_PARTY_LICENSES.txt` (which includes the GPL text);
- Deno's `LICENSE.md`;
- the full list of license texts of the compiled-in libraries (see below);
- the complete corresponding source of the GPL and LGPL components, offered as those licenses require
  (including the build scripts); the links above point to the pinned versions, but check that they satisfy
  the license terms for your way of distributing.

The installer built from this repository currently ships only `LICENSE` and this file.

## Libraries compiled into downVID

downVID is built on [Tauri](https://tauri.app) (MIT or Apache-2.0), [React](https://react.dev) (MIT) and a
number of Rust crates and npm packages. All of them use permissive licenses (mostly MIT, Apache-2.0, BSD, ISC,
Zlib, Unicode-3.0) or the file-level copyleft MPL-2.0; none of them is under the GPL.

The current list can be generated from the lock files (an inventory, not a ready-made notices file for
redistribution):

```powershell
# Rust crates
cargo install cargo-license
cargo license --manifest-path src-tauri/Cargo.toml

# npm packages
pnpm licenses list
```

## Test data

The files under `tests/fixtures/` are trimmed and sanitized samples of the output that yt-dlp and ffprobe
produce for publicly available videos. They contain no media, only metadata needed by the parser tests.
