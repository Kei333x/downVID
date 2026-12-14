//! Wrapper around `ffmpeg`/`ffprobe`: verification and conversions.

pub mod probe;

pub use probe::{
    Expectations, ProbeError, ProbeReport, Problem, StreamInfo, parse_probe, probe, verify,
};
