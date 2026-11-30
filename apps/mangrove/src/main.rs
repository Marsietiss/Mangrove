//! The launcher window (stage 1). Plain Win32: one fixed window that picks a
//! play-coolfox Play launcher and its words, starts it hidden in a job object,
//! and shows the run's result. It never sets launch variables itself apart
//! from the game folder, which the .cmd already takes from the environment.

#![windows_subsystem = "windows"]

use mangrove::choices::{Choices, Console, Memory};
use mangrove::{RELEASE, cmdfile, runinfo, store};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontIndirectW, HBRUSH};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree};
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::UI::Controls::{ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, GetDpiForSystem, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListEx, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetDlgItem, GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IDC_ARROW, IsDialogMessageW,
    KillTimer, LoadCursorW, MSG, MessageBoxW, NONCLIENTMETRICSW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage,
    WNDCLASSEXW,
};

// Window and control styles (winuser.h values).
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_EX_CLIENTEDGE: u32 = 0x0200;
const WS_EX_CONTROLPARENT: u32 = 0x0001_0000;
const BS_PUSHBUTTON: u32 = 0;
const BS_DEFPUSHBUTTON: u32 = 1;
const BS_AUTOCHECKBOX: u32 = 3;
const BS_AUTORADIOBUTTON: u32 = 9;
const ES_AUTOHSCROLL: u32 = 0x80;
const CBS_DROPDOWNLIST: u32 = 3;
const SS_NOPREFIX: u32 = 0x80;
const SS_ETCHEDHORZ: u32 = 0x10;
const SS_ENDELLIPSIS: u32 = 0x4000;
const SS_PATHELLIPSIS: u32 = 0x8000;
// Messages and notifications.
const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_SETFONT: u32 = 0x0030;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
const WM_APP_DONE: u32 = 0x8000 + 1;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const BN_CLICKED: u32 = 0;
const EN_CHANGE: u32 = 0x0300;
const CBN_SELCHANGE: u32 = 1;
const MB_OK: u32 = 0;
const MB_YESNO: u32 = 4;
const MB_ICONERROR: u32 = 0x10;
const MB_ICONWARNING: u32 = 0x30;
const IDYES: i32 = 6;
const SW_SHOWNORMAL: i32 = 1;
const SW_MINIMIZE: i32 = 6;
const SW_RESTORE: i32 = 9;
const GWLP_USERDATA: i32 = -21;
const COLOR_BTNFACE: isize = 15;
const SPI_GETNONCLIENTMETRICS: u32 = 0x29;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const COINIT_APARTMENTTHREADED: u32 = 2;
const BIF_RETURNONLYFSDIRS: u32 = 0x1;
const BIF_EDITBOX: u32 = 0x10;
const BIF_NEWDIALOGSTYLE: u32 = 0x40;
const ASFW_ANY: u32 = u32::MAX;
const TIMER_RUN: usize = 1;
/// Exit code TerminateJobObject gives the processes when Stop is pressed.
const STOPPED_CODE: u32 = 0x4D47;

// Control ids (1 and 2 are IDOK / IDCANCEL from IsDialogMessageW: unused).
const ID_GAME: i32 = 101;
const ID_BROWSE: i32 = 102;
const ID_FOUND: i32 = 103;
const ID_S: i32 = 104;
const ID_X: i32 = 105;
const ID_MEM: i32 = 106;
const ID_RAM: i32 = 107;
const ID_DLSS: i32 = 108;
const ID_FG: i32 = 109;
const ID_RT: i32 = 110;
const ID_UNCAP: i32 = 111;
const ID_30: i32 = 112;
const ID_COPYALL: i32 = 113;
const ID_RUNS: i32 = 114;
const ID_PROBLEM: i32 = 115;
const ID_STOP: i32 = 116;
const ID_PLAY: i32 = 117;
const ID_LAST: i32 = 118;
const ID_ERR: i32 = 119;
const ID_OPEN: i32 = 120;

/// Frame generation needs these besides the interposer (Get-DLSS fetches them).
const FG_FILES: [&str; 3] = ["sl.interposer.dll", "sl.dlss_g.dll", "nvngx_dlssg.dll"];
const SETTINGS_FILE: &str = "launcher-settings.txt";

struct Running {
    job: HANDLE,
    before: Vec<String>,
    suffix: String,
    line: String,
    dir: Option<PathBuf>,
    stopped: bool,
}

struct App {
    hwnd: HWND,
    play: Option<PathBuf>,
    release: PathBuf,
    texts: RefCell<[Option<String>; 3]>,
    copyall_user: Cell<bool>,
    run: RefCell<Option<Running>>,
    last_run: RefCell<Option<PathBuf>>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn wide_os(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn item(hwnd: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(hwnd, id) }
}

fn set_text(hwnd: HWND, id: i32, s: &str) {
    let w = wide(s);
    unsafe { SetWindowTextW(item(hwnd, id), w.as_ptr()) };
}

fn get_text(hwnd: HWND, id: i32) -> String {
    let h = item(hwnd, id);
    let n = unsafe { GetWindowTextLengthW(h) }.max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    let got = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..got.min(n)])
}

fn checked(hwnd: HWND, id: i32) -> bool {
    unsafe { SendMessageW(item(hwnd, id), BM_GETCHECK, 0, 0) == 1 }
}

fn set_check(hwnd: HWND, id: i32, on: bool) {
    unsafe { SendMessageW(item(hwnd, id), BM_SETCHECK, on as usize, 0) };
}

fn enable(hwnd: HWND, id: i32, on: bool) {
    unsafe { EnableWindow(item(hwnd, id), on as i32) };
}

fn message(hwnd: HWND, text: &str, style: u32) -> i32 {
    let t = wide(text);
    let c = wide(&format!("Mangrove {RELEASE}"));
    unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), style) }
}

/// play-coolfox\ beside the exe, the exe's own folder, or (for a build in a
/// source tree) the nearest one up to four folders above.
fn find_play_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut d = exe.parent()?.to_path_buf();
    for _ in 0..5 {
        if d.join("Play-mangrove.cmd").is_file() {
            return Some(d);
        }
        let p = d.join("play-coolfox");
        if p.join("Play-mangrove.cmd").is_file() {
            return Some(p);
        }
        d = d.parent()?.to_path_buf();
    }
    None
}

fn read_text(p: &Path) -> Option<String> {
    std::fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The last `max` bytes of a file, as text.
fn read_tail(p: &Path, max: u64) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    if len > max {
        f.seek(SeekFrom::Start(len - max)).ok()?;
    }
    let mut b = Vec::new();
    f.read_to_end(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

fn list_dirs(p: &Path) -> Vec<String> {
    std::fs::read_dir(p)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn ram_gb() -> u64 {
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return 0;
    }
    (m.ullTotalPhys + (1 << 29)) >> 30
}

impl App {
    fn bvh_runs(&self) -> PathBuf {
        self.release.join("bvh-runs")
    }

    fn text(&self, m: Memory) -> Option<String> {
        self.texts.borrow()[m.index()].clone()
    }

    fn reload_texts(&self) {
        if let (Some(play), Ok(mut t)) = (&self.play, self.texts.try_borrow_mut()) {
            for m in Memory::ALL {
                t[m.index()] = read_text(&play.join(m.cmd_file()));
            }
        }
    }

    fn running(&self) -> bool {
        self.run.try_borrow().map(|r| r.is_some()).unwrap_or(true)
    }

    fn choices(&self) -> Choices {
        let h = self.hwnd;
        let sel = unsafe { SendMessageW(item(h, ID_MEM), CB_GETCURSEL, 0, 0) };
        Choices {
            console: if checked(h, ID_X) { Console::X } else { Console::S },
            memory: Memory::from_index(sel.max(0) as usize),
            rt: checked(h, ID_RT),
            fps30: checked(h, ID_30),
            copyall: checked(h, ID_COPYALL),
            fg: checked(h, ID_FG),
        }
    }

    fn game_dir_field(&self) -> String {
        get_text(self.hwnd, ID_GAME).trim().to_string()
    }

    fn game_dir(&self) -> PathBuf {
        let f = self.game_dir_field();
        if f.is_empty() { self.release.join("game") } else { PathBuf::from(f) }
    }

    /// Streamline folder from the chosen .cmd's own line.
    fn streamline_dir(&self, text: &str) -> Option<PathBuf> {
        let play = self.play.as_ref()?;
        let v = cmdfile::set_value(text, "VICTORY_STREAMLINE_DIR")?;
        let lad = std::env::var("LOCALAPPDATA").ok();
        cmdfile::expand(v, &play.to_string_lossy(), &self.release.to_string_lossy(), lad.as_deref()).map(PathBuf::from)
    }

    /// Why PLAY cannot run now (first reason), or None.
    fn problem(&self, c: &Choices) -> Option<String> {
        let Some(play) = &self.play else {
            return Some(r"play-coolfox\ was not found beside the launcher: keep Mangrove.exe in the unpacked release folder.".into());
        };
        if self.release.to_string_lossy().starts_with(r"\\") {
            return Some(r"A network (\\) folder cannot run the .cmd launchers: unpack the release to a local drive.".into());
        }
        let Some(text) = self.text(c.memory) else {
            return Some(format!(r"play-coolfox\{} is missing.", c.memory.cmd_file()));
        };
        match cmdfile::banner_version(&text) {
            Some(v) if v == RELEASE => {}
            v => {
                return Some(format!(
                    r"play-coolfox\ is {}, this launcher is {RELEASE}: use the launcher from the same release.",
                    v.unwrap_or("of an unknown version")
                ));
            }
        }
        if !play.join("victory.exe").is_file() {
            return Some(r"play-coolfox\victory.exe is missing (an antivirus may have moved it).".into());
        }
        if let Err(e) = store::check_game_dir(&self.game_dir_field()) {
            return Some(format!("{e}."));
        }
        let Some(title) = cmdfile::title_exe(&text) else {
            return Some(format!("{}: its start line was not understood.", c.memory.cmd_file()));
        };
        if !self.game_dir().join(title).is_file() {
            return Some(format!("{title} was not found in the game folder."));
        }
        None
    }

    fn refresh(&self) {
        let h = self.hwnd;
        let running = self.running();
        let c = self.choices();
        let text = self.text(c.memory);

        // Upscaling and frame generation: the .cmd turns DLSS on where its files are.
        let sl = text.as_deref().and_then(|t| self.streamline_dir(t));
        let has = |f: &str| sl.as_ref().is_some_and(|d| d.join(f).is_file());
        let dlss = has(FG_FILES[0]);
        let fg_ok = FG_FILES.iter().all(|&f| has(f));
        set_text(
            h,
            ID_DLSS,
            if dlss {
                "DLSS (its mode follows the title's render size). DLSS files: found."
            } else {
                r"The title's own upscaling. DLSS files not found: run play-coolfox\Get-DLSS.cmd once for DLSS."
            },
        );
        set_text(
            h,
            ID_FG,
            if fg_ok { "Frame generation (2x)" } else { "Frame generation (2x) - needs the DLSS files" },
        );
        if !fg_ok {
            set_check(h, ID_FG, false);
        }
        // Ray tracing turns safe picture on in the .cmd: tick and lock it.
        if c.rt {
            set_check(h, ID_COPYALL, true);
        } else {
            set_check(h, ID_COPYALL, self.copyall_user.get());
        }
        for id in [ID_GAME, ID_BROWSE, ID_S, ID_X, ID_MEM, ID_RT, ID_UNCAP, ID_30] {
            enable(h, id, !running);
        }
        enable(h, ID_FG, fg_ok && !running);
        enable(h, ID_COPYALL, !c.rt && !running);

        let c = self.choices();
        set_text(h, ID_RUNS, &format!("Runs: {}", c.command_line()));
        let title = text.as_deref().and_then(cmdfile::title_exe).unwrap_or("the title");
        let found = self.game_dir().join(title).is_file();
        let shown = if self.game_dir_field().is_empty() { r"game\ beside play-coolfox\" } else { "this folder" };
        set_text(
            h,
            ID_FOUND,
            &if found { format!("found: {title} ({shown})") } else { format!("not found: {title} ({shown})") },
        );
        let problem = self.problem(&c);
        set_text(h, ID_PROBLEM, problem.as_deref().unwrap_or(""));
        enable(h, ID_PLAY, problem.is_none() && !running);
        set_text(h, ID_PLAY, if running { "Running..." } else { "PLAY" });
        let can_stop = self.run.try_borrow().map(|r| r.as_ref().is_some_and(|r| !r.job.is_null())).unwrap_or(false);
        enable(h, ID_STOP, can_stop);
        let have_dir = self.last_run.try_borrow().map(|d| d.is_some()).unwrap_or(false)
            || self.run.try_borrow().map(|r| r.as_ref().is_some_and(|r| r.dir.is_some())).unwrap_or(false);
        enable(h, ID_OPEN, have_dir);
    }

    fn show_result(&self, dir: &Path, stopped: bool) {
        let leaf = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let exit = read_text(&dir.join("exit.txt")).and_then(|t| runinfo::parse_exit(&t));
        let what = if stopped && exit.is_none() { "stopped from the launcher".into() } else { runinfo::describe_exit(exit) };
        set_text(self.hwnd, ID_LAST, &format!("Last run {leaf}   {what}"));
        let err = read_tail(&dir.join("victory.log"), 4 << 20).and_then(|t| runinfo::last_error_line(&t));
        set_text(self.hwnd, ID_ERR, &format!("Last error: {}", err.as_deref().unwrap_or("none")));
        *self.last_run.borrow_mut() = Some(dir.to_path_buf());
    }

    /// The newest run folder of any Play launcher, shown at start.
    fn show_newest(&self) {
        let mut suffixes = Vec::new();
        for m in Memory::ALL {
            if let Some(t) = self.text(m) {
                for w in ["s", "x"] {
                    if let Some(s) = cmdfile::console_value(&t, w).and_then(|v| cmdfile::run_leaf_suffix(&t, v)) {
                        suffixes.push(s);
                    }
                }
            }
        }
        let names = list_dirs(&self.bvh_runs());
        match runinfo::newest_run(&names, &suffixes) {
            Some(n) => self.show_result(&self.bvh_runs().join(n), false),
            None => set_text(self.hwnd, ID_LAST, "Last run: none yet"),
        }
    }

    fn save_settings(&self, c: &Choices) {
        let mut c = *c;
        c.copyall = self.copyall_user.get();
        let s = store::Saved { game_dir: self.game_dir_field(), choices: c };
        let _ = std::fs::write(self.bvh_runs().join(SETTINGS_FILE), store::to_text(&s));
    }

    fn load_settings(&self) {
        let h = self.hwnd;
        let s = read_text(&self.bvh_runs().join(SETTINGS_FILE)).map(|t| store::from_text(&t)).unwrap_or_default();
        let c = s.choices;
        set_text(h, ID_GAME, &s.game_dir);
        set_check(h, ID_S, c.console == Console::S);
        set_check(h, ID_X, c.console == Console::X);
        unsafe { SendMessageW(item(h, ID_MEM), CB_SETCURSEL, c.memory.index(), 0) };
        set_check(h, ID_RT, c.rt);
        set_check(h, ID_UNCAP, !c.fps30);
        set_check(h, ID_30, c.fps30);
        set_check(h, ID_FG, c.fg);
        self.copyall_user.set(c.copyall);
        set_check(h, ID_COPYALL, c.copyall);
    }

    fn browse(&self) {
        let mut name = vec![0u16; 260];
        let title = wide("Folder that holds the title's files");
        let bi = BROWSEINFOW {
            hwndOwner: self.hwnd,
            pidlRoot: null_mut(),
            pszDisplayName: name.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            lpfn: None,
            lParam: 0,
            iImage: 0,
        };
        let pidl = unsafe { SHBrowseForFolderW(&bi) };
        if pidl.is_null() {
            return;
        }
        let mut buf = vec![0u16; 32768];
        let ok = unsafe { SHGetPathFromIDListEx(pidl, buf.as_mut_ptr(), buf.len() as u32, 0) };
        unsafe { CoTaskMemFree(pidl as *const c_void) };
        if ok != 0 {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
            set_text(self.hwnd, ID_GAME, &String::from_utf16_lossy(&buf[..n]));
            self.refresh();
        }
    }

    fn play(&self) {
        let h = self.hwnd;
        if self.running() {
            return;
        }
        self.reload_texts();
        let c = self.choices();
        if let Some(p) = self.problem(&c) {
            self.refresh();
            message(h, &p, MB_OK | MB_ICONWARNING);
            return;
        }
        let Some(play) = self.play.clone() else { return };
        let Some(text) = self.text(c.memory) else { return };
        // bvh-runs\ must be writable, or the .cmd makes no run folder and the exe never starts.
        let runs = self.bvh_runs();
        let probe = runs.join(format!(".launcher-write-test-{}", std::process::id()));
        if std::fs::create_dir_all(&runs).and_then(|_| std::fs::write(&probe, b"x")).is_err() {
            message(
                h,
                r"bvh-runs\ beside play-coolfox\ cannot be written (for example under Program Files). Move the release folder to a place you can write to, such as Documents.",
                MB_OK | MB_ICONERROR,
            );
            return;
        }
        let _ = std::fs::remove_file(&probe);
        self.save_settings(&c);

        let console = cmdfile::console_value(&text, c.words()[0]).unwrap_or_default();
        let suffix = cmdfile::run_leaf_suffix(&text, console).unwrap_or_default();
        let before = list_dirs(&runs);
        let line = c.command_line();
        let mut cmd = Command::new(play.join(c.memory.cmd_file()));
        cmd.args(c.words())
            .current_dir(&self.release)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let game = self.game_dir_field();
        if game.is_empty() {
            cmd.env_remove("VICTORY_GAME_DIR");
        } else {
            cmd.env("VICTORY_GAME_DIR", &game);
        }
        // The game window is a grandchild (launcher -> cmd -> exe): let it take the foreground.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        let mut child = match cmd.spawn() {
            Ok(ch) => ch,
            Err(e) => {
                message(h, &format!("Could not start {}: {e}", c.memory.cmd_file()), MB_OK | MB_ICONERROR);
                return;
            }
        };
        // One job holds cmd, the exe and its helpers, for Stop. No kill-on-close:
        // closing the launcher leaves the game running.
        let mut job = unsafe { CreateJobObjectW(null(), null()) };
        if !job.is_null() && unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) } == 0 {
            unsafe { CloseHandle(job) };
            job = null_mut();
        }
        *self.run.borrow_mut() = Some(Running { job, before, suffix, line, dir: None, stopped: false });
        let hwnd = h as usize;
        std::thread::spawn(move || {
            let _ = child.wait();
            unsafe { PostMessageW(hwnd as HWND, WM_APP_DONE, 0, 0) };
        });
        unsafe { SetTimer(h, TIMER_RUN, 1000, None) };
        set_text(h, ID_LAST, "Starting...");
        set_text(h, ID_ERR, "");
        self.refresh();
        unsafe { ShowWindow(h, SW_MINIMIZE) };
    }

    /// Look for the run folder this launch made; note the launch line in it.
    fn find_run_dir(&self) -> bool {
        let runs = self.bvh_runs();
        let names = list_dirs(&runs);
        let Ok(mut r) = self.run.try_borrow_mut() else { return false };
        let Some(r) = r.as_mut() else { return false };
        if r.dir.is_some() {
            return false;
        }
        if let Some(n) = runinfo::newest_new_run(&r.before, &names, &r.suffix) {
            let dir = runs.join(n);
            let _ = std::fs::write(dir.join("launcher.txt"), format!("Runs: {}\r\n", r.line));
            set_text(self.hwnd, ID_LAST, &format!("Running: {n}"));
            r.dir = Some(dir);
            return true;
        }
        false
    }

    fn stop(&self) {
        let job = match self.run.try_borrow() {
            Ok(r) => match r.as_ref() {
                Some(r) if !r.job.is_null() => r.job,
                _ => return,
            },
            Err(_) => return,
        };
        if message(self.hwnd, "Stop the game now? Progress since the last save is lost.", MB_YESNO | MB_ICONWARNING)
            != IDYES
        {
            return;
        }
        if let Ok(mut r) = self.run.try_borrow_mut()
            && let Some(r) = r.as_mut()
            && r.job == job
        {
            r.stopped = true;
            unsafe { TerminateJobObject(job, STOPPED_CODE) };
        }
    }

    fn done(&self) {
        self.find_run_dir();
        let r = match self.run.try_borrow_mut() {
            Ok(mut r) => r.take(),
            Err(_) => {
                // Busy (a message box is open from inside a handler): try again shortly.
                unsafe { PostMessageW(self.hwnd, WM_APP_DONE, 0, 0) };
                return;
            }
        };
        unsafe { KillTimer(self.hwnd, TIMER_RUN) };
        if let Some(r) = r {
            if !r.job.is_null() {
                unsafe { CloseHandle(r.job) };
            }
            match &r.dir {
                Some(d) => self.show_result(d, r.stopped),
                None => {
                    set_text(self.hwnd, ID_LAST, r"Last run: no run folder was made (is bvh-runs\ writable?)");
                    set_text(self.hwnd, ID_ERR, "");
                }
            }
        }
        unsafe { ShowWindow(self.hwnd, SW_RESTORE) };
        self.refresh();
    }

    fn open_run(&self) {
        let dir = self.run.try_borrow().ok().and_then(|r| r.as_ref().and_then(|r| r.dir.clone()));
        let Some(dir) = dir.or_else(|| self.last_run.borrow().clone()) else { return };
        let op = wide("open");
        let d = wide_os(&dir);
        unsafe { ShellExecuteW(self.hwnd, op.as_ptr(), d.as_ptr(), null(), null(), SW_SHOWNORMAL) };
    }

    fn command(&self, id: i32, code: u32) {
        match (id, code) {
            (ID_GAME, EN_CHANGE) | (ID_MEM, CBN_SELCHANGE) => self.refresh(),
            (ID_BROWSE, BN_CLICKED) => self.browse(),
            (ID_COPYALL, BN_CLICKED) => {
                self.copyall_user.set(checked(self.hwnd, ID_COPYALL));
                self.refresh();
            }
            (ID_S | ID_X | ID_FG | ID_RT | ID_UNCAP | ID_30, BN_CLICKED) => self.refresh(),
            (ID_PLAY, BN_CLICKED) => self.play(),
            (ID_STOP, BN_CLICKED) => self.stop(),
            (ID_OPEN, BN_CLICKED) => self.open_run(),
            _ => {}
        }
    }

    fn close(&self) {
        if self.running()
            && message(
                self.hwnd,
                "The game keeps running when the launcher closes. Close the launcher?",
                MB_YESNO | MB_ICONWARNING,
            ) != IDYES
        {
            return;
        }
        unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const App;
    if app.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    // SAFETY: set once in main from a leaked Box, never freed.
    let app = unsafe { &*app };
    match msg {
        WM_COMMAND => {
            app.command((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
            0
        }
        WM_TIMER => {
            if app.find_run_dir() {
                app.refresh();
            }
            0
        }
        WM_APP_DONE => {
            app.done();
            0
        }
        WM_CLOSE => {
            app.close();
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct Layout {
    hwnd: HWND,
    font: *mut c_void,
    dpi: i32,
}

impl Layout {
    fn s(&self, v: i32) -> i32 {
        v * self.dpi / 96
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&self, class: &str, text: &str, style: u32, ex: u32, id: i32, x: i32, y: i32, w: i32, hgt: i32) -> HWND {
        let c = wide(class);
        let t = wide(text);
        let h = unsafe {
            CreateWindowExW(
                ex,
                c.as_ptr(),
                t.as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                self.s(x),
                self.s(y),
                self.s(w),
                self.s(hgt),
                self.hwnd,
                id as usize as *mut c_void,
                GetModuleHandleW(null()),
                null(),
            )
        };
        unsafe { SendMessageW(h, WM_SETFONT, self.font as usize, 1) };
        h
    }

    fn label(&self, text: &str, y: i32) {
        self.add("STATIC", text, SS_NOPREFIX, 0, -1, 12, y + 3, 104, 20);
    }
}

fn build_controls(l: &Layout, ram: u64) {
    let tab = WS_TABSTOP | WS_GROUP;
    let mut y = 12;
    l.label("Game folder", y);
    l.add("EDIT", "", tab | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE, ID_GAME, 120, y, 318, 24);
    l.add("BUTTON", "Browse...", tab | BS_PUSHBUTTON, 0, ID_BROWSE, 446, y - 1, 82, 26);
    y += 28;
    l.add("STATIC", "", SS_NOPREFIX | SS_PATHELLIPSIS, 0, ID_FOUND, 120, y, 408, 20);
    y += 28;
    l.label("Console mode", y);
    l.add("BUTTON", "S", tab | BS_AUTORADIOBUTTON, 0, ID_S, 120, y, 60, 22);
    l.add("BUTTON", "X", WS_TABSTOP | BS_AUTORADIOBUTTON, 0, ID_X, 186, y, 60, 22);
    y += 30;
    l.label("Memory", y);
    let combo = l.add("COMBOBOX", "", tab | CBS_DROPDOWNLIST | WS_VSCROLL, 0, ID_MEM, 120, y, 408, 200);
    for m in Memory::ALL {
        let t = wide(m.label());
        unsafe { SendMessageW(combo, CB_ADDSTRING, 0, t.as_ptr() as isize) };
    }
    y += 30;
    let hint = if ram == 0 {
        "this PC: RAM size unknown".to_string()
    } else if ram <= 20 {
        format!("this PC: {ram} GB RAM - the 16 GB RAM launcher is meant for this size")
    } else {
        format!("this PC: {ram} GB RAM")
    };
    l.add("STATIC", &hint, SS_NOPREFIX, 0, ID_RAM, 120, y, 408, 20);
    y += 28;
    l.label("Upscaling", y);
    l.add("STATIC", "", SS_NOPREFIX, 0, ID_DLSS, 120, y + 3, 408, 36);
    y += 42;
    l.label("Frame gen.", y);
    l.add("BUTTON", "Frame generation (2x)", tab | BS_AUTOCHECKBOX, 0, ID_FG, 120, y, 408, 22);
    y += 28;
    l.label("Ray tracing", y);
    l.add("BUTTON", "Ray-traced lighting (turns safe picture on)", tab | BS_AUTOCHECKBOX, 0, ID_RT, 120, y, 408, 22);
    y += 28;
    l.label("Frame rate", y);
    l.add("BUTTON", "Uncapped", tab | BS_AUTORADIOBUTTON, 0, ID_UNCAP, 120, y, 100, 22);
    l.add("BUTTON", "30", WS_TABSTOP | BS_AUTORADIOBUTTON, 0, ID_30, 226, y, 80, 22);
    y += 28;
    l.label("Safe picture", y);
    l.add(
        "BUTTON",
        "Copy everything back (slower; for picture bugs)",
        tab | BS_AUTOCHECKBOX,
        0,
        ID_COPYALL,
        120,
        y,
        408,
        22,
    );
    y += 34;
    l.add("STATIC", "", SS_NOPREFIX | SS_ENDELLIPSIS | WS_GROUP, 0, ID_RUNS, 12, y, 516, 20);
    y += 24;
    l.add("STATIC", "", SS_NOPREFIX, 0, ID_PROBLEM, 12, y, 516, 36);
    y += 40;
    l.add("BUTTON", "Stop", tab | BS_PUSHBUTTON, 0, ID_STOP, 318, y, 96, 32);
    l.add("BUTTON", "PLAY", tab | BS_DEFPUSHBUTTON, 0, ID_PLAY, 422, y, 106, 32);
    y += 44;
    l.add("STATIC", "", SS_ETCHEDHORZ, 0, -1, 12, y, 516, 2);
    y += 10;
    l.add("STATIC", "Last run: none yet", SS_NOPREFIX | SS_ENDELLIPSIS, 0, ID_LAST, 12, y, 516, 20);
    y += 24;
    l.add("STATIC", "", SS_NOPREFIX, 0, ID_ERR, 12, y, 516, 36);
    y += 40;
    l.add("BUTTON", "Open run folder", tab | BS_PUSHBUTTON, 0, ID_OPEN, 12, y, 140, 28);
}

/// Client height in 96-dpi units (bottom of the last control plus margin).
const CLIENT_W: i32 = 540;
const CLIENT_H: i32 = 548;

fn main() {
    unsafe {
        // The manifest asks for system DPI awareness; this covers a build without it.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED);
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icc);
    }
    let hinst = unsafe { GetModuleHandleW(null()) };
    let class = wide("MangroveLauncher");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
        hIconSm: null_mut(),
    };
    unsafe { RegisterClassExW(&wc) };

    let dpi = unsafe { GetDpiForSystem() }.max(96) as i32;
    let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut rect = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: CLIENT_W * dpi / 96,
        bottom: CLIENT_H * dpi / 96,
    };
    unsafe { AdjustWindowRectEx(&mut rect, style, 0, WS_EX_CONTROLPARENT) };
    let title = wide(&format!("Mangrove {RELEASE}"));
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            title.as_ptr(),
            style,
            i32::MIN, // CW_USEDEFAULT
            i32::MIN,
            rect.right - rect.left,
            rect.bottom - rect.top,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        return;
    }

    let mut ncm: NONCLIENTMETRICSW = unsafe { std::mem::zeroed() };
    ncm.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
    let font = if unsafe { SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as *mut c_void, 0) }
        != 0
    {
        unsafe { CreateFontIndirectW(&ncm.lfMessageFont) }
    } else {
        null_mut()
    };
    let ram = ram_gb();
    build_controls(&Layout { hwnd, font, dpi }, ram);

    let play = find_play_dir();
    let release = play.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
    let app: &'static App = Box::leak(Box::new(App {
        hwnd,
        play,
        release,
        texts: RefCell::new([None, None, None]),
        copyall_user: Cell::new(false),
        run: RefCell::new(None),
        last_run: RefCell::new(None),
    }));
    app.reload_texts();
    app.load_settings();
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as *const App as isize) };
    app.show_newest();
    app.refresh();
    unsafe { ShowWindow(hwnd, SW_SHOWNORMAL) };

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
