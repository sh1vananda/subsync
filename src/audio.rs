use std::env;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use earshot::Detector;

const FRAME_SAMPLES: usize = 256;
const FRAME_MS: i64 = 16;
const WINDOW: usize = 16;
const MIN_SPEECH_FRAMES: u32 = 11;

#[derive(Clone, Copy)]
pub struct Scan {
    pub audio_track: u32,
    pub seconds: u32,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            audio_track: 1,
            seconds: 300,
        }
    }
}

pub fn first_speech(media: &Path, scan: Scan) -> Result<i64> {
    ensure!(scan.audio_track > 0, "Audio track numbers start at 1.");
    ensure!(scan.seconds > 0, "The scan length must be positive.");
    let media = std::path::absolute(media).context("Could not resolve the movie path.")?;
    ensure!(media.is_file(), "Movie file not found: {}", media.display());

    let track = format!("0:a:{}", scan.audio_track - 1);
    let mut command = Command::new(ffmpeg());
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-copyts",
            "-start_at_zero",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(&media)
        .args(["-map", &track, "-t", &scan.seconds.to_string()])
        .args([
            "-af",
            "aresample=16000:async=1:first_pts=0",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    let mut child = command.spawn().with_context(|| {
        "Could not start FFmpeg. Put ffmpeg.exe beside Subsync, add FFmpeg to PATH, or set SUBSYNC_FFMPEG."
    })?;
    let stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let errors = std::thread::spawn(move || {
        let mut first = Vec::new();
        let _ = stderr.by_ref().take(4096).read_to_end(&mut first);
        let _ = io::copy(&mut stderr, &mut io::sink());
        first
    });

    let speech = detect(BufReader::new(stdout));
    if !matches!(speech, Ok(None)) {
        let _ = child.kill();
    }
    let status = child.wait();
    let errors = errors.join().unwrap_or_default();
    if let Some(ms) = speech.context("Could not read decoded audio from FFmpeg.")? {
        return Ok(ms);
    }
    let status = status.context("Could not wait for FFmpeg.")?;
    if !status.success() {
        let message = String::from_utf8_lossy(&errors);
        let detail = message.lines().next().unwrap_or("No details available.");
        bail!(
            "FFmpeg could not decode audio track {}. {detail}",
            scan.audio_track
        );
    }
    bail!(
        "No sustained speech found in the first {} seconds on audio track {}.",
        scan.seconds,
        scan.audio_track
    )
}

fn ffmpeg() -> PathBuf {
    if let Some(path) = env::var_os("SUBSYNC_FFMPEG").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    let filename = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Ok(exe) = env::current_exe() {
        let neighbor = exe.with_file_name(filename);
        if neighbor.is_file() {
            return neighbor;
        }
    }
    PathBuf::from(filename)
}

fn detect(mut pcm: impl Read) -> io::Result<Option<i64>> {
    let mut detector = Detector::default();
    let mut bytes = [0; FRAME_SAMPLES * 2];
    let mut samples = [0; FRAME_SAMPLES];
    let mut speech = 0_u16;

    for frame in 0_i64.. {
        match pcm.read_exact(&mut bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error),
        }
        for (sample, bytes) in samples.iter_mut().zip(bytes.chunks_exact(2)) {
            *sample = i16::from_le_bytes([bytes[0], bytes[1]]);
        }
        speech = (speech << 1) | u16::from(detector.predict_i16(&samples) >= 0.5);
        if speech.count_ones() >= MIN_SPEECH_FRAMES {
            let earliest = (WINDOW as u32 - 1 - speech.leading_zeros()) as i64;
            return Ok(Some((frame - earliest) * FRAME_MS));
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_and_a_short_final_frame_have_no_onset() {
        let pcm = vec![0; FRAME_SAMPLES * 2 * 64 + 1];
        assert_eq!(detect(&pcm[..]).unwrap(), None);
    }
}
