//! Splitting process output into lines.
//!
//! Recognised terminators: `\n`, `\r\n` and a lone `\r` (ffmpeg updates progress with a `\r`
//! without `\n`). Bytes that are not valid UTF-8 are replaced with U+FFFD.

use super::MAX_LINE_BYTES;

/// Accumulates bytes and returns complete lines, without terminators. A line longer than
/// `max_line_bytes` is split into several pieces, so memory stays bounded even if the process
/// never writes a terminator. The cut happens on bytes: a multibyte character straddling the
/// cut becomes U+FFFD (pathological case).
#[derive(Debug)]
pub(super) struct LineSplitter {
    max_line_bytes: usize,
    pending: Vec<u8>,
    /// True if the last byte seen was a `\r`: an immediately following `\n` belongs to the
    /// same `\r\n` terminator and does not produce an empty line.
    skip_next_lf: bool,
}

impl Default for LineSplitter {
    fn default() -> Self {
        Self::new(MAX_LINE_BYTES)
    }
}

impl LineSplitter {
    /// New splitter with the given cap (at least 1 byte).
    pub(super) fn new(max_line_bytes: usize) -> Self {
        Self {
            max_line_bytes: max_line_bytes.max(1),
            pending: Vec::new(),
            skip_next_lf: false,
        }
    }

    /// Adds `bytes` and appends the completed lines to `out`.
    pub(super) fn push(&mut self, bytes: &[u8], out: &mut Vec<String>) {
        for &byte in bytes {
            if self.skip_next_lf {
                self.skip_next_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            match byte {
                b'\n' => out.push(self.take_line()),
                b'\r' => {
                    out.push(self.take_line());
                    self.skip_next_lf = true;
                }
                other => {
                    if self.pending.len() >= self.max_line_bytes {
                        out.push(self.take_line());
                    }
                    self.pending.push(other);
                }
            }
        }
    }

    /// Returns the final line without a terminator, if any (at end of stream).
    pub(super) fn finish(&mut self) -> Option<String> {
        self.skip_next_lf = false;
        if self.pending.is_empty() {
            None
        } else {
            Some(self.take_line())
        }
    }

    fn take_line(&mut self) -> String {
        let line = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        line
    }
}

#[cfg(test)]
mod tests {
    use super::LineSplitter;

    fn split_all(chunks: &[&[u8]]) -> Vec<String> {
        let mut splitter = LineSplitter::default();
        let mut out = Vec::new();
        for chunk in chunks {
            splitter.push(chunk, &mut out);
        }
        out.extend(splitter.finish());
        out
    }

    #[test]
    fn lf_and_crlf() {
        assert_eq!(split_all(&[b"a\nb\r\nc\n"]), ["a", "b", "c"]);
    }

    #[test]
    fn lone_cr_is_line_end() {
        assert_eq!(
            split_all(&[b"frame=1\rframe=2\rdone\n"]),
            ["frame=1", "frame=2", "done"]
        );
    }

    #[test]
    fn crlf_split_across_chunks_does_not_produce_empty_line() {
        assert_eq!(split_all(&[b"a\r", b"\nb\n"]), ["a", "b"]);
    }

    #[test]
    fn cr_then_cr_produces_empty_line() {
        assert_eq!(split_all(&[b"a\r\rb\n"]), ["a", "", "b"]);
    }

    #[test]
    fn empty_lines_with_lf_are_preserved() {
        assert_eq!(split_all(&[b"a\n\nb\n"]), ["a", "", "b"]);
    }

    #[test]
    fn trailing_text_without_terminator_is_emitted_at_finish() {
        assert_eq!(split_all(&[b"a\nlast"]), ["a", "last"]);
    }

    #[test]
    fn line_split_across_chunks() {
        assert_eq!(
            split_all(&[b"hel", b"lo\nwo", b"rld\n"]),
            ["hello", "world"]
        );
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        assert_eq!(split_all(&[b"\xff\xfeok\n"]), ["\u{FFFD}\u{FFFD}ok"]);
    }

    #[test]
    fn multibyte_char_split_across_chunks_is_decoded() {
        // "é" = C3 A9
        assert_eq!(split_all(&[b"caf\xc3", b"\xa9\n"]), ["café"]);
    }

    fn split_capped(max: usize, chunks: &[&[u8]]) -> Vec<String> {
        let mut splitter = LineSplitter::new(max);
        let mut out = Vec::new();
        for chunk in chunks {
            splitter.push(chunk, &mut out);
        }
        out.extend(splitter.finish());
        out
    }

    #[test]
    fn long_line_is_split_at_the_cap() {
        assert_eq!(
            split_capped(
                4,
                &[b"abcdefghij
"]
            ),
            ["abcd", "efgh", "ij"]
        );
    }

    #[test]
    fn line_of_exactly_the_cap_is_not_split() {
        assert_eq!(
            split_capped(
                4,
                &[b"abcd
ef
"]
            ),
            ["abcd", "ef"]
        );
    }

    #[test]
    fn cap_applies_across_chunks_and_without_terminator() {
        assert_eq!(
            split_capped(3, &[b"ab", b"cde", b"fg"]),
            ["abc", "def", "g"]
        );
    }

    #[test]
    fn pending_memory_stays_bounded() {
        let mut splitter = LineSplitter::new(16);
        let mut out = Vec::new();
        for _ in 0..1000 {
            splitter.push(&[b'x'; 100], &mut out);
            assert!(splitter.pending.len() <= 16);
            out.clear();
        }
    }

    #[test]
    fn finish_on_empty_returns_none() {
        let mut splitter = LineSplitter::default();
        assert_eq!(splitter.finish(), None);
        let mut out = Vec::new();
        splitter.push(b"x\n", &mut out);
        assert_eq!(splitter.finish(), None);
    }
}
