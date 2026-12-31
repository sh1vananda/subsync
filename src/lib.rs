mod audio;
mod subtitles;
pub mod vlc;

use std::path::{Path, PathBuf};

pub use audio::Scan;
pub use subtitles::Subtitles;

pub struct Estimate {
    pub speech_ms: i64,
    pub cue_ms: i64,
    pub cue_text: String,
}

impl Estimate {
    pub fn offset_ms(&self) -> i64 {
        self.speech_ms - self.cue_ms
    }
}

pub fn estimate(media: &Path, subtitles: &Subtitles, scan: Scan) -> anyhow::Result<Estimate> {
    let (cue_ms, cue_text) = subtitles.first_dialogue();
    Ok(Estimate {
        speech_ms: audio::first_speech(media, scan)?,
        cue_ms,
        cue_text,
    })
}

pub fn suggested_output(subtitle: &Path) -> PathBuf {
    let mut name = subtitle.file_stem().unwrap_or_default().to_os_string();
    name.push(".synced.srt");
    subtitle.with_file_name(name)
}
