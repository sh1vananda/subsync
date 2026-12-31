use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use encoding_rs::{UTF_16BE, UTF_16LE, WINDOWS_1252};

const MAX_TIME: i64 = 359_999_999_999; // 99999:59:59,999

pub struct Subtitles {
    cues: Vec<Cue>,
    first: usize,
    dialogue: String,
}

struct Cue {
    start: i64,
    end: i64,
    settings: String,
    text: String,
}

impl Subtitles {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes =
            fs::read(path).with_context(|| format!("Could not read {}.", path.display()))?;
        let (text, invalid) = if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
            UTF_16LE.decode_without_bom_handling(bytes)
        } else if let Some(bytes) = bytes.strip_prefix(&[0xfe, 0xff]) {
            UTF_16BE.decode_without_bom_handling(bytes)
        } else {
            let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
            match std::str::from_utf8(bytes) {
                Ok(text) => (text.into(), false),
                Err(_) => WINDOWS_1252.decode_without_bom_handling(bytes),
            }
        };
        ensure!(!invalid, "The SRT text encoding is invalid.");
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self> {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines: Vec<_> = normalized.lines().collect();
        let mut cues = Vec::new();
        for lines in lines
            .split(|line| line.trim().is_empty())
            .filter(|lines| !lines.is_empty())
        {
            let lines = if lines[0].trim().bytes().all(|byte| byte.is_ascii_digit()) {
                &lines[1..]
            } else {
                lines
            };
            let cue_number = cues.len() + 1;
            let timestamp_error = || format!("Invalid timing line in SRT cue {cue_number}.");
            let (start, end) = lines
                .first()
                .and_then(|line| line.split_once("-->"))
                .with_context(timestamp_error)?;
            let end = end.trim_start();
            let (end, settings) = end.split_at(end.find(char::is_whitespace).unwrap_or(end.len()));
            let start = parse_time(start.trim()).with_context(timestamp_error)?;
            let end = parse_time(end).with_context(timestamp_error)?;
            ensure!(end >= start, "SRT cue {cue_number} ends before it starts.");
            cues.push(Cue {
                start,
                end,
                settings: settings.to_owned(),
                text: lines[1..].join("\r\n"),
            });
        }
        let (first, dialogue) = cues
            .iter()
            .enumerate()
            .filter_map(|(index, cue)| dialogue_text(&cue.text).map(|line| (index, line)))
            .min_by_key(|(index, _)| cues[*index].start)
            .context("The SRT has no dialogue cues with text.")?;
        Ok(Self {
            cues,
            first,
            dialogue,
        })
    }

    pub fn first_dialogue(&self) -> (i64, String) {
        (self.cues[self.first].start, self.dialogue.clone())
    }

    pub fn save_shifted(&self, path: &Path, offset_ms: i64) -> Result<()> {
        let text = self.shifted(offset_ms)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| {
                format!(
                    "Could not create {}. Choose a new filename if it already exists.",
                    path.display()
                )
            })?;
        let result = file.write_all(text.as_bytes());
        drop(file);
        if let Err(error) = result {
            let _ = fs::remove_file(path);
            return Err(error).with_context(|| format!("Could not save {}.", path.display()));
        }
        Ok(())
    }

    fn shifted(&self, offset_ms: i64) -> Result<String> {
        let mut text = String::from('\u{feff}');
        let mut index = 0;
        for cue in &self.cues {
            let end = cue.end.saturating_add(offset_ms);
            if end <= 0 {
                continue;
            }
            ensure!(
                end <= MAX_TIME,
                "The offset would exceed the supported SRT timestamp range."
            );
            let start = cue.start.saturating_add(offset_ms).max(0);
            index += 1;
            write!(
                text,
                "{index}\r\n{} --> {}{}\r\n{}\r\n\r\n",
                timecode(start),
                timecode(end),
                cue.settings,
                cue.text
            )?;
        }
        ensure!(
            index > 0,
            "This offset moves every subtitle before the movie starts."
        );
        Ok(text)
    }
}

fn dialogue_text(text: &str) -> Option<String> {
    for line in text.lines() {
        let mut visible = String::new();
        let mut in_tag = false;
        for ch in line.chars() {
            match ch {
                '<' => in_tag = true,
                '>' if in_tag => in_tag = false,
                _ if !in_tag => visible.push(ch),
                _ => {}
            }
        }
        let line = visible
            .trim()
            .trim_start_matches(['-', '–', '—'])
            .trim_start();
        if !line.chars().any(char::is_alphanumeric)
            || line.starts_with('♪')
            || (line.starts_with('[') && line.ends_with(']'))
            || (line.starts_with('(') && line.ends_with(')'))
        {
            continue;
        }
        return Some(line.to_owned());
    }
    None
}

fn parse_time(value: &str) -> Option<i64> {
    let (clock, ms) = value.split_once([',', '.'])?;
    let (hours, rest) = clock.split_once(':')?;
    let (minutes, seconds) = rest.split_once(':')?;
    if !(2..=5).contains(&hours.len())
        || minutes.len() != 2
        || seconds.len() != 2
        || ms.len() != 3
        || ![hours, minutes, seconds, ms]
            .iter()
            .all(|field| field.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let (hours, minutes, seconds, ms) = (
        hours.parse::<i64>().ok()?,
        minutes.parse::<i64>().ok()?,
        seconds.parse::<i64>().ok()?,
        ms.parse::<i64>().ok()?,
    );
    (minutes < 60 && seconds < 60).then_some(((hours * 60 + minutes) * 60 + seconds) * 1000 + ms)
}

fn timecode(ms: i64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_on_dialogue_and_keeps_styling_and_coordinates() {
        let srt = Subtitles::parse("1\r\n00:00:00,100 --> 00:00:00,400\r\n[Music]\r\n\r\n2\r\n00:00:00.900 --> 00:00:02.000 X1:10\r\n<i>Hello.</i>\r\nSecond line.").unwrap();
        assert_eq!(srt.first_dialogue(), (900, "Hello.".to_owned()));
        assert_eq!(
            srt.shifted(-1000).unwrap(),
            "\u{feff}1\r\n00:00:00,000 --> 00:00:01,000 X1:10\r\n<i>Hello.</i>\r\nSecond line.\r\n\r\n"
        );
    }

    #[test]
    fn rejects_invalid_timestamps_and_offsets_that_remove_every_cue() {
        assert!(Subtitles::parse("1\n00:01:60,000 --> 00:01:59,500\nHi").is_err());
        let srt = Subtitles::parse("00:00:01,000 --> 00:00:02,000\nHi").unwrap();
        assert!(srt.shifted(-2000).is_err());
        assert!(srt.shifted(i64::MAX).is_err());
    }
}
