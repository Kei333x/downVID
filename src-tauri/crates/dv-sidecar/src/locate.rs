//! Locating the sidecar binaries.
//!
//! Search order:
//! 1. `%LOCALAPPDATA%\downVID\bin\<name>.exe` (copies updated by the app);
//! 2. ffmpeg and ffprobe only: `<executable dir>\ffmpeg\<name>.exe` ("shared" build: the DLLs
//!    sit next to the executables, copied as Tauri resources);
//! 3. `<executable dir>\<name>.exe` (`externalBin` binaries: Tauri copies them there, without
//!    the target suffix, both in the bundle and in `tauri dev`).
//!
//! This module only applies a fixed precedence. Comparing versions to decide whether the updated
//! copy is newer is done by the yt-dlp resolution logic in `resolve`.

use std::path::{Path, PathBuf};

/// Subfolder of the executable directory holding ffmpeg, ffprobe and their DLLs (a Tauri resource).
const FFMPEG_DIR: &str = "ffmpeg";

/// A sidecar binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    YtDlp,
    Ffmpeg,
    Ffprobe,
    Deno,
}

impl Tool {
    /// Base name of the binary (for yt-dlp and deno it matches `externalBin` in `tauri.conf.json`).
    pub fn name(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp",
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
            Self::Deno => "deno",
        }
    }

    /// File name on disk (with `.exe` on Windows).
    pub fn file_name(self) -> String {
        format!("{}{}", self.name(), std::env::consts::EXE_SUFFIX)
    }
}

/// Folders to search for sidecars, in order of precedence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchDirs {
    /// Updated copies (`%LOCALAPPDATA%\downVID\bin`).
    pub user_bin: Option<PathBuf>,
    /// Folder of the app executable.
    pub exe_dir: Option<PathBuf>,
    /// `TEMP` of the yt-dlp whose version is read: it unpacks itself there, and leaves the files
    /// behind if it is killed. The app cleans this folder, never the user's `TEMP`.
    pub runtime: Option<PathBuf>,
}

/// Folder of the app's temporary files where yt-dlp unpacks itself.
pub const RUNTIME_DIR: &str = "runtime";

impl SearchDirs {
    /// Real folders: `bin` and `temp\runtime` of `%LOCALAPPDATA%\downVID`, and the current
    /// executable's folder.
    pub fn from_env() -> Self {
        let local = std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("downVID"));
        Self {
            user_bin: local.as_deref().map(|dir| dir.join("bin")),
            runtime: local.map(|dir| dir.join("temp").join(RUNTIME_DIR)),
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        }
    }

    /// First existing path for `tool`, or `None` if the binary is missing.
    pub fn locate(&self, tool: Tool) -> Option<PathBuf> {
        let file = tool.file_name();
        let exe_ffmpeg_dir = self
            .exe_dir
            .as_deref()
            .filter(|_| matches!(tool, Tool::Ffmpeg | Tool::Ffprobe))
            .map(|dir| dir.join(FFMPEG_DIR));
        [
            self.user_bin.as_deref(),
            exe_ffmpeg_dir.as_deref(),
            self.exe_dir.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dv-sidecar-locate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn user_bin_wins_over_exe_dir() {
        let user = temp_dir("user");
        let exe = temp_dir("exe");
        std::fs::write(user.join(Tool::YtDlp.file_name()), b"").unwrap();
        std::fs::write(exe.join(Tool::YtDlp.file_name()), b"").unwrap();
        let dirs = SearchDirs {
            user_bin: Some(user.clone()),
            exe_dir: Some(exe),
            runtime: None,
        };
        assert_eq!(
            dirs.locate(Tool::YtDlp),
            Some(user.join(Tool::YtDlp.file_name()))
        );
    }

    #[test]
    fn falls_back_to_exe_dir() {
        let user = temp_dir("empty-user");
        let exe = temp_dir("exe-only");
        std::fs::write(exe.join(Tool::Deno.file_name()), b"").unwrap();
        let dirs = SearchDirs {
            user_bin: Some(user),
            exe_dir: Some(exe.clone()),
            runtime: None,
        };
        assert_eq!(
            dirs.locate(Tool::Deno),
            Some(exe.join(Tool::Deno.file_name()))
        );
    }

    #[test]
    fn ffmpeg_is_found_in_the_ffmpeg_subdir() {
        let exe = temp_dir("exe-ffmpeg-subdir");
        std::fs::create_dir_all(exe.join("ffmpeg")).unwrap();
        for tool in [Tool::Ffmpeg, Tool::Ffprobe] {
            std::fs::write(exe.join("ffmpeg").join(tool.file_name()), b"").unwrap();
        }
        let dirs = SearchDirs {
            user_bin: None,
            exe_dir: Some(exe.clone()),
            runtime: None,
        };
        assert_eq!(
            dirs.locate(Tool::Ffmpeg),
            Some(exe.join("ffmpeg").join(Tool::Ffmpeg.file_name()))
        );
        assert_eq!(
            dirs.locate(Tool::Ffprobe),
            Some(exe.join("ffmpeg").join(Tool::Ffprobe.file_name()))
        );
    }

    #[test]
    fn ffmpeg_precedence_is_user_bin_then_subdir_then_exe_dir() {
        let user = temp_dir("prec-user");
        let exe = temp_dir("prec-exe");
        std::fs::create_dir_all(exe.join("ffmpeg")).unwrap();
        let name = Tool::Ffmpeg.file_name();
        std::fs::write(exe.join(&name), b"").unwrap();
        let dirs = SearchDirs {
            user_bin: Some(user.clone()),
            exe_dir: Some(exe.clone()),
            runtime: None,
        };
        assert_eq!(dirs.locate(Tool::Ffmpeg), Some(exe.join(&name)));
        std::fs::write(exe.join("ffmpeg").join(&name), b"").unwrap();
        assert_eq!(
            dirs.locate(Tool::Ffmpeg),
            Some(exe.join("ffmpeg").join(&name))
        );
        std::fs::write(user.join(&name), b"").unwrap();
        assert_eq!(dirs.locate(Tool::Ffmpeg), Some(user.join(&name)));
    }

    #[test]
    fn ffmpeg_subdir_does_not_apply_to_other_tools() {
        let exe = temp_dir("subdir-other");
        std::fs::create_dir_all(exe.join("ffmpeg")).unwrap();
        std::fs::write(exe.join("ffmpeg").join(Tool::Deno.file_name()), b"").unwrap();
        let dirs = SearchDirs {
            user_bin: None,
            exe_dir: Some(exe),
            runtime: None,
        };
        assert_eq!(dirs.locate(Tool::Deno), None);
    }

    #[test]
    fn missing_binary_is_none() {
        let dirs = SearchDirs {
            user_bin: None,
            exe_dir: Some(temp_dir("none")),
            runtime: None,
        };
        assert_eq!(dirs.locate(Tool::Ffmpeg), None);
    }

    #[test]
    fn a_directory_with_the_binary_name_is_ignored() {
        let exe = temp_dir("dir-named");
        std::fs::create_dir_all(exe.join(Tool::Ffprobe.file_name())).unwrap();
        let dirs = SearchDirs {
            user_bin: None,
            exe_dir: Some(exe),
            runtime: None,
        };
        assert_eq!(dirs.locate(Tool::Ffprobe), None);
    }
}
