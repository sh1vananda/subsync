use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use anyhow::{Context, Result, bail, ensure};
use subsync::{Estimate, Scan, Subtitles, estimate, suggested_output, vlc};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

const WIDTH: i32 = 674;
const HEIGHT: i32 = 554;
const CARDS: [(i32, i32, i32, i32); 3] =
    [(24, 86, 626, 152), (24, 250, 626, 127), (24, 389, 626, 111)];
const BG: COLORREF = 0x00f5f1ed;
const INK: COLORREF = 0x00302519;
const MUTED: COLORREF = 0x0067574a;
const ACCENT: COLORREF = 0x00763a15;
const TIMER: usize = 1;
const SS_NOPREFIX: u32 = 0x80;

const BROWSE_MOVIE: usize = 101;
const BROWSE_SUBS: usize = 102;
const FIND: usize = 103;
const EARLIER: usize = 104;
const LATER: usize = 105;
const SAVE: usize = 106;
const USE_VLC: usize = 107;
const APPLY: usize = 108;
const HELP: usize = 109;
const TOP_LABEL: usize = 201;
const SECTION_LABEL: usize = 202;
const HINT_LABEL: usize = 203;
const STATUS_LABEL: usize = 204;

type Job = Receiver<Result<Finished>>;

enum Finished {
    Estimate(Estimate),
    VlcMovie(PathBuf),
    Save(PathBuf),
    Apply(i64),
}

struct App {
    window: HWND,
    movie: HWND,
    subs: HWND,
    track: HWND,
    offset: HWND,
    report: HWND,
    port: HWND,
    password: HWND,
    status: HWND,
    dpi: i32,
    fonts: [HFONT; 3],
    background: HBRUSH,
    job: RefCell<Option<Job>>,
}

pub fn run() {
    unsafe {
        SetProcessDPIAware();
        let instance = GetModuleHandleW(null());
        let class = w!("SubsyncMainWindow");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&window_class) == 0 {
            startup_error();
            return;
        }

        let screen = GetDC(null_mut());
        let dpi = GetDeviceCaps(screen, LOGPIXELSX as i32).max(96);
        ReleaseDC(null_mut(), screen);
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut bounds = rect(dpi, 0, 0, WIDTH, HEIGHT);
        AdjustWindowRectEx(&mut bounds, style, 0, 0);
        let window = CreateWindowExW(
            0,
            class,
            w!("Subsync"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            null_mut(),
            null_mut(),
            instance,
            (&dpi as *const i32).cast(),
        );
        if window.is_null() {
            startup_error();
            return;
        }
        DragAcceptFiles(window, 1);
        ShowWindow(window, SW_SHOW);

        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(window, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

fn startup_error() {
    unsafe {
        MessageBoxW(
            null_mut(),
            w!("Could not create the Subsync window."),
            w!("Subsync"),
            MB_OK | MB_ICONERROR,
        );
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_CREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            let dpi = *(create.lpCreateParams as *const i32);
            let app = Box::new(App::new(window, create.hInstance, dpi));
            SetWindowLongPtrW(window, GWLP_USERDATA, Box::into_raw(app) as isize);
            return 0;
        }
        let pointer = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut App;
        if message == WM_NCDESTROY && !pointer.is_null() {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            drop(Box::from_raw(pointer));
            return DefWindowProcW(window, message, wparam, lparam);
        }
        if let Some(app) = pointer.as_ref() {
            match message {
                DM_GETDEFID => return ((DC_HASDEFID as usize) << 16 | FIND) as LRESULT,
                WM_COMMAND if wparam >> 16 == BN_CLICKED as usize => {
                    if let Err(error) = app.action(wparam & 0xffff) {
                        app.show_status(&format!("{error:#}"));
                    }
                    return 0;
                }
                WM_TIMER if wparam == TIMER => {
                    app.poll();
                    return 0;
                }
                WM_DROPFILES => {
                    app.dropped(wparam as HDROP);
                    return 0;
                }
                WM_PAINT => {
                    app.paint();
                    return 0;
                }
                WM_ERASEBKGND => return 1,
                WM_CTLCOLORSTATIC => {
                    let control = lparam as HWND;
                    let dc = wparam as HDC;
                    let id = GetDlgCtrlID(control) as usize;
                    let (text, bg, brush) = match id {
                        TOP_LABEL | STATUS_LABEL => (INK, BG, app.background),
                        SECTION_LABEL => (ACCENT, 0x00ffffff, GetStockObject(WHITE_BRUSH)),
                        HINT_LABEL => (MUTED, 0x00ffffff, GetStockObject(WHITE_BRUSH)),
                        _ => (INK, 0x00ffffff, GetStockObject(WHITE_BRUSH)),
                    };
                    SetTextColor(dc, text);
                    SetBkColor(dc, bg);
                    return brush as isize;
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

impl App {
    fn new(window: HWND, instance: HINSTANCE, dpi: i32) -> Self {
        let fonts = [font(dpi, 15, 400), font(dpi, 36, 700), font(dpi, 16, 600)];
        let make = |class, text: &str, extra, style, id, (x, y, width, height), font| unsafe {
            let text = wide(text);
            let handle = CreateWindowExW(
                extra,
                class,
                text.as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                px(dpi, x),
                px(dpi, y),
                px(dpi, width),
                px(dpi, height),
                window,
                id as HMENU,
                instance,
                null(),
            );
            SendMessageW(handle, WM_SETFONT, font as WPARAM, 1);
            handle
        };
        let static_text = |text, id, bounds, face| {
            make(w!("STATIC"), text, 0, SS_NOPREFIX, id, bounds, fonts[face])
        };
        let edit = |text, style, bounds| {
            make(
                w!("EDIT"),
                text,
                WS_EX_CLIENTEDGE,
                WS_TABSTOP | (ES_AUTOHSCROLL | style) as u32,
                0,
                bounds,
                fonts[0],
            )
        };
        let button = |text, id, bounds, primary| {
            make(
                w!("BUTTON"),
                text,
                0,
                WS_TABSTOP
                    | if primary {
                        BS_DEFPUSHBUTTON as u32
                    } else {
                        BS_PUSHBUTTON as u32
                    },
                id,
                bounds,
                fonts[0],
            )
        };

        static_text("Subsync", TOP_LABEL, (24, 13, 350, 45), 1);
        static_text("Subtitle timing for VLC", TOP_LABEL, (26, 58, 350, 21), 0);

        static_text("Files", SECTION_LABEL, (40, 96, 160, 21), 2);
        static_text("Movie", 0, (40, 127, 74, 22), 0);
        let movie = edit("", ES_READONLY, (116, 122, 410, 27));
        button("Browse…", BROWSE_MOVIE, (536, 121, 96, 29), false);
        static_text("Subtitles", 0, (40, 162, 74, 22), 0);
        let subs = edit("", ES_READONLY, (116, 157, 410, 27));
        button("Browse SRT…", BROWSE_SUBS, (536, 156, 96, 29), false);
        static_text("Audio track", 0, (40, 198, 74, 22), 0);
        let track = edit("1", ES_NUMBER, (116, 193, 59, 27));
        button("Use VLC movie", USE_VLC, (359, 191, 126, 31), false);
        button("Find offset", FIND, (495, 191, 137, 31), true);

        static_text("Subtitle offset", SECTION_LABEL, (40, 260, 160, 21), 2);
        let report = static_text(
            "Find an offset automatically or enter one in milliseconds.",
            HINT_LABEL,
            (40, 286, 592, 35),
            0,
        );
        static_text("Offset (ms)", 0, (40, 328, 77, 22), 0);
        let offset = edit("0", 0, (116, 324, 104, 27));
        button("−100 ms", EARLIER, (230, 322, 84, 31), false);
        button("+100 ms", LATER, (322, 322, 84, 31), false);
        button("Save shifted SRT…", SAVE, (495, 322, 137, 31), false);
        static_text(
            "Negative shows subtitles earlier. Positive shows them later.",
            HINT_LABEL,
            (40, 354, 590, 19),
            0,
        );

        static_text("VLC playback", SECTION_LABEL, (40, 398, 160, 21), 2);
        button("VLC setup", HELP, (536, 396, 96, 26), false);
        static_text("Web password", 0, (40, 438, 111, 22), 0);
        let initial_password = std::env::var("SUBSYNC_VLC_PASSWORD").unwrap_or_default();
        let initial_port = vlc::DEFAULT_PORT.to_string();
        let password = edit(&initial_password, ES_PASSWORD, (149, 432, 188, 27));
        static_text("Port", 0, (353, 438, 40, 22), 0);
        let port = edit(&initial_port, ES_NUMBER, (393, 432, 79, 27));
        button("Apply delay to VLC", APPLY, (495, 430, 137, 31), false);
        static_text(
            "Load this SRT in VLC before applying the delay.",
            HINT_LABEL,
            (40, 469, 590, 21),
            0,
        );

        let status = static_text(
            "Choose a movie and an SRT file, or drop both here.",
            STATUS_LABEL,
            (26, 510, 620, 40),
            0,
        );
        Self {
            window,
            movie,
            subs,
            track,
            offset,
            report,
            port,
            password,
            status,
            dpi,
            fonts,
            background: unsafe { CreateSolidBrush(BG) },
            job: RefCell::new(None),
        }
    }

    fn action(&self, id: usize) -> Result<()> {
        if self.job.borrow().is_some() {
            return Ok(());
        }
        match id {
            BROWSE_MOVIE => {
                if let Some(movie) = choose_file(self.window, MovieDialog::OpenMovie)? {
                    self.select_movie(&movie);
                }
            }
            BROWSE_SUBS => {
                if let Some(subs) = choose_file(self.window, MovieDialog::OpenSrt)? {
                    self.select_subtitles(&subs);
                }
            }
            FIND => {
                let movie = path_from(self.movie, "Choose a movie first.")?;
                let subtitle = path_from(self.subs, "Choose its SRT subtitle file first.")?;
                let track = get_text(self.track)
                    .to_string_lossy()
                    .trim()
                    .parse()
                    .context("Enter an audio track number starting at 1.")?;
                self.work("Listening for the first sustained speech…", move || {
                    let subtitles = Subtitles::load(&subtitle)?;
                    let scan = Scan {
                        audio_track: track,
                        ..Scan::default()
                    };
                    Ok(Finished::Estimate(estimate(&movie, &subtitles, scan)?))
                })?;
            }
            EARLIER | LATER => {
                let step = if id == EARLIER { -100 } else { 100 };
                let offset = self.offset()?.saturating_add(step);
                set_text(self.offset, offset.to_string());
                self.show_status(&format!("Offset set to {offset:+} ms."));
            }
            SAVE => {
                let subtitle = path_from(self.subs, "Choose the SRT subtitle file first.")?;
                let offset = self.offset()?;
                if let Some(output) = choose_file(
                    self.window,
                    MovieDialog::SaveSrt(suggested_output(&subtitle)),
                )? {
                    self.work("Saving the shifted SRT…", move || {
                        Subtitles::load(&subtitle)?.save_shifted(&output, offset)?;
                        Ok(Finished::Save(output))
                    })?;
                }
            }
            USE_VLC => {
                let player = self.player()?;
                self.work("Reading the movie playing in VLC…", move || {
                    Ok(Finished::VlcMovie(player.current_movie()?))
                })?;
            }
            APPLY => {
                let movie = path_from(self.movie, "Choose a movie first.")?;
                let offset = self.offset()?;
                let player = self.player()?;
                self.work("Applying the delay to VLC…", move || {
                    player.apply_delay(&movie, offset)?;
                    Ok(Finished::Apply(offset))
                })?;
            }
            HELP => unsafe {
                MessageBoxW(
                    self.window,
                    w!(
                        "In VLC, open Tools > Preferences and choose All under Show settings.\n\nUnder Interface > Main interfaces, enable Web. Open the Lua subsection and set a password under Lua HTTP. Save and restart VLC.\n\nPlay your movie and load the original SRT in VLC. Enter the same password in Subsync, then use Find offset and Apply delay to VLC. The default Web port is 8080."
                    ),
                    w!("Connect Subsync to VLC"),
                    MB_OK | MB_ICONINFORMATION,
                );
            },
            _ => {}
        }
        Ok(())
    }

    fn player(&self) -> Result<vlc::Player> {
        let port = get_text(self.port)
            .to_string_lossy()
            .trim()
            .parse()
            .context("Enter a VLC port between 1 and 65535.")?;
        vlc::Player::new(port, &get_text(self.password).to_string_lossy())
    }

    fn offset(&self) -> Result<i64> {
        get_text(self.offset)
            .to_string_lossy()
            .trim()
            .parse()
            .context("Enter a whole number for the offset in milliseconds.")
    }

    fn work(
        &self,
        status: &str,
        task: impl FnOnce() -> Result<Finished> + Send + 'static,
    ) -> Result<()> {
        ensure!(
            unsafe { SetTimer(self.window, TIMER, 40, None) } != 0,
            "Could not start the background task."
        );
        let (send, receive) = mpsc::channel();
        *self.job.borrow_mut() = Some(receive);
        self.show_status(status);
        self.enable_actions(false);
        std::thread::spawn(move || {
            let _ = send.send(task());
        });
        Ok(())
    }

    fn poll(&self) {
        let result = self.job.borrow().as_ref().map(Receiver::try_recv);
        let result = match result {
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Disconnected)) => {
                Err(anyhow::anyhow!("The background task ended unexpectedly."))
            }
            _ => return,
        };
        unsafe {
            KillTimer(self.window, TIMER);
        }
        self.job.borrow_mut().take();
        self.enable_actions(true);
        match result {
            Ok(Finished::Estimate(estimate)) => {
                let offset = estimate.offset_ms();
                set_text(self.offset, offset.to_string());
                let cue: String = estimate.cue_text.chars().take(90).collect();
                set_text(
                    self.report,
                    format!(
                        "Speech at {:.3} s  •  First SRT cue at {:.3} s\r\n{cue}",
                        estimate.speech_ms as f64 / 1000.0,
                        estimate.cue_ms as f64 / 1000.0
                    ),
                );
                self.show_status(&format!(
                    "Estimated offset {offset:+} ms. Check it against the dialogue in VLC."
                ));
            }
            Ok(Finished::VlcMovie(movie)) => self.select_movie(&movie),
            Ok(Finished::Save(path)) => self.show_status(&format!(
                "Saved {}. Load it in VLC with the delay set to 0.",
                path.display()
            )),
            Ok(Finished::Apply(offset)) => {
                self.show_status(&format!("Applied {offset:+} ms to subtitles in VLC."))
            }
            Err(error) => self.show_status(&format!("{error:#}")),
        }
    }

    fn enable_actions(&self, enabled: bool) {
        for id in BROWSE_MOVIE..=HELP {
            unsafe {
                EnableWindow(GetDlgItem(self.window, id as i32), i32::from(enabled));
            }
        }
        for edit in [self.track, self.offset, self.port, self.password] {
            unsafe {
                EnableWindow(edit, i32::from(enabled));
            }
        }
    }

    fn select_movie(&self, movie: &Path) {
        let previous = PathBuf::from(get_text(self.movie));
        let subtitle = PathBuf::from(get_text(self.subs));
        if movie != previous {
            set_text(self.movie, movie.as_os_str());
            let same_name = movie.with_extension("srt");
            if subtitle.as_os_str().is_empty() || subtitle == previous.with_extension("srt") {
                set_text(
                    self.subs,
                    if same_name.is_file() {
                        same_name.as_os_str()
                    } else {
                        OsStr::new("")
                    },
                );
            }
            self.reset_offset();
        }
        self.show_status(if get_text(self.subs).is_empty() {
            "Movie selected. Choose its SRT subtitle file."
        } else {
            "Ready to find an offset."
        });
    }

    fn select_subtitles(&self, subtitles: &Path) {
        if subtitles != Path::new(&get_text(self.subs)) {
            set_text(self.subs, subtitles.as_os_str());
            self.reset_offset();
        }
        self.show_status(if get_text(self.movie).is_empty() {
            "Subtitles selected. Choose a movie or use the one playing in VLC."
        } else {
            "Ready to find an offset."
        });
    }

    fn reset_offset(&self) {
        set_text(self.offset, "0");
        set_text(
            self.report,
            "Find an offset automatically or enter one in milliseconds.",
        );
    }

    fn show_status(&self, status: &str) {
        set_text(self.status, status);
    }

    fn dropped(&self, drop: HDROP) {
        let mut movie = None;
        let mut subtitles = None;
        unsafe {
            if self.job.borrow().is_none() {
                for index in 0..DragQueryFileW(drop, u32::MAX, null_mut(), 0) {
                    let length = DragQueryFileW(drop, index, null_mut(), 0);
                    let mut file = vec![0; length as usize + 1];
                    DragQueryFileW(drop, index, file.as_mut_ptr(), length + 1);
                    let path = PathBuf::from(OsString::from_wide(&file[..length as usize]));
                    if path.is_file() {
                        let srt = path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"));
                        if srt {
                            subtitles.get_or_insert(path);
                        } else {
                            movie.get_or_insert(path);
                        }
                    }
                }
            }
            DragFinish(drop);
        }
        if let Some(movie) = movie {
            self.select_movie(&movie);
        }
        if let Some(subtitles) = subtitles {
            self.select_subtitles(&subtitles);
        }
    }

    fn paint(&self) {
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(self.window, &mut paint);
            FillRect(dc, &paint.rcPaint, self.background);
            let white = GetStockObject(WHITE_BRUSH);
            for (x, y, width, height) in CARDS {
                FillRect(dc, &rect(self.dpi, x, y, width, height), white);
            }
            EndPaint(self.window, &paint);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            for font in self.fonts {
                DeleteObject(font);
            }
            DeleteObject(self.background);
        }
    }
}

enum MovieDialog {
    OpenMovie,
    OpenSrt,
    SaveSrt(PathBuf),
}

fn choose_file(window: HWND, kind: MovieDialog) -> Result<Option<PathBuf>> {
    let mut buffer = vec![0; 32768];
    let mut directory = Vec::new();
    let save = if let MovieDialog::SaveSrt(path) = &kind {
        let name = wide(path.file_name().unwrap_or_default());
        buffer[..name.len()].copy_from_slice(&name);
        if let Some(parent) = path.parent() {
            directory = wide(parent.as_os_str());
        }
        true
    } else {
        false
    };
    let (title, filter) = match kind {
        MovieDialog::OpenMovie => (
            w!("Choose a movie"),
            w!(
                "Movie files\0*.mkv;*.mp4;*.avi;*.mov;*.webm;*.m4v;*.mpeg;*.mpg;*.ts;*.m2ts;*.wmv\0All files\0*.*\0\0"
            ),
        ),
        MovieDialog::OpenSrt => (
            w!("Choose an SRT subtitle file"),
            w!("SRT subtitles\0*.srt\0\0"),
        ),
        MovieDialog::SaveSrt(_) => (w!("Save shifted subtitles"), w!("SRT subtitles\0*.srt\0\0")),
    };
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: window,
        lpstrFilter: filter,
        nFilterIndex: 1,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrTitle: title,
        lpstrInitialDir: if directory.is_empty() {
            null()
        } else {
            directory.as_ptr()
        },
        lpstrDefExt: if save { w!("srt") } else { null() },
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY
            | if save { 0 } else { OFN_FILEMUSTEXIST },
        ..Default::default()
    };
    unsafe {
        let accepted = if save {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        };
        if accepted != 0 {
            let end = buffer
                .iter()
                .position(|&word| word == 0)
                .unwrap_or(buffer.len());
            return Ok(Some(PathBuf::from(OsString::from_wide(&buffer[..end]))));
        }
        let code = CommDlgExtendedError();
        if code != 0 {
            bail!("The Windows file dialog could not open (error {code:#x}).");
        }
    }
    Ok(None)
}

fn path_from(edit: HWND, error: &str) -> Result<PathBuf> {
    let path = get_text(edit);
    ensure!(!path.is_empty(), "{error}");
    Ok(PathBuf::from(path))
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn set_text(control: HWND, text: impl AsRef<OsStr>) {
    unsafe {
        SetWindowTextW(control, wide(text).as_ptr());
    }
}

fn get_text(control: HWND) -> OsString {
    unsafe {
        let mut buffer = vec![0; GetWindowTextLengthW(control) as usize + 1];
        let length = GetWindowTextW(control, buffer.as_mut_ptr(), buffer.len() as i32);
        OsString::from_wide(&buffer[..length as usize])
    }
}

fn font(dpi: i32, size: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -px(dpi, size),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            0,
            0,
            w!("Segoe UI"),
        )
    }
}

fn px(dpi: i32, value: i32) -> i32 {
    (value * dpi + 48) / 96
}

fn rect(dpi: i32, x: i32, y: i32, width: i32, height: i32) -> RECT {
    RECT {
        left: px(dpi, x),
        top: px(dpi, y),
        right: px(dpi, x + width),
        bottom: px(dpi, y + height),
    }
}
