//! Regression on real URLs: active only with `DV_REGRESS=1`, otherwise it does nothing.
//!
//! Reads `tests/regress-urls.txt`, creates a download for each line with the real queue (real
//! yt-dlp, ffmpeg, ffprobe and deno, real network, ffprobe verification on), 3 in parallel. It
//! does not stop at the first error: it writes the summary to `target/regress-report.md` and
//! fails if at least one URL failed.
//!
//! Variables: `DV_REGRESS_FILTER` (only the lines that contain the text, case-insensitive),
//! `DV_REGRESS_REPORT` (summary path).

#![allow(clippy::unwrap_used, reason = "test")]

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::Harness;
use dv_core::{
    CodecPreference, Container, DownloadStatus, FormatRequest, NewDownload, PlaylistRef,
    SubtitleMode, SubtitleRequest,
};
use dv_extractor::analyze::AnalyzeTools;
use tokio::time::Instant;

/// Items downloaded from a playlist.
const PLAYLIST_ITEMS: usize = 3;
/// Maximum time of a download from the first status event.
const JOB_LIMIT: Duration = Duration::from_secs(600);
/// Maximum time of a playlist analysis.
const ANALYZE_LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video,
    Audio,
    Playlist,
}

#[derive(Debug)]
struct Line {
    kind: Kind,
    request: String,
    url: String,
}

/// Outcome of a download (one line of the summary).
#[derive(Debug)]
struct Outcome {
    line: usize,
    label: String,
    request: String,
    url: String,
    ok: bool,
    code: String,
    seconds: f64,
    detail: String,
}

fn manifest(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn parse_lines(text: &str, filter: Option<&str>) -> Vec<(usize, Line)> {
    let mut lines = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let content = raw.split('#').next().unwrap_or("").trim();
        if content.is_empty() {
            continue;
        }
        if let Some(filter) = filter
            && !raw.to_lowercase().contains(&filter.to_lowercase())
        {
            continue;
        }
        let mut parts = content.split_whitespace();
        let (Some(kind), Some(request), Some(url)) = (parts.next(), parts.next(), parts.next())
        else {
            panic!("line {} is not valid: {raw}", index + 1);
        };
        let kind = match kind {
            "video" => Kind::Video,
            "audio" => Kind::Audio,
            "playlist" => Kind::Playlist,
            other => panic!("line {}: unknown type {other}", index + 1),
        };
        lines.push((
            index + 1,
            Line {
                kind,
                request: request.to_owned(),
                url: url.to_owned(),
            },
        ));
    }
    lines
}

fn container(name: &str) -> Result<Container, String> {
    Ok(match name {
        "mp4" => Container::Mp4,
        "mkv" => Container::Mkv,
        "webm" => Container::Webm,
        "mp3" => Container::Mp3,
        "m4a" => Container::M4a,
        "opus" => Container::Opus,
        "ogg" => Container::Ogg,
        "flac" => Container::Flac,
        "wav" => Container::Wav,
        other => return Err(format!("unknown container: {other}")),
    })
}

fn extension(container: Container) -> &'static str {
    match container {
        Container::Mp4 => "mp4",
        Container::Mkv => "mkv",
        Container::Webm => "webm",
        Container::Mp3 => "mp3",
        Container::M4a => "m4a",
        Container::Opus => "opus",
        Container::Ogg => "ogg",
        Container::Flac => "flac",
        Container::Wav => "wav",
    }
}

/// Short request name: `best-mp4`, `720-mkv`, `720p60-mkv`, `hdr-mkv`, `subs-en-mkv` for
/// videos; just the container (`mp3`, `m4a`, ...) for audio.
fn parse_request(
    kind: Kind,
    name: &str,
) -> Result<(FormatRequest, Option<SubtitleRequest>), String> {
    if kind != Kind::Video && !name.contains('-') {
        let container = container(name)?;
        return Ok((
            FormatRequest::Audio {
                container,
                bitrate_k: None,
            },
            None,
        ));
    }
    let (head, tail) = name
        .rsplit_once('-')
        .ok_or_else(|| format!("invalid request: {name}"))?;
    let container = container(tail)?;
    let video = |max_height, max_fps, hdr| FormatRequest::Video {
        max_height,
        max_fps,
        codec: CodecPreference::Any,
        hdr,
        container,
    };
    if head == "best" {
        return Ok((video(None, None, false), None));
    }
    if head == "hdr" {
        return Ok((video(Some(1080), None, true), None));
    }
    if let Some(lang) = head.strip_prefix("subs-") {
        let subs = SubtitleRequest {
            languages: vec![lang.to_owned()],
            automatic: false,
            mode: SubtitleMode::Embed,
        };
        return Ok((video(Some(480), None, false), Some(subs)));
    }
    let (height, fps) = match head.split_once('p') {
        Some((height, fps)) => (height, Some(fps)),
        None => (head, None),
    };
    let height: u32 = height
        .parse()
        .map_err(|_| format!("invalid height: {name}"))?;
    let fps = fps
        .map(|f| f.parse::<u32>().map_err(|_| format!("invalid fps: {name}")))
        .transpose()?;
    Ok((video(Some(height), fps, false), None))
}

fn tools() -> (AnalyzeTools, PathBuf) {
    let bin = manifest("../../binaries");
    let tool = |name: &str| bin.join(format!("{name}-x86_64-pc-windows-msvc.exe"));
    let tools = AnalyzeTools {
        yt_dlp: tool("yt-dlp"),
        deno: Some(tool("deno")),
        ffmpeg: Some(bin.join("ffmpeg").join("ffmpeg.exe")),
        proxy: None,
        cookies_dir: None,
        temp_dir: None,
    };
    (tools, bin.join("ffmpeg").join("ffprobe.exe"))
}

/// A download to run, with the line of the file it comes from.
struct Planned {
    line: usize,
    label: String,
    request: String,
    url: String,
    new: NewDownload,
    expected: Container,
}

fn failed(
    line: usize,
    label: &str,
    request: &str,
    url: &str,
    code: &str,
    detail: String,
) -> Outcome {
    Outcome {
        line,
        label: label.to_owned(),
        request: request.to_owned(),
        url: url.to_owned(),
        ok: false,
        code: code.to_owned(),
        seconds: 0.0,
        detail,
    }
}

fn expected_container(request: &FormatRequest) -> Container {
    match request {
        FormatRequest::Video { container, .. }
        | FormatRequest::Audio { container, .. }
        | FormatRequest::Exact { container, .. } => *container,
    }
}

/// Turns the lines into downloads; invalid lines or playlists that cannot be analyzed become
/// failed outcomes right away.
#[allow(clippy::too_many_lines, reason = "one test line per error branch")]
async fn plan(
    h: &Harness,
    lines: &[(usize, Line)],
    tools: &AnalyzeTools,
    failures: &mut Vec<Outcome>,
) -> Vec<Planned> {
    let mut planned = Vec::new();
    for (number, line) in lines {
        let (request, subtitles) = match parse_request(line.kind, &line.request) {
            Ok(parsed) => parsed,
            Err(err) => {
                failures.push(failed(
                    *number,
                    "-",
                    &line.request,
                    &line.url,
                    "request",
                    err,
                ));
                continue;
            }
        };
        let expected = expected_container(&request);
        let dir = h.output.join(format!("{number:02}"));
        let mut base = h.new_download_in(false, &dir);
        base.request = request;
        base.subtitles = subtitles;
        if line.kind != Kind::Playlist {
            base.url.clone_from(&line.url);
            planned.push(Planned {
                line: *number,
                label: line.kind_label(),
                request: line.request.clone(),
                url: line.url.clone(),
                new: base,
                expected,
            });
            continue;
        }
        let analysis = tokio::time::timeout(
            ANALYZE_LIMIT,
            dv_extractor::analyze::analyze(&line.url, tools),
        )
        .await;
        let playlist = match analysis {
            Ok(Ok(analysis)) => match analysis.result {
                dv_core::AnalyzeResult::Playlist(playlist) => playlist,
                dv_core::AnalyzeResult::Video(_) => {
                    let detail = "a playlist was expected".to_owned();
                    failures.push(failed(
                        *number,
                        "analysis",
                        &line.request,
                        &line.url,
                        "analyze",
                        detail,
                    ));
                    continue;
                }
            },
            Ok(Err(err)) => {
                let detail = err.detail.clone().unwrap_or(err.message);
                failures.push(failed(
                    *number,
                    "analysis",
                    &line.request,
                    &line.url,
                    "analyze",
                    detail,
                ));
                continue;
            }
            Err(_) => {
                let detail = format!("analysis beyond {ANALYZE_LIMIT:?}");
                failures.push(failed(
                    *number,
                    "analysis",
                    &line.request,
                    &line.url,
                    "timeout",
                    detail,
                ));
                continue;
            }
        };
        let count = u32::try_from(PLAYLIST_ITEMS).unwrap();
        if playlist.entries.len() < PLAYLIST_ITEMS {
            let detail = format!("items found: {}", playlist.entries.len());
            failures.push(failed(
                *number,
                "analysis",
                &line.request,
                &line.url,
                "analyze",
                detail,
            ));
            continue;
        }
        for entry in &playlist.entries[..PLAYLIST_ITEMS] {
            let mut new = base.clone();
            new.url.clone_from(&entry.url);
            new.title.clone_from(&entry.title);
            new.playlist = Some(PlaylistRef {
                title: playlist.title.clone(),
                index: entry.index,
                count,
            });
            planned.push(Planned {
                line: *number,
                label: format!("playlist {}/{PLAYLIST_ITEMS}", entry.index),
                request: line.request.clone(),
                url: entry.url.clone(),
                new,
                expected,
            });
        }
    }
    planned
}

impl Line {
    fn kind_label(&self) -> String {
        match self.kind {
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Playlist => "playlist",
        }
        .to_owned()
    }
}

/// Description of the downloaded file (and checks beyond those of the queue).
async fn check_file(path: &Path, expected: Container, ffprobe: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("file missing: {e}"))?;
    if meta.len() == 0 {
        return Err("empty file".to_owned());
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !ext.eq_ignore_ascii_case(extension(expected)) {
        return Err(format!("extension {ext}, expected {}", extension(expected)));
    }
    let report = dv_media::probe(ffprobe, path)
        .await
        .map_err(|e| format!("ffprobe: {e}"))?;
    let mut text = format!(
        "{ext}, {:.1} MB",
        f64::from(u32::try_from(meta.len() / 1024).unwrap_or(u32::MAX)) / 1024.0
    );
    if let Some(video) = &report.video {
        let _ = write!(
            text,
            ", {} {}x{}",
            video.codec,
            video.width.unwrap_or(0),
            video.height.unwrap_or(0)
        );
    } else if expected.is_audio_only() {
        // Audio only: the file must not have a video stream (the cover is excluded by the probe).
    } else {
        return Err("video stream missing".to_owned());
    }
    if let Some(audio) = &report.audio {
        let _ = write!(text, ", audio {}", audio.codec);
    }
    if let Some(duration) = report.duration_s {
        let _ = write!(text, ", {duration:.0} s");
    }
    Ok(text)
}

fn cell(text: &str) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c == '\n' { ' ' } else { c })
        .collect();
    let short: String = one_line.chars().take(160).collect();
    short.replace('|', "\\|")
}

fn report(outcomes: &[Outcome], total: Duration) -> String {
    let ok = outcomes.iter().filter(|o| o.ok).count();
    let mut text = String::from("# Regression on real URLs\n\n");
    let _ = writeln!(
        text,
        "OK: {ok} / {} · failed: {} · total duration: {:.0} s\n",
        outcomes.len(),
        outcomes.len() - ok,
        total.as_secs_f64()
    );
    text.push_str("| Line | Type | Request | URL | Outcome | Code | Duration (s) | Detail |\n");
    text.push_str("| ---- | ---- | ------- | --- | ------- | ---- | ------------ | ------ |\n");
    for o in outcomes {
        let _ = writeln!(
            text,
            "| {} | {} | {} | {} | {} | {} | {:.1} | {} |",
            o.line,
            o.label,
            o.request,
            cell(&o.url),
            if o.ok { "OK" } else { "FAILED" },
            o.code,
            o.seconds,
            cell(&o.detail)
        );
    }
    text
}

/// Outcome of a finished (or timed out) download, based on the store row and the produced file.
async fn judge(
    plan: &Planned,
    row: &dv_core::DownloadRow,
    status: Option<DownloadStatus>,
    seconds: f64,
    timed_out: bool,
    ffprobe: &Path,
) -> Outcome {
    let mut outcome = Outcome {
        line: plan.line,
        label: plan.label.clone(),
        request: plan.request.clone(),
        url: plan.url.clone(),
        ok: false,
        code: format!("{status:?}"),
        seconds,
        detail: String::new(),
    };
    if timed_out {
        "timeout".clone_into(&mut outcome.code);
        outcome.detail = format!("beyond {JOB_LIMIT:?}");
    } else if status == Some(DownloadStatus::Done) {
        let checked = match &row.output_path {
            Some(path) => check_file(Path::new(path), plan.expected, ffprobe).await,
            None => Err("final path missing".to_owned()),
        };
        match checked {
            Ok(info) => {
                outcome.ok = true;
                "ok".clone_into(&mut outcome.code);
                outcome.detail = info;
            }
            Err(err) => {
                "file".clone_into(&mut outcome.code);
                outcome.detail = err;
            }
        }
    } else if let Some(error) = &row.error {
        outcome.code = format!("{:?}", error.code);
        outcome.detail = error
            .detail
            .clone()
            .unwrap_or_else(|| error.message.clone());
    }
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn regress_real_urls() {
    if std::env::var_os("DV_REGRESS").is_none() {
        return;
    }
    let started = Instant::now();
    let filter = std::env::var("DV_REGRESS_FILTER")
        .ok()
        .filter(|f| !f.is_empty());
    let text = std::fs::read_to_string(manifest("../../../tests/regress-urls.txt")).unwrap();
    let lines = parse_lines(&text, filter.as_deref());
    assert!(!lines.is_empty(), "no lines to run");

    let (tools, ffprobe) = tools();
    let h = Harness::new("regress", &[]).await;
    let mut config = h.config();
    config.tools = tools.clone();
    config.ffprobe = Some(ffprobe.clone());
    config.max_concurrent = 3;
    let queue = h.start(config).await;

    let mut outcomes = Vec::new();
    let planned = plan(&h, &lines, &tools, &mut outcomes).await;
    let rows = queue
        .enqueue_many(planned.iter().map(|p| p.new.clone()).collect())
        .await
        .unwrap();

    // A download is finished when its state is neither queued nor active anymore.
    let mut pending: Vec<usize> = (0..planned.len()).collect();
    let mut done: Vec<Option<Outcome>> = (0..planned.len()).map(|_| None).collect();
    while !pending.is_empty() {
        let mut still = Vec::new();
        for index in pending {
            let (plan, id) = (&planned[index], &rows[index].id);
            let (first, last, status) = h.sink.with(|log| {
                let events: Vec<_> = log.statuses.iter().filter(|e| &e.id == id).collect();
                (
                    events.first().map(|e| e.at),
                    events.last().map(|e| e.at),
                    events.last().map(|e| e.status),
                )
            });
            let settled = status.is_some_and(|s| !s.is_running() && s != DownloadStatus::Queued);
            let timed_out = first.is_some_and(|f| f.elapsed() > JOB_LIMIT) && !settled;
            if !settled && !timed_out {
                still.push(index);
                continue;
            }
            let seconds = match (first, last) {
                (Some(f), Some(l)) if settled => l.duration_since(f).as_secs_f64(),
                (Some(f), _) => f.elapsed().as_secs_f64(),
                _ => 0.0,
            };
            let row = h.row(id).await;
            let outcome = judge(plan, &row, status, seconds, timed_out, &ffprobe).await;
            done[index] = Some(outcome);
        }
        pending = still;
        if !pending.is_empty() {
            // Polling interval for the download states.
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    queue.shutdown().await;

    outcomes.extend(done.into_iter().flatten());
    outcomes.sort_by_key(|o| o.line);
    let summary = report(&outcomes, started.elapsed());
    let path = std::env::var_os("DV_REGRESS_REPORT")
        .map_or_else(|| manifest("../../target/regress-report.md"), PathBuf::from);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &summary).unwrap();
    eprintln!("{summary}\nsummary written to {}", path.display());

    let failures: Vec<_> = outcomes.iter().filter(|o| !o.ok).collect();
    assert!(failures.is_empty(), "failed URLs: {}", failures.len());
}
