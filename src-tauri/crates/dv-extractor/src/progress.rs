//! Progress lines printed by yt-dlp during a download.
//!
//! `download_args` sets the `--progress-template` templates: the useful lines start with
//! `DVPROG ` (download progress, on stdout), `DVPP ` (post-processing, on stderr), `DVLIST `
//! (size of the list the video comes from, on stdout) and `DVFILE ` (final path, on stdout).
//! Everything else is log.
//!
//! The yt-dlp fields `_…_str` and `_percent` are not used: in fragmented downloads `_percent` is
//! already 100 at the first fragment. Progress is computed from the raw numbers.

use dv_core::{DownloadId, DownloadProgress, ProgressPhase};
use serde_json::{Map, Value};

const PREFIX_DOWNLOAD: &str = "DVPROG ";
const PREFIX_POSTPROCESS: &str = "DVPP ";
const PREFIX_FILE: &str = "DVFILE ";
const PREFIX_LIST: &str = "DVLIST ";

/// `DVPROG` line: state of a single stream (video or audio) being downloaded.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DownloadTick {
    /// `downloading`, `finished` or `error`.
    pub status: String,
    pub downloaded_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub total_bytes_estimate: Option<u64>,
    pub speed: Option<f64>,
    pub eta_s: Option<u64>,
    pub fragment_index: Option<u64>,
    pub fragment_count: Option<u64>,
    pub filename: Option<String>,
}

/// `DVPP` line: a postprocessor that starts or finishes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PostprocessTick {
    /// `started` or `finished`.
    pub status: String,
    /// E.g. `Merger`, `ExtractAudio`, `EmbedThumbnail`.
    pub postprocessor: Option<String>,
}

/// A classified yt-dlp output line.
#[derive(Debug, Clone, PartialEq)]
pub enum ProgressLine {
    Download(DownloadTick),
    Postprocess(PostprocessTick),
    /// The address turned out to be a list with this many items (`DVLIST …`); `None` if the site
    /// does not say how many. A single video gives no such line ([`Self::Other`]).
    ListSize(Option<u32>),
    /// Path of the final file (`DVFILE …`).
    FinalPath(String),
    /// Any other line (goes to the log).
    Other,
}

/// Non-negative number as `u64`: yt-dlp sometimes writes bytes as a float (`1024.0`).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is finite, non-negative and rounded; the cast saturates at the u64 limits"
)]
fn as_u64(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    value
        .as_f64()
        .filter(|f| f.is_finite() && *f >= 0.0)
        .map(|f| f.round() as u64)
}

fn field_u64(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key).and_then(as_u64)
}

fn field_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Classifies an output line. Never panics: invalid JSON → `Other`.
#[must_use]
pub fn parse_line(line: &str) -> ProgressLine {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(path) = line.strip_prefix(PREFIX_FILE) {
        return ProgressLine::FinalPath(path.to_owned());
    }
    if let Some(list) = line.strip_prefix(PREFIX_LIST) {
        // Number of items and position in the list; 0 = unknown.
        let mut numbers = list.split(' ').map(|n| n.parse::<u32>().unwrap_or(0));
        let (count, position) = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
        return match (count, position) {
            (0, 0) => ProgressLine::Other,
            (0, _) => ProgressLine::ListSize(None),
            (count, _) => ProgressLine::ListSize(Some(count)),
        };
    }
    if let Some(json) = line.strip_prefix(PREFIX_DOWNLOAD) {
        return match serde_json::from_str::<Value>(json) {
            Ok(Value::Object(obj)) => ProgressLine::Download(DownloadTick {
                status: field_str(&obj, "status").unwrap_or_default(),
                downloaded_bytes: field_u64(&obj, "downloaded_bytes"),
                total_bytes: field_u64(&obj, "total_bytes"),
                total_bytes_estimate: field_u64(&obj, "total_bytes_estimate"),
                speed: obj
                    .get("speed")
                    .and_then(Value::as_f64)
                    .filter(|s| s.is_finite() && *s >= 0.0),
                eta_s: field_u64(&obj, "eta"),
                fragment_index: field_u64(&obj, "fragment_index"),
                fragment_count: field_u64(&obj, "fragment_count"),
                filename: field_str(&obj, "filename"),
            }),
            _ => ProgressLine::Other,
        };
    }
    if let Some(json) = line.strip_prefix(PREFIX_POSTPROCESS) {
        return match serde_json::from_str::<Value>(json) {
            Ok(Value::Object(obj)) => ProgressLine::Postprocess(PostprocessTick {
                status: field_str(&obj, "status").unwrap_or_default(),
                postprocessor: field_str(&obj, "postprocessor"),
            }),
            _ => ProgressLine::Other,
        };
    }
    ProgressLine::Other
}

/// Overall progress at a given moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// From 0 to 1, never decreasing during the download.
    pub progress: f64,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
    pub speed_bps: Option<f64>,
    pub eta_s: Option<u64>,
    pub phase: ProgressPhase,
}

impl Snapshot {
    /// Payload of the `download://progress` event.
    #[must_use]
    pub fn into_event(self, id: DownloadId) -> DownloadProgress {
        DownloadProgress {
            id,
            progress: self.progress,
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
            speed_bps: self.speed_bps,
            eta_s: self.eta_s,
            phase: self.phase,
        }
    }
}

/// Extensions of the subtitle files that yt-dlp downloads before conversion.
const SUBTITLE_EXTENSIONS: [&str; 9] = [
    "vtt", "srt", "ttml", "srv1", "srv2", "srv3", "json3", "ass", "lrc",
];

/// `true` if the name (with or without a language code, e.g. `x.en.vtt`) is a subtitle file.
fn is_subtitle_file(filename: &str) -> bool {
    let name = filename.rsplit(['\\', '/']).next().unwrap_or(filename);
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        SUBTITLE_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Postprocessors that yt-dlp runs in the `before_dl` stage, that is **before** downloading the
/// streams: with `--convert-subs` (set by `download_args`) the subtitles are downloaded and
/// converted before the video (order verified with yt-dlp 2026.10.26:
/// `DVPROG …en.vtt` → `DVPP SubtitlesConvertor` → `DVPROG …mp4` → `DVPP Merger`).
/// `MetadataParser` (`--replace-in-metadata`) runs even earlier, in the `pre_process` stage.
const BEFORE_DOWNLOAD_POSTPROCESSORS: [&str; 2] = ["SubtitlesConvertor", "MetadataParser"];

fn is_before_download(postprocessor: &str) -> bool {
    BEFORE_DOWNLOAD_POSTPROCESSORS.contains(&postprocessor)
}

/// Stream being downloaded.
#[derive(Debug, Clone, Default)]
struct Stream {
    filename: Option<String>,
    downloaded: u64,
    /// `total_bytes`, otherwise `total_bytes_estimate` (0 = unknown).
    total: Option<u64>,
    /// `total` comes from `total_bytes`, not from the estimate.
    total_is_exact: bool,
    fragment_index: Option<u64>,
    fragment_count: Option<u64>,
}

impl Stream {
    /// Fraction completed, from 0 to 1.
    ///
    /// The estimate of a fragmented download is only as good as the sizes of the fragments: if the
    /// site does not declare them it equals the bytes already downloaded (100% on the first line).
    /// In that case the completed fragments count; otherwise the estimate applies, up to the end of
    /// the fragment in progress.
    #[allow(
        clippy::cast_precision_loss,
        reason = "the ratio is only used for a progress bar"
    )]
    fn fraction(&self) -> f64 {
        let ratio = |done: u64, total: u64| (done as f64 / total as f64).clamp(0.0, 1.0);
        let fragments = self
            .fragment_index
            .zip(self.fragment_count.filter(|count| *count > 0));
        match (self.total, fragments) {
            (Some(total), Some((index, count))) if !self.total_is_exact && count > 1 => {
                if self.downloaded >= total {
                    ratio(index, count)
                } else {
                    ratio(self.downloaded, total).min(ratio(index.saturating_add(1), count))
                }
            }
            (Some(total), _) => ratio(self.downloaded, total),
            (None, Some((index, count))) => ratio(index, count),
            (None, None) => 0.0,
        }
    }
}

/// Turns the progress lines into an overall progress.
#[derive(Debug, Clone)]
pub struct ProgressTracker {
    streams: u32,
    completed: u32,
    completed_bytes: u64,
    completed_total: u64,
    current: Option<Stream>,
    last_finished: Option<String>,
    postprocessing: bool,
    last_progress: f64,
}

impl ProgressTracker {
    /// `streams`: how many streams yt-dlp downloads (2 for separate video and audio, 1 otherwise).
    /// It is an estimate: if more or fewer arrive, progress stays within `[0, 1]`.
    #[must_use]
    pub fn new(streams: u32) -> Self {
        Self {
            streams: streams.max(1),
            completed: 0,
            completed_bytes: 0,
            completed_total: 0,
            current: None,
            last_finished: None,
            postprocessing: false,
            last_progress: 0.0,
        }
    }

    /// Updates the state; returns the new progress if the line changes it.
    pub fn update(&mut self, line: &ProgressLine) -> Option<Snapshot> {
        match line {
            ProgressLine::Download(tick) => self.on_download(tick),
            ProgressLine::Postprocess(tick) => self.on_postprocess(tick),
            ProgressLine::ListSize(_) | ProgressLine::FinalPath(_) | ProgressLine::Other => None,
        }
    }

    /// Closes the current stream (finished or replaced by another one).
    fn complete_current(&mut self) {
        if let Some(stream) = self.current.take() {
            self.completed = self.completed.saturating_add(1);
            self.completed_bytes = self.completed_bytes.saturating_add(stream.downloaded);
            self.completed_total = self
                .completed_total
                .saturating_add(stream.total.unwrap_or(stream.downloaded));
            self.last_finished = stream.filename;
        }
    }

    fn on_download(&mut self, tick: &DownloadTick) -> Option<Snapshot> {
        if self.postprocessing {
            return None;
        }
        // Subtitle files are not streams: they count neither as progress nor as bytes.
        if tick.filename.as_deref().is_some_and(is_subtitle_file) {
            return None;
        }
        let finished = tick.status == "finished";
        // A different name means the previous stream is finished (even without "finished").
        if let (Some(current), Some(name)) = (&self.current, &tick.filename)
            && current.filename.as_ref().is_some_and(|c| c != name)
        {
            self.complete_current();
        }
        if self.current.is_none() {
            // Repeated line of an already closed stream.
            if tick.filename.is_some() && tick.filename == self.last_finished {
                return None;
            }
            self.current = Some(Stream {
                filename: tick.filename.clone(),
                ..Stream::default()
            });
        }
        if let Some(stream) = &mut self.current {
            if let Some(done) = tick.downloaded_bytes {
                stream.downloaded = done;
            }
            let exact = tick.total_bytes.filter(|t| *t > 0);
            let total = exact.or_else(|| tick.total_bytes_estimate.filter(|t| *t > 0));
            if total.is_some() {
                stream.total = total;
                stream.total_is_exact = exact.is_some();
            }
            stream.fragment_index = tick.fragment_index.or(stream.fragment_index);
            stream.fragment_count = tick.fragment_count.or(stream.fragment_count);
        }
        let fraction = self.current.as_ref().map_or(0.0, Stream::fraction);
        if finished {
            self.complete_current();
        }
        let in_flight = if finished { 0.0 } else { fraction };
        let (bytes_done, bytes_total) = self.bytes();
        let progress = ((f64::from(self.completed) + in_flight) / f64::from(self.streams))
            .clamp(0.0, 1.0)
            .max(self.last_progress);
        self.last_progress = progress;
        Some(Snapshot {
            progress,
            bytes_done,
            bytes_total,
            speed_bps: tick.speed,
            eta_s: tick.eta_s,
            phase: ProgressPhase::Download,
        })
    }

    /// Current phase: becomes `Postprocess` with the first `DVPP` that ends the download.
    #[must_use]
    pub fn phase(&self) -> ProgressPhase {
        if self.postprocessing {
            ProgressPhase::Postprocess
        } else {
            ProgressPhase::Download
        }
    }

    fn on_postprocess(&mut self, tick: &PostprocessTick) -> Option<Snapshot> {
        if self.postprocessing {
            return None;
        }
        // A `before_dl` postprocessor runs before the streams are downloaded (e.g. subtitle
        // conversion): until a stream is completed the download has not started yet.
        if self.completed == 0
            && tick
                .postprocessor
                .as_deref()
                .is_some_and(is_before_download)
        {
            return None;
        }
        self.postprocessing = true;
        self.last_progress = 1.0;
        let (bytes_done, bytes_total) = self.bytes();
        Some(Snapshot {
            progress: 1.0,
            bytes_done,
            bytes_total,
            speed_bps: None,
            eta_s: None,
            phase: ProgressPhase::Postprocess,
        })
    }

    /// Bytes downloaded and total (closed streams plus the current one).
    fn bytes(&self) -> (Option<u64>, Option<u64>) {
        let done = self
            .completed_bytes
            .saturating_add(self.current.as_ref().map_or(0, |s| s.downloaded));
        let total = match &self.current {
            None => Some(self.completed_total),
            Some(stream) => stream.total.map(|t| self.completed_total.saturating_add(t)),
        };
        (Some(done), total)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const DIR: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/fixtures/progress"
    );

    /// Reads stdout and then stderr of the fixture.
    fn fixture_lines(name: &str) -> Vec<String> {
        let mut lines = Vec::new();
        for stream in ["stdout", "stderr"] {
            let path = format!("{DIR}/{name}.{stream}.txt");
            let text = std::fs::read_to_string(&path).unwrap();
            lines.extend(text.lines().map(str::to_owned));
        }
        lines
    }

    fn run(name: &str, streams: u32) -> (Vec<Snapshot>, Vec<String>) {
        let mut tracker = ProgressTracker::new(streams);
        let mut snapshots = Vec::new();
        let mut files = Vec::new();
        for line in fixture_lines(name) {
            let parsed = parse_line(&line);
            if let ProgressLine::FinalPath(path) = &parsed {
                files.push(path.clone());
            }
            snapshots.extend(tracker.update(&parsed));
        }
        (snapshots, files)
    }

    fn check_invariants(snapshots: &[Snapshot]) {
        assert!(!snapshots.is_empty());
        let last = snapshots.last().unwrap();
        assert!((last.progress - 1.0).abs() < f64::EPSILON);
        assert_eq!(last.phase, ProgressPhase::Postprocess);
        let mut prev = 0.0;
        for s in snapshots {
            assert!((0.0..=1.0).contains(&s.progress));
            assert!(s.progress >= prev, "progress decreasing");
            prev = s.progress;
        }
    }

    #[test]
    fn fixture_video_merge() {
        let (snapshots, files) = run("video_merge", 2);
        check_invariants(&snapshots);
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0],
            r"C:\Users\user\Videos\downVID\out\Me at the zoo [jNQXAC9IVRw].mp4"
        );
        let text: Vec<String> = snapshots.iter().map(describe).collect();
        insta::assert_snapshot!(text.join("\n"));
    }

    #[test]
    fn fixture_audio_mp3() {
        let (snapshots, files) = run("audio_mp3", 1);
        check_invariants(&snapshots);
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0],
            r"C:\Users\user\Videos\downVID\out\Me at the zoo [jNQXAC9IVRw].mp3"
        );
    }

    #[test]
    fn fixture_hls_fragments() {
        // The site does not declare the fragment sizes: the estimate says 100% on every line.
        for streams in [1, 2] {
            let (snapshots, files) = run("hls_fragments", streams);
            check_invariants(&snapshots);
            assert_eq!(files.len(), 1);
            assert!(snapshots[0].progress < 0.05, "{:?}", snapshots[0]);
            let halfway = snapshots
                .iter()
                .filter(|s| (0.1..0.9).contains(&s.progress))
                .count();
            assert!(halfway > 5, "{halfway}");
        }
    }

    #[test]
    fn fixture_video_with_subtitle_file() {
        let (snapshots, files) = run("video_subs_file", 2);
        check_invariants(&snapshots);
        assert_eq!(files.len(), 1);
        // The subtitle (1480 bytes) arrives first but is not a stream: the first
        // progress is the video's, from almost 0 and with only the video's bytes.
        let first = &snapshots[0];
        assert_eq!(first.bytes_done, Some(1024));
        assert_eq!(first.bytes_total, Some(8_400_662));
        assert!(first.progress < 0.001, "starts at 0, not at 0.5");
        let last_download = snapshots
            .iter()
            .rfind(|s| s.phase == ProgressPhase::Download)
            .unwrap();
        assert!((last_download.progress - 1.0).abs() < f64::EPSILON);
        assert_eq!(last_download.bytes_done, Some(8_400_662 + 14_400_537));
        assert_eq!(last_download.bytes_total, Some(8_400_662 + 14_400_537));
    }

    /// Fixture lines in the real yt-dlp order with subtitles: the subtitle
    /// (stdout), then `SubtitlesConvertor` (stderr, `before_dl` stage), then the streams (stdout),
    /// then the other postprocessors (stderr) and finally `DVFILE` (stdout, `after_move`).
    fn fixture_lines_real_order(name: &str) -> Vec<String> {
        let read = |stream: &str| -> Vec<String> {
            std::fs::read_to_string(format!("{DIR}/{name}.{stream}.txt"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        };
        let stdout = read("stdout");
        let stderr = read("stderr");
        let is_subtitle_line = |line: &&String| {
            matches!(parse_line(line), ProgressLine::Download(t)
                if t.filename.as_deref().is_some_and(is_subtitle_file))
        };
        let is_convertor = |line: &&String| line.contains("SubtitlesConvertor");
        let mut lines: Vec<String> = stdout.iter().filter(is_subtitle_line).cloned().collect();
        lines.extend(stderr.iter().filter(is_convertor).cloned());
        lines.extend(
            stdout
                .iter()
                .filter(|l| !is_subtitle_line(l) && !l.starts_with(PREFIX_FILE))
                .cloned(),
        );
        lines.extend(stderr.iter().filter(|l| !is_convertor(l)).cloned());
        lines.extend(
            stdout
                .iter()
                .filter(|l| l.starts_with(PREFIX_FILE))
                .cloned(),
        );
        lines
    }

    #[test]
    fn fixture_video_with_subtitle_file_in_real_order() {
        let lines = fixture_lines_real_order("video_subs_file");
        // The reconstructed order: subtitle, conversion, then the video.
        assert!(lines[0].contains(".en.vtt"));
        assert!(lines[3].contains("SubtitlesConvertor"));
        assert!(lines[5].contains(".f395.mp4"));
        assert!(lines.last().unwrap().starts_with(PREFIX_FILE));

        let mut tracker = ProgressTracker::new(2);
        let mut snapshots = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            let parsed = parse_line(line);
            snapshots.extend(tracker.update(&parsed));
            if index < 6 {
                // Subtitle and `SubtitlesConvertor`: the download is not finished yet.
                assert_eq!(tracker.phase(), ProgressPhase::Download, "line {index}");
            }
        }
        check_invariants(&snapshots);
        let first = &snapshots[0];
        assert_eq!(first.phase, ProgressPhase::Download);
        assert!(first.progress < 0.001, "starts at 0: {first:?}");
        // During video and audio the phase stays `Download`, with progress that grows.
        let download: Vec<_> = snapshots
            .iter()
            .filter(|s| s.phase == ProgressPhase::Download)
            .collect();
        assert!(download.len() > 30, "{} snapshot", download.len());
        assert!(
            download
                .iter()
                .any(|s| s.progress > 0.2 && s.progress < 0.8)
        );
        assert!((download.last().unwrap().progress - 1.0).abs() < f64::EPSILON);
        // A single switch to `Postprocess`, after the whole download (with `Merger`).
        let switch = snapshots
            .iter()
            .position(|s| s.phase == ProgressPhase::Postprocess)
            .unwrap();
        assert_eq!(switch, snapshots.len() - 1);
        assert_eq!(tracker.phase(), ProgressPhase::Postprocess);
    }

    #[test]
    fn before_download_postprocessor_does_not_end_the_download() {
        let mut tracker = ProgressTracker::new(1);
        let convertor =
            parse_line(r#"DVPP {"status":"started","postprocessor":"SubtitlesConvertor"}"#);
        assert!(tracker.update(&convertor).is_none());
        assert_eq!(tracker.phase(), ProgressPhase::Download);
        let video = tick(
            r#"{"status":"downloading","downloaded_bytes":25,"total_bytes":100,"filename":"x.mp4"}"#,
        );
        let snap = tracker.update(&video).unwrap();
        assert_eq!(snap.phase, ProgressPhase::Download);
        assert!((snap.progress - 0.25).abs() < f64::EPSILON);
        // After a completed stream, `SubtitlesConvertor` also ends the download.
        let done = tick(
            r#"{"status":"finished","downloaded_bytes":100,"total_bytes":100,"filename":"x.mp4"}"#,
        );
        tracker.update(&done).unwrap();
        let snap = tracker.update(&convertor).unwrap();
        assert_eq!(snap.phase, ProgressPhase::Postprocess);
        assert_eq!(tracker.phase(), ProgressPhase::Postprocess);
    }

    #[test]
    fn fixture_failed_subtitles_only_produce_no_progress() {
        // Without `-i` the download stops on the 429 before the video: there are only subtitle
        // lines, which must not produce any progress.
        let (snapshots, files) = run("video_subs_429", 2);
        assert!(snapshots.is_empty(), "{snapshots:?}");
        assert!(files.is_empty());
    }

    #[test]
    fn subtitle_files_are_recognised_by_extension() {
        for name in [
            r"C:\tmp\file_x.en.vtt",
            "a/b/c.it.srt",
            "x.ttml",
            "x.srv1",
            "x.srv2",
            "x.srv3",
            "x.json3",
            "x.ASS",
            "x.pt-BR.lrc",
        ] {
            assert!(is_subtitle_file(name), "{name}");
        }
        for name in [
            r"C:\tmp\file_x.f395.mp4",
            "x.webm",
            "x.m4a",
            "vtt",
            "x.vtt.part",
            "dir.vtt\\video.mp4",
            "",
        ] {
            assert!(!is_subtitle_file(name), "{name}");
        }
    }

    #[test]
    fn subtitle_ticks_do_not_become_streams() {
        let mut tracker = ProgressTracker::new(1);
        let sub = tick(
            r#"{"status":"finished","downloaded_bytes":1480,"total_bytes":1480,"filename":"C:\\t\\x.en.vtt"}"#,
        );
        assert!(tracker.update(&sub).is_none());
        let video = tick(
            r#"{"status":"downloading","downloaded_bytes":50,"total_bytes":100,"filename":"C:\\t\\x.f1.mp4"}"#,
        );
        let snapshot = tracker.update(&video).unwrap();
        assert!((snapshot.progress - 0.5).abs() < f64::EPSILON);
        assert_eq!(snapshot.bytes_done, Some(50));
        assert_eq!(snapshot.bytes_total, Some(100));
    }

    #[test]
    fn single_stream_expected_but_two_arrive() {
        let (snapshots, _) = run("video_merge", 1);
        check_invariants(&snapshots);
    }

    #[test]
    fn more_streams_expected_than_arrive() {
        // Audio alone, with 2 expected streams: ends at 0.5 in the download, 1 in post-processing.
        let (snapshots, _) = run("audio_mp3", 2);
        let download: Vec<_> = snapshots
            .iter()
            .filter(|s| s.phase == ProgressPhase::Download)
            .collect();
        assert!((download.last().unwrap().progress - 0.5).abs() < f64::EPSILON);
        assert!((snapshots.last().unwrap().progress - 1.0).abs() < f64::EPSILON);
    }

    fn describe(s: &Snapshot) -> String {
        format!(
            "{:?} progress={:.3} done={:?} total={:?} speed={:?} eta={:?}",
            s.phase,
            s.progress,
            s.bytes_done,
            s.bytes_total,
            s.speed_bps.map(f64::round),
            s.eta_s
        )
    }

    fn tick(json: &str) -> ProgressLine {
        parse_line(&format!("DVPROG {json}"))
    }

    #[test]
    fn invalid_json_is_other() {
        for line in [
            "DVPROG {not json",
            "DVPROG ",
            "DVPROG 42",
            "DVPROG [1]",
            "DVPP nope",
            "[download] 10%",
            "",
        ] {
            assert_eq!(parse_line(line), ProgressLine::Other, "{line:?}");
        }
    }

    #[test]
    fn final_path_keeps_the_text() {
        assert_eq!(
            parse_line("DVFILE C:\\out\\a b.mp4\r\n"),
            ProgressLine::FinalPath("C:\\out\\a b.mp4".to_owned())
        );
    }

    #[test]
    fn null_fields_and_float_bytes() {
        let ProgressLine::Download(t) = tick(
            r#"{"status":"downloading","downloaded_bytes":1024.0,"total_bytes":null,"total_bytes_estimate":2048.6,"eta":null,"speed":null,"filename":"a"}"#,
        ) else {
            panic!("expected Download");
        };
        assert_eq!(t.downloaded_bytes, Some(1024));
        assert_eq!(t.total_bytes, None);
        assert_eq!(t.total_bytes_estimate, Some(2049));
        assert_eq!(t.eta_s, None);
        assert_eq!(t.speed, None);
    }

    #[test]
    fn estimate_is_used_when_total_is_missing() {
        let mut tracker = ProgressTracker::new(1);
        let line = tick(
            r#"{"status":"downloading","downloaded_bytes":500.0,"total_bytes_estimate":1000.0,"filename":"a"}"#,
        );
        let snap = tracker.update(&line).unwrap();
        assert!((snap.progress - 0.5).abs() < 1e-9);
        assert_eq!(snap.bytes_done, Some(500));
        assert_eq!(snap.bytes_total, Some(1000));
    }

    #[test]
    fn unknown_total_gives_none() {
        let mut tracker = ProgressTracker::new(1);
        let snap = tracker
            .update(&tick(
                r#"{"status":"downloading","downloaded_bytes":500,"filename":"a"}"#,
            ))
            .unwrap();
        assert!(snap.progress.abs() < f64::EPSILON);
        assert_eq!(snap.bytes_total, None);
    }

    #[test]
    fn fragment_index_beyond_count_is_clamped() {
        let mut tracker = ProgressTracker::new(1);
        let snap = tracker
            .update(&tick(
                r#"{"status":"downloading","downloaded_bytes":10,"fragment_index":4,"fragment_count":3,"filename":"a"}"#,
            ))
            .unwrap();
        assert!((snap.progress - 1.0).abs() < f64::EPSILON);
        assert_eq!(snap.bytes_total, None);
    }

    #[test]
    fn estimate_of_fragments_with_known_sizes_is_used() {
        let mut tracker = ProgressTracker::new(1);
        for (index, done, expected) in [(0, 50, 0.05), (4, 450, 0.45), (9, 990, 0.99)] {
            let snap = tracker
                .update(&tick(&format!(
                    r#"{{"status":"downloading","downloaded_bytes":{done},"total_bytes_estimate":1000.0,"fragment_index":{index},"fragment_count":10,"filename":"a"}}"#
                )))
                .unwrap();
            assert!((snap.progress - expected).abs() < 1e-9, "{snap:?}");
        }
    }

    #[test]
    fn huge_sizes_do_not_overflow() {
        let mut tracker = ProgressTracker::new(3);
        for name in ["a", "b", "c"] {
            for status in ["downloading", "finished"] {
                let snap = tracker
                    .update(&tick(&format!(
                        r#"{{"status":"{status}","downloaded_bytes":18446744073709551615,"total_bytes":18446744073709551615,"filename":"{name}"}}"#
                    )))
                    .unwrap();
                assert_eq!(snap.bytes_done, Some(u64::MAX));
                assert_eq!(snap.bytes_total, Some(u64::MAX));
            }
        }
    }

    #[test]
    fn title_repair_does_not_end_the_download() {
        let mut tracker = ProgressTracker::new(1);
        let line = parse_line(r#"DVPP {"status":"started","postprocessor":"MetadataParser"}"#);
        assert!(tracker.update(&line).is_none());
        assert_eq!(tracker.phase(), ProgressPhase::Download);
    }

    #[test]
    fn extra_streams_never_exceed_one() {
        let mut tracker = ProgressTracker::new(1);
        for name in ["a", "b", "c"] {
            let snap = tracker
                .update(&tick(&format!(
                    r#"{{"status":"downloading","downloaded_bytes":50,"total_bytes":100,"filename":"{name}"}}"#
                )))
                .unwrap();
            assert!(snap.progress <= 1.0);
        }
        let snap = tracker
            .update(&tick(
                r#"{"status":"finished","downloaded_bytes":100,"total_bytes":100,"filename":"c"}"#,
            ))
            .unwrap();
        assert!((snap.progress - 1.0).abs() < f64::EPSILON);
        assert_eq!(snap.bytes_done, Some(50 + 50 + 100));
    }

    #[test]
    fn progress_never_decreases_when_total_grows() {
        let mut tracker = ProgressTracker::new(1);
        let a = tracker
            .update(&tick(
                r#"{"status":"downloading","downloaded_bytes":50,"total_bytes_estimate":100,"filename":"a"}"#,
            ))
            .unwrap();
        let b = tracker
            .update(&tick(
                r#"{"status":"downloading","downloaded_bytes":60,"total_bytes_estimate":1000,"filename":"a"}"#,
            ))
            .unwrap();
        assert!(b.progress >= a.progress);
    }

    #[test]
    fn postprocess_switches_phase_once() {
        let mut tracker = ProgressTracker::new(2);
        let pp = parse_line(r#"DVPP {"status":"started","postprocessor":"Merger"}"#);
        assert_eq!(
            pp,
            ProgressLine::Postprocess(PostprocessTick {
                status: "started".to_owned(),
                postprocessor: Some("Merger".to_owned()),
            })
        );
        assert_eq!(tracker.phase(), ProgressPhase::Download);
        let snap = tracker.update(&pp).unwrap();
        assert_eq!(snap.phase, ProgressPhase::Postprocess);
        assert_eq!(tracker.phase(), ProgressPhase::Postprocess);
        assert!((snap.progress - 1.0).abs() < f64::EPSILON);
        assert_eq!(snap.speed_bps, None);
        assert_eq!(snap.eta_s, None);
        assert!(tracker.update(&pp).is_none());
    }

    #[test]
    fn into_event_copies_fields() {
        let snap = Snapshot {
            progress: 0.5,
            bytes_done: Some(1),
            bytes_total: Some(2),
            speed_bps: Some(3.0),
            eta_s: Some(4),
            phase: ProgressPhase::Download,
        };
        let event = snap.into_event(DownloadId("x".to_owned()));
        assert_eq!(event.id, DownloadId("x".to_owned()));
        assert_eq!(event.bytes_total, Some(2));
        assert_eq!(event.eta_s, Some(4));
    }

    #[test]
    fn list_size_is_read_only_for_lists() {
        for (line, expected) in [
            ("DVLIST 0 0", ProgressLine::Other),
            ("DVLIST 3 1", ProgressLine::ListSize(Some(3))),
            ("DVLIST 1 1\r\n", ProgressLine::ListSize(Some(1))),
            ("DVLIST 0 1", ProgressLine::ListSize(None)),
            ("DVLIST", ProgressLine::Other),
            ("DVLIST x", ProgressLine::Other),
        ] {
            assert_eq!(parse_line(line), expected, "{line}");
        }
    }
}
