use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use subsync::{Scan, Subtitles, estimate, suggested_output, vlc};

const HELP: &str = "\
Usage:
  subsync-cli MOVIE SUBTITLES.srt [--offset-only | --output NEW.srt]
  subsync-cli --vlc [SUBTITLES.srt] [--port PORT]

Both modes accept --audio-track N (default 1) and --scan-seconds N (default 300).
The VLC mode uses SUBSYNC_VLC_PASSWORD and defaults to port 8080. Load the SRT
in VLC first. Without a subtitle path it looks for a matching SRT beside the movie.
The export mode defaults to SUBTITLES.synced.srt. Offset-only prints milliseconds.
";

fn main() {
    if let Err(error) = run() {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_none_or(|arg| arg == "--help" || arg == "-h") {
        print!("{HELP}");
        return Ok(());
    }

    let live = args.peek().is_some_and(|arg| arg == "--vlc");
    let mut media = None;
    let mut subtitle = None;
    if live {
        args.next();
        if args
            .peek()
            .is_some_and(|arg| !arg.to_string_lossy().starts_with('-'))
        {
            subtitle = args.next().map(PathBuf::from);
        }
    } else {
        media = Some(PathBuf::from(args.next().context(HELP)?));
        subtitle = Some(PathBuf::from(args.next().context(HELP)?));
    }

    let mut scan = Scan::default();
    let mut offset_only = false;
    let mut output = None;
    let mut port = vlc::DEFAULT_PORT;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--offset-only") if !live => offset_only = true,
            Some("--output") if !live => {
                output = Some(PathBuf::from(
                    args.next().context("Specify an output SRT path.")?,
                ))
            }
            Some("--port") if live => port = number(args.next(), "port")?,
            Some("--audio-track") => scan.audio_track = number(args.next(), "audio track")?,
            Some("--scan-seconds") => scan.seconds = number(args.next(), "scan length")?,
            _ => bail!(
                "Unknown option {}. Run subsync-cli --help.",
                arg.to_string_lossy()
            ),
        }
    }
    ensure!(
        !(offset_only && output.is_some()),
        "Choose --offset-only or --output."
    );

    let player = if live {
        let password = std::env::var("SUBSYNC_VLC_PASSWORD")
            .context("Set SUBSYNC_VLC_PASSWORD to the password from VLC's Lua HTTP preferences.")?;
        Some(vlc::Player::new(port, &password)?)
    } else {
        None
    };
    let media = match &player {
        Some(player) => player.current_movie()?,
        None => media.expect("movie argument"),
    };
    let subtitle = subtitle.unwrap_or_else(|| media.with_extension("srt"));
    let subtitles = Subtitles::load(&subtitle)?;
    let offset = estimate(&media, &subtitles, scan)?.offset_ms();
    if let Some(player) = player {
        player.apply_delay(&media, offset)?;
        println!("Applied {offset:+} ms in VLC.");
    } else if offset_only {
        println!("{offset}");
    } else {
        let output = output.unwrap_or_else(|| suggested_output(&subtitle));
        subtitles.save_shifted(&output, offset)?;
        println!("Saved {} with a {offset:+} ms offset.", output.display());
    }
    Ok(())
}

fn number<T: std::str::FromStr>(value: Option<OsString>, field: &str) -> Result<T> {
    value
        .and_then(|value| value.to_str()?.parse().ok())
        .with_context(|| format!("Enter a valid {field}."))
}
