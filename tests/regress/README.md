# Regression on real URLs

Checks that downVID still works on real sites: for each line of `tests/regress-urls.txt` it creates a
download with the real queue (real yt-dlp, ffmpeg, ffprobe and deno, real network), 3 in parallel, and checks
the file with ffprobe. It is not part of `scripts/check.ps1`: run it by hand or once a week.

## How to run

```powershell
pwsh scripts/regress.ps1                 # all lines
pwsh scripts/regress.ps1 -Filter archive # only the lines containing "archive" (also in the note)
```

It needs the network and the sidecars in `src-tauri/binaries/` (`pwsh scripts/fetch-sidecars.ps1`, including
the `ffmpeg/` folder with the DLLs). The script runs `cargo test -p dv-queue --test regress` with
`DV_REGRESS=1`; without that variable the test does nothing. The exit code is non-zero if at least one URL
failed.

The summary (a table with the outcome, error code, duration and detail of each URL) is printed at the end
and saved in `src-tauri/target/regress-report.md`.

## Duration

From 2 to 6 minutes for the whole list (22 downloads, almost all under 3 minutes of content; the longest
are the 10-minute videos). It depends on the network and on the sites: Archive.org alone can take 5 minutes.

## Format of `tests/regress-urls.txt`

`<type> <request> <url> # note/license`. Empty lines and lines starting with `#` are ignored.

- `type`: `video`, `audio`, `playlist` (first 3 items, with the request applied to each).
- `request` for videos: `best-<c>` (best available), `<height>-<c>` (e.g. `720-mkv`),
  `<height>p<fps>-<c>` (e.g. `720p60-mkv`), `hdr-<c>` (prefers HDR, up to 1080p), `subs-<language>-<c>`
  (480p with embedded subtitles, e.g. `subs-en-mkv`). `<c>` is `mp4`, `mkv` or `webm`.
- `request` for audio (and for audio-only playlists): `mp3`, `m4a`, `opus`, `ogg`, `flac`, `wav`.

A download succeeds if the queue takes it to `Done` (including the queue's ffprobe check), the file exists,
is not empty, has the extension of the requested container and ffprobe finds the expected streams.

## If a URL fails

1. Look at the error code and the detail in the summary.
2. If the problem is on the site's side (YouTube and others change often): **update yt-dlp first**
   (`pwsh scripts/fetch-sidecars.ps1`) and rerun only that line with `-Filter`.
3. If it keeps failing with an updated yt-dlp, reproduce it by hand with `yt-dlp -v <url>`. If it is a
   yt-dlp or site problem, open or look up the yt-dlp issue; if the content was removed or restricted,
   replace the line with stable public content (CC or public domain, short, no DRM and no login) and note
   the license and the reason on the line.
4. If yt-dlp alone works and the test does not, it is a downVID bug.

## Format selection note

Archive.org `Popeye_forPresident` offers only mp4 240p and ogv (Theora). A `360-mp4` request used to pick
the ogv stream, and the remux to MP4 failed with `FfmpegFailed` ("Conversion failed!"). With the MP4 container the
selector in `dv-extractor/src/format.rs` therefore excludes `ogv` streams (`[ext!=ogv]`) and the codecs that MP4 cannot
hold, such as VP8 and Theora. The line uses `360-mp4` and covers this case.

## Other notes

- Wikimedia Commons pages other than `Big_Buck_Bunny_4K.webm` were tried to find a shorter one:
  "Unable to extract video info" (the extractor does not handle them or the file does not exist).
- No openly licensed 60 fps YouTube video under 3 minutes was found: that case uses Big Buck Bunny
  (CC BY, 10 minutes, 720p only).
