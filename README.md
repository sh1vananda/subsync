# Subsync

Subsync is a small Windows utility that estimates a single offset for external `.srt` subtitles. It scans a local movie for the first sustained speech, compares it with the first dialogue cue, and stops decoding once it has an estimate. The scan runs offline.

## Run it

Build with `cargo build --release --locked` and open `target\release\subsync.exe`. Put `ffmpeg.exe` beside Subsync, add FFmpeg to your `PATH`, or point the `SUBSYNC_FFMPEG` environment variable at it. The Windows essentials build includes the audio decoder. [FFmpeg Windows builds](https://www.gyan.dev/ffmpeg/builds/)

1. Drop a movie and an SRT into Subsync or use the browse buttons. Subsync also looks for an SRT with the same name beside the movie.
2. Select **Find offset**. The app scans up to five minutes of the first audio track by default. Change **Audio track** for movies with multiple soundtracks.
3. Check the estimated offset against the dialogue. Type an offset or adjust it with the 100 ms buttons. Negative values move subtitles earlier.
4. Select **Save shifted SRT** to write a new file, then load it in VLC with subtitle delay set to zero. Subsync keeps the original file and refuses to overwrite an existing export.

The estimate assumes the first detected speech matches the first dialogue cue. Spoken logos, background voices, and different cuts can throw off the estimate. A single offset cannot correct timing that drifts throughout the movie.

## Apply the delay to a movie already playing in VLC

1. In VLC, open **Tools → Preferences** and select **All** under **Show settings**.
2. Under **Interface → Main interfaces**, enable **Web**. In the **Lua** subsection, set a **Lua HTTP** password. Save and restart VLC.
3. Play or pause a local movie and load its original SRT in VLC. Enter the same password in Subsync. The default port is 8080, and Subsync connects to `127.0.0.1`.
4. Select **Use VLC movie**, choose its SRT if needed, then select **Find offset** and **Apply delay to VLC**. You can apply a fine-tuned value from the offset field as often as needed. VLC applies the value to its currently selected subtitle track for the current movie. [VLC Web interface commands](https://github.com/videolan/vlc-3.0/blob/master/share/lua/http/requests/README.txt)

To start VLC with the Web interface restricted to this machine, pass `--http-host=127.0.0.1` when opening VLC.

## Command line

The release build also produces `subsync-cli.exe`.

```powershell
./target/release/subsync-cli.exe movie.mkv movie.srt
./target/release/subsync-cli.exe movie.mkv movie.srt --offset-only
./target/release/subsync-cli.exe --vlc movie.srt
```

The first command writes `movie.synced.srt` by default. The second prints the signed offset in milliseconds. The VLC command reads the password from `SUBSYNC_VLC_PASSWORD`. Run `subsync-cli.exe --help` for the audio track, scan length, output path, and VLC port options.
