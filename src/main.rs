#![windows_subsystem = "windows"]

use image::imageops::FilterType;
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, PhysicalPosition, PhysicalSize, Rgba8Pixel,
    SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn},
        Media::Audio::{
            eCapture, eMultimedia, eRender, EDataFlow, Endpoints::IAudioEndpointVolume,
            IMMDeviceEnumerator, MMDeviceEnumerator,
        },
        System::{
            Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
            Performance::{
                PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
                PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
            },
            SystemInformation::{GetLocalTime, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
        },
        UI::{
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            Shell::{
                DefSubclassProc, SHQueryUserNotificationState, SetWindowSubclass, ShellExecuteW,
                QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
            },
            WindowsAndMessaging::*,
        },
    },
};
use winreg::{
    enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    RegKey,
};

use tray_icon::{
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon as TrayImage, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};

slint::include_modules!();

/// Commands coming from the tray icon / menu (handled on the UI thread by the tick timer).
static TRAY_CMDS: Mutex<Vec<u8>> = Mutex::new(Vec::new());

thread_local! {
    /// Notification ids the user cleared (never shown again).
    static DISMISSED: RefCell<HashSet<i64>> = RefCell::new(HashSet::new());
}

// ============================================================ constants

const BUILTIN: [&str; 6] = ["bluetooth", "mic", "output", "night", "dark", "game"];
const MAX_TILES: usize = 8;

// First 14 keep the old order so saved language choices stay valid.
const LANGS: [(&str, &str); 25] = [
    ("English", "en"),
    ("Indonesian", "id"),
    ("Japanese", "ja"),
    ("Korean", "ko"),
    ("Chinese (Simplified)", "zh-CN"),
    ("Spanish", "es"),
    ("French", "fr"),
    ("German", "de"),
    ("Portuguese", "pt"),
    ("Russian", "ru"),
    ("Arabic", "ar"),
    ("Thai", "th"),
    ("Vietnamese", "vi"),
    ("Hindi", "hi"),
    ("Malay", "ms"),
    ("Javanese", "jv"),
    ("Chinese (Traditional)", "zh-TW"),
    ("Italian", "it"),
    ("Turkish", "tr"),
    ("Dutch", "nl"),
    ("Polish", "pl"),
    ("Filipino", "tl"),
    ("Ukrainian", "uk"),
    ("Swedish", "sv"),
    ("Greek", "el"),
];

const PRESETS: [(&str, i32, &str); 7] = [
    ("Screenshot", 0, "ms-screenclip:"),
    ("Task Manager", 0, "taskmgr.exe"),
    ("Lock PC", 0, "cmd:rundll32.exe user32.dll,LockWorkStation"),
    ("Settings", 0, "ms-settings:"),
    ("Downloads", 1, "shell:Downloads"),
    ("Calculator", 0, "calc.exe"),
    ("Notepad", 0, "notepad.exe"),
];

const DAYS: [&str; 7] = [
    "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

// ============================================================ config

#[derive(Clone)]
struct Launcher {
    id: String,
    kind: i32, // 0 app, 1 folder, 2 website, 3 roblox
    name: String,
    target: String,
}

struct Config {
    name: String,
    game: bool, // Game Mode: hot corner disabled
    show_volume: bool,
    show_notifs: bool,
    layout: Vec<String>, // ordered ids of active quick tiles (max 8)
    launchers: Vec<Launcher>,
    dock_tab: i32,
    corner_ms: u32,
    anim: i32, // 0 off, 1 fast, 2 normal
    tr_engine: i32, // 0 gemini, 1 mymemory
    tr_key: String,
    tr_model: String,
    tr_email: String,
    tr_from: usize, // 0 = auto, else 1..=25
    tr_to: usize,   // 1..=25
}

fn data_dir() -> PathBuf {
    let base = PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into()));
    let d = base.join("Latteify");
    if !d.exists() {
        let _ = fs::create_dir_all(&d);
        // carry over settings from the old "slint-sidebar" name
        if let Ok(rd) = fs::read_dir(base.join("slint-sidebar")) {
            for e in rd.flatten() {
                let _ = fs::copy(e.path(), d.join(e.file_name()));
            }
        }
    }
    d
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

impl Config {
    fn defaults() -> Config {
        Config {
            name: std::env::var("USERNAME").unwrap_or_else(|_| "user".into()),
            game: false,
            show_volume: true,
            show_notifs: true,
            layout: BUILTIN.iter().map(|s| s.to_string()).collect(),
            launchers: vec![],
            dock_tab: 0,
            corner_ms: 350,
            anim: 2,
            tr_engine: 0,
            tr_key: String::new(),
            tr_model: "gemini-4-hydrogen".into(),
            tr_email: String::new(),
            tr_from: 0,
            tr_to: 2,
        }
    }

    fn load() -> (Config, bool) {
        let mut c = Config::defaults();
        let Ok(txt) = fs::read_to_string(data_dir().join("config.txt")) else {
            return (c, true);
        };
        for line in txt.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "name" => c.name = v.to_string(),
                "game" => c.game = v == "1",
                "vol" => c.show_volume = v == "1",
                "notifs" => c.show_notifs = v == "1",
                "layout" => {
                    c.layout = v.split(',').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
                    c.layout.truncate(MAX_TILES);
                }
                "launch" => {
                    let p: Vec<&str> = v.split('\t').collect();
                    if p.len() == 4 {
                        c.launchers.push(Launcher {
                            id: p[0].into(),
                            kind: p[1].parse().unwrap_or(0),
                            name: p[2].into(),
                            target: p[3].into(),
                        });
                    }
                }
                "dock" => c.dock_tab = v.parse::<i32>().unwrap_or(0).clamp(0, 2),
                "corner_ms" => c.corner_ms = v.parse::<u32>().unwrap_or(350).clamp(150, 1000),
                "anim" => c.anim = v.parse::<i32>().unwrap_or(2).clamp(0, 2),
                "tr_engine" => c.tr_engine = v.parse().unwrap_or(0),
                "tr_key" => c.tr_key = v.to_string(),
                "tr_model" => {
                    if !v.trim().is_empty() {
                        c.tr_model = v.to_string()
                    }
                }
                "tr_email" => c.tr_email = v.to_string(),
                "tr_from" => c.tr_from = v.parse::<usize>().unwrap_or(0).min(LANGS.len()),
                "tr_to" => c.tr_to = v.parse::<usize>().unwrap_or(2).clamp(1, LANGS.len()),
                _ => {}
            }
        }
        (c, false)
    }

    fn save(&self) {
        let mut s = String::new();
        s.push_str(&format!("name={}\n", clean(&self.name)));
        s.push_str(&format!("game={}\n", self.game as u8));
        s.push_str(&format!("vol={}\n", self.show_volume as u8));
        s.push_str(&format!("notifs={}\n", self.show_notifs as u8));
        s.push_str(&format!("layout={}\n", self.layout.join(",")));
        for l in &self.launchers {
            s.push_str(&format!("launch={}\t{}\t{}\t{}\n", l.id, l.kind, clean(&l.name), clean(&l.target)));
        }
        s.push_str(&format!("dock={}\ncorner_ms={}\nanim={}\n", self.dock_tab, self.corner_ms, self.anim));
        s.push_str(&format!("tr_engine={}\n", self.tr_engine));
        s.push_str(&format!("tr_key={}\n", clean(&self.tr_key)));
        s.push_str(&format!("tr_model={}\n", clean(&self.tr_model)));
        s.push_str(&format!("tr_email={}\n", clean(&self.tr_email)));
        s.push_str(&format!("tr_from={}\ntr_to={}\n", self.tr_from, self.tr_to));
        let _ = fs::write(data_dir().join("config.txt"), s);
    }

    fn anim_scale(&self) -> f32 {
        match self.anim {
            0 => 0.0,
            1 => 0.6,
            _ => 1.0,
        }
    }
}

// ============================================================ system helpers

fn endpoint(flow: EDataFlow) -> windows::core::Result<IAudioEndpointVolume> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = e.GetDefaultAudioEndpoint(flow, eMultimedia)?;
        dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
    }
}

fn get_volume() -> f32 {
    endpoint(eRender)
        .and_then(|v| unsafe { v.GetMasterVolumeLevelScalar() })
        .unwrap_or(0.5)
}

fn set_volume(v: f32) {
    if let Ok(ep) = endpoint(eRender) {
        unsafe {
            let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
        }
    }
}

fn get_mute(flow: EDataFlow) -> bool {
    endpoint(flow)
        .and_then(|v| unsafe { v.GetMute() })
        .map(|b| b.as_bool())
        .unwrap_or(false)
}

fn toggle_mute(flow: EDataFlow) {
    if let Ok(ep) = endpoint(flow) {
        unsafe {
            let m = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            let _ = ep.SetMute(BOOL::from(!m), std::ptr::null());
        }
    }
}

const THEME_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn is_dark() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(THEME_KEY)
        .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
        .map(|v| v == 0)
        .unwrap_or(false)
}

fn set_dark(dark: bool) {
    if let Ok((k, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(THEME_KEY) {
        let v: u32 = if dark { 0 } else { 1 };
        let _ = k.set_value("AppsUseLightTheme", &v);
        let _ = k.set_value("SystemUsesLightTheme", &v);
    }
}

fn autostart_get() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>("Latteify"))
        .is_ok()
}

fn autostart_set(on: bool) {
    if let Ok((k, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY) {
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let _ = k.set_value("Latteify", &format!("\"{}\"", exe.display()));
            }
        } else {
            let _ = k.delete_value("Latteify");
        }
    }
}

/// True while a fullscreen game / video / presentation is in front.
fn fullscreen_busy() -> bool {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(s) => s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE,
        Err(_) => false,
    }
}

/// Drops the working set so Task Manager shows the real idle cost.
fn trim_memory() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn uptime_text() -> String {
    let secs = unsafe { GetTickCount64() } / 1000;
    format!("Up • {}h, {}m", secs / 3600, (secs % 3600) / 60)
}

fn greeting_text(name: &str) -> String {
    let hour = unsafe { GetLocalTime().wHour };
    let part = match hour {
        5..=11 => "Good Morning",
        12..=17 => "Good Afternoon",
        _ => "Good Evening",
    };
    format!("{part}, {name}")
}

fn today() -> (i32, u32, u32) {
    let t = unsafe { GetLocalTime() };
    (t.wYear as i32, t.wMonth as u32, t.wDay as u32)
}

fn date_text() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{}, {} {}",
        DAYS[(t.wDayOfWeek as usize) % 7],
        MONTHS[((t.wMonth as usize).max(1) - 1) % 12],
        t.wDay
    )
}

fn open_settings(uri: &str) {
    let _ = Command::new("explorer.exe").arg(uri).spawn();
}

// ============================================================ launchers

fn kind_label(k: i32) -> &'static str {
    match k {
        0 => "App",
        1 => "Folder",
        2 => "Website",
        _ => "Roblox",
    }
}

fn kind_glyph(k: i32) -> &'static str {
    match k {
        0 => "apps",
        1 => "folder",
        2 => "language",
        _ => "sports_esports",
    }
}

/// Accepts a plain place id or a full roblox.com/games/<id>/... link.
fn roblox_id(s: &str) -> String {
    let s = s.trim();
    if let Some(pos) = s.find("games/") {
        let d: String = s[pos + 6..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if !d.is_empty() {
            return d;
        }
    }
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn launch(l: &Launcher) {
    let target = if l.kind == 3 {
        format!("https://www.roblox.com/games/start?placeId={}", roblox_id(&l.target))
    } else {
        l.target.trim().to_string()
    };
    if target.is_empty() {
        return;
    }
    if let Some(cmd) = target.strip_prefix("cmd:") {
        let mut parts = cmd.split_whitespace();
        if let Some(prog) = parts.next() {
            let _ = Command::new(prog).args(parts).spawn();
        }
        return;
    }
    let file = wide(&target);
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

// ============================================================ translator

fn lang_from(i: usize) -> (String, String) {
    if i == 0 {
        ("Auto-detect".into(), String::new())
    } else {
        let l = LANGS[(i - 1).min(LANGS.len() - 1)];
        (l.0.into(), l.1.into())
    }
}

fn split_chunks(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for piece in text.split_inclusive(|c| c == '\n' || c == '.' || c == '!' || c == '?') {
        if cur.len() + piece.len() > max && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if piece.len() > max {
            for ch in piece.chars() {
                if cur.len() + ch.len_utf8() > max {
                    out.push(std::mem::take(&mut cur));
                }
                cur.push(ch);
            }
        } else {
            cur.push_str(piece);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn gemini(key: &str, model: &str, from_name: &str, to_name: &str, text: &str) -> Result<String, String> {
    if key.trim().is_empty() {
        return Err("Paste your Gemini API key in Settings first.".into());
    }
    let model = if model.trim().is_empty() { "gemini-4-hydrogen" } else { model.trim() };
    let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent");
    let sys = if from_name == "Auto-detect" {
        format!("You are a translation engine. Detect the source language and translate the user's text into {to_name}. Reply with the translation only, no notes.")
    } else {
        format!("You are a translation engine. Translate the user's text from {from_name} into {to_name}. Reply with the translation only, no notes.")
    };
    let body = serde_json::json!({
        "systemInstruction": { "parts": [ { "text": sys } ] },
        "contents": [ { "role": "user", "parts": [ { "text": text } ] } ],
        "generationConfig": { "temperature": 0.2 }
    });
    let resp = ureq::post(&url)
        .set("x-goog-api-key", key.trim())
        .timeout(Duration::from_secs(30))
        .send_json(body);
    match resp {
        Ok(r) => {
            let v: serde_json::Value = r.into_json().map_err(|e| e.to_string())?;
            let out: String = v["candidates"][0]["content"]["parts"]
                .as_array()
                .map(|p| p.iter().filter_map(|x| x["text"].as_str()).collect())
                .unwrap_or_default();
            if out.trim().is_empty() {
                Err("Gemini returned no text (the request may have been blocked).".into())
            } else {
                Ok(out.trim().to_string())
            }
        }
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(|s| s.to_string()))
                .unwrap_or(body);
            let msg: String = msg.chars().take(180).collect();
            Err(format!("Gemini error {code}: {msg}"))
        }
        Err(e) => Err(format!("Network error: {e}")),
    }
}

fn mymemory(email: &str, from_code: &str, to_code: &str, text: &str) -> Result<String, String> {
    let pair = format!("{}|{}", if from_code.is_empty() { "Autodetect" } else { from_code }, to_code);
    let mut out = Vec::new();
    for chunk in split_chunks(text, 450) {
        let mut req = ureq::get("https://api.mymemory.translated.net/get")
            .query("q", &chunk)
            .query("langpair", &pair)
            .timeout(Duration::from_secs(20));
        if !email.trim().is_empty() {
            req = req.query("de", email.trim());
        }
        let v: serde_json::Value = req
            .call()
            .map_err(|e| format!("MyMemory error: {e}"))?
            .into_json()
            .map_err(|e| e.to_string())?;
        let t = v["responseData"]["translatedText"].as_str().unwrap_or("").to_string();
        if t.to_uppercase().contains("MYMEMORY WARNING") {
            return Err("MyMemory daily limit reached. Add an email in Settings or try later.".into());
        }
        out.push(t);
    }
    Ok(out.join(" ").trim().to_string())
}

fn translate(
    engine: i32,
    key: &str,
    model: &str,
    email: &str,
    from: &(String, String),
    to: &(String, String),
    text: &str,
) -> Result<String, String> {
    if engine == 0 {
        gemini(key, model, &from.0, &to.0, text)
    } else {
        mymemory(email, &from.1, &to.1, text)
    }
}

// ============================================================ calendar

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn dim(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
    }
}

/// 0 = Sunday
fn weekday(y: i32, m: u32, d: u32) -> u32 {
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    ((yy + yy / 4 - yy / 100 + yy / 400 + t[(m - 1) as usize] + d as i32).rem_euclid(7)) as u32
}

fn set_cal(ui: &Sidebar, ym: (i32, u32)) {
    let (y, m) = ym;
    let (ty, tm, td) = today();
    let lead = ((weekday(y, m, 1) + 6) % 7) as i32; // Monday first
    let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
    let prev_days = dim(py, pm) as i32;
    let cur_days = dim(y, m) as i32;
    let mut cells = Vec::with_capacity(42);
    for i in 0..42i32 {
        let d = i - lead + 1;
        let cell = if d < 1 {
            CalCell { day: (prev_days + d).to_string().into(), cur: false, today: false }
        } else if d > cur_days {
            CalCell { day: (d - cur_days).to_string().into(), cur: false, today: false }
        } else {
            CalCell {
                day: d.to_string().into(),
                cur: true,
                today: y == ty && m == tm && d as u32 == td,
            }
        };
        cells.push(cell);
    }
    ui.set_cal_title(format!("{} {}", MONTHS[(m - 1) as usize], y).into());
    ui.set_cal_cells(ModelRc::new(VecModel::from(cells)));
}

// ============================================================ system viewer (PDH)

fn pdh_sum(c: isize) -> Option<f64> {
    if c == 0 {
        return None;
    }
    unsafe {
        let mut size = 0u32;
        let mut count = 0u32;
        let st = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        if st as u32 != PDH_MORE_DATA as u32 || size == 0 {
            return None;
        }
        let mut buf = vec![0u64; (size as usize + 7) / 8];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        let st = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items));
        if st != 0 {
            return None;
        }
        let mut total = 0.0;
        for i in 0..count as usize {
            let it = &*items.add(i);
            if it.FmtValue.CStatus <= 1 {
                total += it.FmtValue.Anonymous.doubleValue;
            }
        }
        Some(total)
    }
}

struct Perf {
    q: isize,
    cpu: isize,
    disk: isize,
    net: isize,
    gpu: isize,
    hist: Vec<VecDeque<f32>>,
    net_peak: f64,
    mhz: u32,
}

impl Perf {
    fn new() -> Option<Perf> {
        unsafe {
            let mut q = 0isize;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 {
                return None;
            }
            let add = |p: PCWSTR| -> isize {
                let mut c = 0isize;
                if PdhAddEnglishCounterW(q, p, 0, &mut c) != 0 {
                    0
                } else {
                    c
                }
            };
            let cpu = add(w!("\\Processor(_Total)\\% Processor Time"));
            let disk = add(w!("\\PhysicalDisk(_Total)\\% Idle Time"));
            let net = add(w!("\\Network Interface(*)\\Bytes Total/sec"));
            let gpu = add(w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"));
            let _ = PdhCollectQueryData(q);
            let mhz = RegKey::predef(HKEY_LOCAL_MACHINE)
                .open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0")
                .and_then(|k| k.get_value::<u32, _>("~MHz"))
                .unwrap_or(0);
            Some(Perf {
                q,
                cpu,
                disk,
                net,
                gpu,
                hist: (0..5).map(|_| VecDeque::new()).collect(),
                net_peak: 125_000.0,
                mhz,
            })
        }
    }

    fn sample(&mut self) -> Vec<Metric> {
        unsafe {
            let _ = PdhCollectQueryData(self.q);
        }
        let cpu = pdh_sum(self.cpu).map(|v| v.clamp(0.0, 100.0));
        let disk = pdh_sum(self.disk).map(|v| (100.0 - v).clamp(0.0, 100.0));
        let net = pdh_sum(self.net).map(|v| v.max(0.0));
        let gpu = pdh_sum(self.gpu).map(|v| v.clamp(0.0, 100.0));
        let mut m = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = GlobalMemoryStatusEx(&mut m);
        }
        let mem_pct = m.dwMemoryLoad as f32;
        let gb = |b: u64| b as f64 / 1_073_741_824.0;
        let used = gb(m.ullTotalPhys.saturating_sub(m.ullAvailPhys));
        let total = gb(m.ullTotalPhys);

        self.net_peak = (self.net_peak * 0.97).max(net.unwrap_or(0.0)).max(125_000.0);
        let vals = [
            cpu.unwrap_or(0.0) as f32 / 100.0,
            mem_pct / 100.0,
            disk.unwrap_or(0.0) as f32 / 100.0,
            (net.unwrap_or(0.0) / self.net_peak) as f32,
            gpu.unwrap_or(0.0) as f32 / 100.0,
        ];
        for (i, v) in vals.iter().enumerate() {
            let h = &mut self.hist[i];
            h.push_back(*v);
            while h.len() > 40 {
                h.pop_front();
            }
        }
        let bars = |i: usize| -> ModelRc<f32> {
            let mut v: Vec<f32> = vec![0.0; 40 - self.hist[i].len()];
            v.extend(self.hist[i].iter().copied());
            ModelRc::new(VecModel::from(v))
        };
        let pct = |v: Option<f64>| match v {
            Some(x) => format!("{:.0}%", x),
            None => "n/a".to_string(),
        };
        let bits = net.unwrap_or(0.0) * 8.0;
        let net_txt = if net.is_none() {
            "n/a".to_string()
        } else if bits >= 1_000_000.0 {
            format!("{:.1} Mbps", bits / 1_000_000.0)
        } else {
            format!("{:.0} Kbps", bits / 1000.0)
        };
        let mk = |name: &str, sub: String, value: String, c: Color, b: ModelRc<f32>| Metric {
            name: name.into(),
            sub: sub.into(),
            value: value.into(),
            color: c,
            bars: b,
        };
        vec![
            mk(
                "CPU",
                if self.mhz > 0 { format!("Base {:.2} GHz", self.mhz as f64 / 1000.0) } else { "Processor".into() },
                pct(cpu),
                Color::from_rgb_u8(127, 180, 255),
                bars(0),
            ),
            mk(
                "Memory",
                format!("{:.1} / {:.1} GB", used, total),
                format!("{:.0}%", mem_pct),
                Color::from_rgb_u8(199, 155, 255),
                bars(1),
            ),
            mk("Disk", "Active time".into(), pct(disk), Color::from_rgb_u8(143, 214, 148), bars(2)),
            mk("Network", "Send + receive".into(), net_txt, Color::from_rgb_u8(255, 176, 103), bars(3)),
            mk("GPU", "3D engine".into(), pct(gpu), Color::from_rgb_u8(106, 209, 209), bars(4)),
        ]
    }
}

// ============================================================ images

fn load_img(name: &str) -> Option<Image> {
    let img = image::open(data_dir().join(name)).ok()?.to_rgba8();
    Some(Image::from_rgba8(
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), img.width(), img.height()),
    ))
}

fn round_corners(img: &mut image::RgbaImage, r: f32) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let (hx, hy) = (w / 2.0, h / 2.0);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        let qx = (fx - hx).abs() - (hx - r);
        let qy = (fy - hy).abs() - (hy - r);
        let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
        let a = (0.5 - d).clamp(0.0, 1.0);
        p.0[3] = (p.0[3] as f32 * a) as u8;
    }
}

/// Scalloped "cookie" mask like the reference avatar.
fn cookie_mask(img: &mut image::RgbaImage) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let (cx, cy, r) = (w / 2.0, h / 2.0, w / 2.0);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let dx = x as f32 + 0.5 - cx;
        let dy = y as f32 + 0.5 - cy;
        let d = (dx * dx + dy * dy).sqrt();
        let edge = r * 0.92 + r * 0.07 * (9.0 * dy.atan2(dx)).cos();
        let a = (edge - d + 0.5).clamp(0.0, 1.0);
        p.0[3] = (p.0[3] as f32 * a) as u8;
    }
}

fn process_banner(src: &Path) -> Result<(), String> {
    let img = image::open(src).map_err(|e| e.to_string())?;
    let ar = img.width() as f32 / img.height() as f32;
    if !(1.5..=2.5).contains(&ar) || img.width() < 1000 {
        return Err("Banner must be a desktop-sized photo (16:9 or 16:10).".into());
    }
    let mut out = img.resize_to_fill(696, 232, FilterType::CatmullRom).to_rgba8();
    round_corners(&mut out, 40.0);
    out.save(data_dir().join("banner.png")).map_err(|e| e.to_string())
}

fn process_pfp(src: &Path) -> Result<(), String> {
    let img = image::open(src).map_err(|e| e.to_string())?;
    let ar = img.width() as f32 / img.height() as f32;
    if !(0.9..=1.1).contains(&ar) {
        return Err("Profile photo must be square (1:1).".into());
    }
    let mut out = img.resize_to_fill(192, 192, FilterType::CatmullRom).to_rgba8();
    cookie_mask(&mut out);
    out.save(data_dir().join("pfp.png")).map_err(|e| e.to_string())
}

fn dialog_guard<T>(ui: &Sidebar, busy: &Cell<bool>, f: impl FnOnce() -> T) -> T {
    busy.set(true);
    ui.set_pinned(false); // so the dialog isn't hidden behind the always-on-top panel
    let r = f();
    ui.set_pinned(true);
    busy.set(false);
    r
}

fn pick_image(ui: &Sidebar, busy: &Cell<bool>) -> Option<PathBuf> {
    dialog_guard(ui, busy, || {
        rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
            .pick_file()
    })
}

// ============================================================ tiles

fn plain_tile(id: &str, cfg: &Config) -> Option<TileData> {
    let (glyph, title, sub): (String, String, String) = match id {
        "bluetooth" => ("bluetooth".into(), "Bluetooth".into(), "Quick tile".into()),
        "mic" => ("mic".into(), "Audio input".into(), "Quick tile".into()),
        "output" => ("volume_up".into(), "Audio output".into(), "Quick tile".into()),
        "night" => ("wb_twilight".into(), "Night Light".into(), "Quick tile".into()),
        "dark" => ("dark_mode".into(), "Dark Mode".into(), "Quick tile".into()),
        "game" => ("sports_esports".into(), "Game Mode".into(), "Quick tile".into()),
        _ => {
            let l = cfg.launchers.iter().find(|l| l.id == id)?;
            (kind_glyph(l.kind).into(), l.name.clone(), kind_label(l.kind).into())
        }
    };
    Some(TileData {
        id: id.into(),
        glyph: glyph.into(),
        title: title.into(),
        subtitle: sub.into(),
        active: false,
        dim: false,
    })
}

fn all_ids(cfg: &Config) -> Vec<String> {
    let mut v: Vec<String> = BUILTIN.iter().map(|s| s.to_string()).collect();
    v.extend(cfg.launchers.iter().map(|l| l.id.clone()));
    v
}

fn build_tiles(cfg: &Config) -> Vec<TileData> {
    let dark = is_dark();
    let out_muted = get_mute(eRender);
    let in_muted = get_mute(eCapture);
    let mk = |id: &str, glyph: &str, title: &str, sub: &str, active: bool, dim: bool| TileData {
        id: id.into(),
        glyph: glyph.into(),
        title: title.into(),
        subtitle: sub.into(),
        active,
        dim,
    };
    cfg.layout
        .iter()
        .filter_map(|id| match id.as_str() {
            "bluetooth" => Some(mk("bluetooth", "bluetooth", "Bluetooth", "Open settings", false, true)),
            "mic" => Some(mk("mic", if in_muted { "mic_off" } else { "mic" }, "Audio input", if in_muted { "Muted" } else { "On" }, !in_muted, false)),
            "output" => Some(mk("output", if out_muted { "volume_off" } else { "volume_up" }, "Audio output", if out_muted { "Muted" } else { "Default device" }, !out_muted, false)),
            "night" => Some(mk("night", "wb_twilight", "Night Light", "Open settings", false, false)),
            "dark" => Some(mk("dark", "dark_mode", "Dark Mode", if dark { "Dark" } else { "Light" }, dark, false)),
            "game" => Some(mk("game", "sports_esports", "Game Mode", if cfg.game { "Corner off" } else { "Corner on" }, cfg.game, false)),
            other => cfg
                .launchers
                .iter()
                .find(|l| l.id == other)
                .map(|l| mk(&l.id, kind_glyph(l.kind), &l.name, kind_label(l.kind), false, false)),
        })
        .collect()
}

fn sync_tiles(m: &VecModel<TileData>, new: Vec<TileData>) {
    let same = m.row_count() == new.len()
        && (0..new.len()).all(|i| m.row_data(i).map(|r| r.id == new[i].id).unwrap_or(false));
    if same {
        // update in place so colour/shape transitions animate
        for (i, t) in new.into_iter().enumerate() {
            m.set_row_data(i, t);
        }
    } else {
        m.set_vec(new);
    }
}

// ============================================================ real notifications (Windows database)

struct RawNotif {
    id: i64,
    app: String,
    title: String,
    body: String,
    arrival: i64,
}

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Pulls the visible <text> lines out of a toast payload (title first, then body).
fn toast_texts(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("<text") {
        let after = &rest[i + 5..];
        let c = after.chars().next().unwrap_or(' ');
        if !(c == ' ' || c == '>' || c == '/') {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else { break };
        if after[..gt].ends_with('/') {
            rest = &after[gt + 1..];
            continue;
        }
        let start = gt + 1;
        let Some(end) = after[start..].find("</text>") else { break };
        let t = decode_entities(&after[start..start + end]).trim().to_string();
        if !t.is_empty() {
            out.push(t);
        }
        rest = &after[start + end + 7..];
    }
    out
}

fn payload_string(b: &[u8]) -> String {
    if b.len() >= 2 && (b[1] == 0 || (b[0] == 0xFF && b[1] == 0xFE)) {
        let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(b).to_string()
    }
}

fn app_label(id: &str) -> String {
    let base = id.split('!').next().unwrap_or(id);
    let base = base.rsplit(|c| c == '.' || c == '\\' || c == '/').next().unwrap_or(base);
    let base = base.split('_').next().unwrap_or(base);
    if base.is_empty() {
        "App".into()
    } else {
        base.to_string()
    }
}

fn rel_time(arrival: i64) -> String {
    if arrival <= 0 {
        return String::new();
    }
    let unix = arrival / 10_000_000 - 11_644_473_600;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let d = (now - unix).max(0);
    if d < 60 {
        "now".into()
    } else if d < 3600 {
        format!("{}m", d / 60)
    } else if d < 86400 {
        format!("{}h", d / 3600)
    } else {
        format!("{}d", d / 86400)
    }
}

/// Reads the newest toast notifications from Windows' own notification database.
/// Unofficial: it copies the database first and only reads the copy.
fn read_notifs() -> Result<Vec<RawNotif>, String> {
    let local = std::env::var("LOCALAPPDATA").map_err(|_| "Can't find your AppData folder".to_string())?;
    let src = PathBuf::from(local).join(r"Microsoft\Windows\Notifications\wpndatabase.db");
    if !src.exists() {
        return Err("Windows notification database not found".into());
    }
    let tmp = std::env::temp_dir().join("latteify-wpn");
    let _ = fs::create_dir_all(&tmp);
    for ext in ["", "-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{}", src.display(), ext));
        let to = tmp.join(format!("wpndatabase.db{ext}"));
        if from.exists() {
            let r = fs::copy(&from, &to);
            if ext.is_empty() {
                r.map_err(|e| format!("Can't read Windows notifications ({e})"))?;
            }
        } else {
            let _ = fs::remove_file(&to);
        }
    }
    let conn = rusqlite::Connection::open(tmp.join("wpndatabase.db")).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT n.Id, n.Payload, n.ArrivalTime, h.PrimaryId \
             FROM Notification n LEFT JOIN NotificationHandler h ON n.HandlerId = h.RecordId \
             WHERE n.Type = 'toast' ORDER BY n.ArrivalTime DESC LIMIT 80",
        )
        .map_err(|e| format!("Unexpected notification database format ({e})"))?;
    let rows = stmt
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let payload: rusqlite::types::Value = r.get(1)?;
            let arrival: Option<i64> = r.get(2)?;
            let app: Option<String> = r.get(3)?;
            Ok((id, payload, arrival.unwrap_or(0), app.unwrap_or_default()))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (id, payload, arrival, app) = row;
        let bytes: Vec<u8> = match payload {
            rusqlite::types::Value::Blob(b) => b,
            rusqlite::types::Value::Text(t) => t.into_bytes(),
            _ => continue,
        };
        let texts = toast_texts(&payload_string(&bytes));
        if texts.is_empty() {
            continue;
        }
        out.push(RawNotif {
            id,
            app: app_label(&app),
            title: texts[0].clone(),
            body: texts.get(1).cloned().unwrap_or_default(),
            arrival,
        });
    }
    Ok(out)
}

fn dismiss_ids(ids: &[i64]) {
    DISMISSED.with(|d| {
        let mut d = d.borrow_mut();
        for i in ids {
            d.insert(*i);
        }
        if d.len() > 500 {
            let mut v: Vec<i64> = d.iter().copied().collect();
            v.sort();
            let cut = v.len() - 500;
            for x in &v[..cut] {
                d.remove(x);
            }
        }
        let text: String = d.iter().map(|i| format!("{i}\n")).collect();
        let _ = fs::write(data_dir().join("dismissed.txt"), text);
    });
}

fn load_dismissed() {
    if let Ok(t) = fs::read_to_string(data_dir().join("dismissed.txt")) {
        DISMISSED.with(|d| {
            for l in t.lines() {
                if let Ok(i) = l.trim().parse::<i64>() {
                    d.borrow_mut().insert(i);
                }
            }
        });
    }
}

/// Reads notifications on a background thread, then fills the list on the UI thread.
fn request_notifs(weak: slint::Weak<Sidebar>) {
    let dismissed: HashSet<i64> = DISMISSED.with(|d| d.borrow().clone());
    std::thread::spawn(move || {
        let res = read_notifs();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            match res {
                Ok(list) => {
                    let items: Vec<Notif> = list
                        .into_iter()
                        .filter(|n| !dismissed.contains(&n.id))
                        .take(30)
                        .map(|n| Notif {
                            id: n.id.to_string().into(),
                            app: n.app.into(),
                            title: n.title.into(),
                            body: n.body.into(),
                            time: rel_time(n.arrival).into(),
                        })
                        .collect();
                    ui.set_notif_note("".into());
                    let m = ui.get_notifications();
                    if let Some(vm) = m.as_any().downcast_ref::<VecModel<Notif>>() {
                        vm.set_vec(items);
                    }
                }
                Err(e) => ui.set_notif_note(e.into()),
            }
        });
    });
}

// ============================================================ tray icon

fn tray_icon_image() -> Option<TrayImage> {
    let n = 32usize;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let (dx, dy) = (fx - 16.0, fy - 16.0);
            let a = (16.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let t = (fx + fy) / 64.0;
            let mut c = [(255.0 - 15.0 * t) as u8, (198.0 - 40.0 * t) as u8, (178.0 - 44.0 * t) as u8];
            let in_body = fx > 10.0 && fx < 21.0 && fy > 12.5 && fy < 23.0;
            let hd = ((fx - 22.0).powi(2) + (fy - 17.5).powi(2)).sqrt();
            let in_handle = hd > 2.2 && hd < 4.2 && fx > 21.0;
            let in_saucer = fy > 23.5 && fy < 25.5 && fx > 8.0 && fx < 24.0;
            if in_body || in_handle || in_saucer {
                c = [86, 31, 15];
            }
            let i = (y * n + x) * 4;
            px[i] = c[0];
            px[i + 1] = c[1];
            px[i + 2] = c[2];
            px[i + 3] = (a * 255.0) as u8;
        }
    }
    TrayImage::from_rgba(px, n as u32, n as u32).ok()
}

fn setup_tray(game: bool, auto: bool) -> Option<(tray_icon::TrayIcon, CheckMenuItem, CheckMenuItem)> {
    let open_i = MenuItem::new("Open Latteify", true, None);
    let game_i = CheckMenuItem::new("Game Mode (hot corner off)", true, game, None);
    let auto_i = CheckMenuItem::new("Start with Windows", true, auto, None);
    let quit_i = MenuItem::new("Quit", true, None);
    let sep1 = PredefinedMenuItem::separator();
    let sep2 = PredefinedMenuItem::separator();
    let menu = Menu::new();
    menu.append_items(&[&open_i, &sep1, &game_i, &auto_i, &sep2, &quit_i]).ok()?;
    let (oid, gid, aid, qid) = (
        open_i.id().clone(),
        game_i.id().clone(),
        auto_i.id().clone(),
        quit_i.id().clone(),
    );
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let cmd = if e.id == oid {
            1
        } else if e.id == gid {
            2
        } else if e.id == aid {
            3
        } else if e.id == qid {
            4
        } else {
            0
        };
        if cmd != 0 {
            if let Ok(mut q) = TRAY_CMDS.lock() {
                q.push(cmd);
            }
        }
    }));
    TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            if let Ok(mut q) = TRAY_CMDS.lock() {
                q.push(10);
            }
        }
    }));
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("Latteify")
        .with_icon(tray_icon_image()?)
        .build()
        .ok()?;
    Some((tray, game_i, auto_i))
}

// ============================================================ app state

struct App {
    cfg: Config,
    visible: bool,
    armed: bool,
    dwell: u8,
    fg_seen: bool,
    lost: u8,
    /// x, y, w, h (physical), off-screen x, dpi scale
    geo: (i32, i32, i32, i32, i32, f32),
    tiles: Rc<VecModel<TileData>>,
    edit_active: Rc<VecModel<TileData>>,
    edit_avail: Rc<VecModel<TileData>>,
    notifs: Rc<VecModel<Notif>>,
    cal: (i32, u32),
}
type Shared = Rc<RefCell<App>>;

struct Anim {
    timer: Timer,
    from: Cell<i32>,
    to: Cell<i32>,
    y: Cell<i32>,
    dur_ms: Cell<f32>,
    hide: Cell<bool>,
    t0: Cell<Instant>,
}

fn compute_geo() -> (i32, i32, i32, i32, i32, f32) {
    let dpi = (unsafe { GetDpiForSystem() } as f32 / 96.0).max(1.0);
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let mut r = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut r as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    if r.right <= r.left || r.bottom <= r.top {
        r = RECT { left: 0, top: 0, right: sw, bottom: sh };
    }
    let margin = (12.0 * dpi) as i32;
    let w = (380.0 * dpi) as i32;
    let h = (r.bottom - r.top - margin * 2).max(300);
    (r.right - w - margin, r.top + margin, w, h, sw, dpi)
}

fn sync_editor(a: &App) {
    let act: Vec<TileData> = a.cfg.layout.iter().filter_map(|id| plain_tile(id, &a.cfg)).collect();
    let avail: Vec<TileData> = all_ids(&a.cfg)
        .into_iter()
        .filter(|id| !a.cfg.layout.contains(id))
        .filter_map(|id| plain_tile(&id, &a.cfg))
        .collect();
    a.edit_active.set_vec(act);
    a.edit_avail.set_vec(avail);
}

fn apply_tr(ui: &Sidebar, c: &Config) {
    ui.set_tr_engine(c.tr_engine);
    ui.set_tr_key(c.tr_key.clone().into());
    ui.set_tr_model(c.tr_model.clone().into());
    ui.set_tr_email(c.tr_email.clone().into());
    ui.set_tr_from_name(lang_from(c.tr_from).0.into());
    ui.set_tr_to_name(lang_from(c.tr_to).0.into());
    ui.set_tr_from_idx(c.tr_from as i32);
    ui.set_tr_to_idx(c.tr_to as i32 - 1);
}

fn corner_label(ms: u32) -> String {
    format!("{:.2} s", ms as f32 / 1000.0)
}

fn refresh(ui: &Sidebar, a: &App) {
    ui.set_volume(get_volume());
    ui.set_greeting(greeting_text(&a.cfg.name).into());
    ui.set_username(a.cfg.name.clone().into());
    ui.set_uptime(uptime_text().into());
    ui.set_date_text(date_text().into());
    ui.set_show_volume(a.cfg.show_volume);
    ui.set_show_notifs(a.cfg.show_notifs);
    ui.set_dock_tab(a.cfg.dock_tab);
    ui.set_autostart(autostart_get());
    ui.set_corner_v((a.cfg.corner_ms as f32 - 150.0) / 850.0);
    ui.set_corner_label(corner_label(a.cfg.corner_ms).into());
    ui.set_anim_mode(a.cfg.anim);
    ui.global::<Motion>().set_speed(a.cfg.anim_scale());
    sync_tiles(&a.tiles, build_tiles(&a.cfg));
    sync_editor(a);
    apply_tr(ui, &a.cfg);
}

// ---- window frame handling -------------------------------------------------

/// Window procedure hook: the window never has a non-client area, so Windows has nothing
/// to draw (no title bar flash when clicking blank areas), and style changes that would
/// bring a caption or resize frame back are blocked.
unsafe extern "system" fn frame_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_NCCALCSIZE && wp.0 != 0 {
        return LRESULT(0);
    }
    if msg == WM_NCPAINT {
        return LRESULT(0);
    }
    if msg == WM_NCACTIVATE {
        return DefSubclassProc(hwnd, msg, wp, LPARAM(-1));
    }
    if msg == WM_STYLECHANGING && wp.0 as i32 == GWL_STYLE.0 {
        let ss = &mut *(lp.0 as *mut STYLESTRUCT);
        ss.styleNew &= !(WS_CAPTION.0 | WS_THICKFRAME.0);
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

fn frame_changed(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Backup: removes caption/resize styles if anything re-added them.
fn strip_frame(hwnd: HWND) {
    unsafe {
        let st = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let bad = (WS_THICKFRAME.0 | WS_CAPTION.0) as isize;
        if st & bad != 0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, st & !bad);
            frame_changed(hwnd);
        }
    }
}

fn style_window(w: i32, h: i32, dpi: f32) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), w!("latteify-panel")) {
            strip_frame(hwnd);
            let _ = SetWindowSubclass(hwnd, Some(frame_proc), 1, 0);
            // no taskbar button
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW.0 as isize);
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = ShowWindow(hwnd, SW_SHOW);
            frame_changed(hwnd);
            // rounded window corners (works on Windows 10)
            let d = (44.0 * dpi) as i32;
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
            SetWindowRgn(hwnd, rgn, true);
        }
    }
}

fn run_anim(ui: &Sidebar, anim: &Rc<Anim>, from: i32, to: i32, y: i32, ms: f32, hide: bool) {
    anim.from.set(from);
    anim.to.set(to);
    anim.y.set(y);
    anim.dur_ms.set(ms.max(1.0));
    anim.hide.set(hide);
    anim.t0.set(Instant::now());
    let a = anim.clone();
    let weak = ui.as_weak();
    anim.timer.start(TimerMode::Repeated, Duration::from_millis(15), move || {
        let Some(ui) = weak.upgrade() else { return };
        let t = (a.t0.get().elapsed().as_secs_f32() * 1000.0 / a.dur_ms.get()).min(1.0);
        let e = if a.hide.get() { t * t * t } else { 1.0 - (1.0 - t).powi(3) };
        let x = a.from.get() + ((a.to.get() - a.from.get()) as f32 * e) as i32;
        ui.window().set_position(PhysicalPosition::new(x, a.y.get()));
        if t >= 1.0 {
            a.timer.stop();
            if a.hide.get() {
                let _ = ui.hide();
                trim_memory();
            }
        }
    });
}

fn open_panel(ui: &Sidebar, app: &Shared, anim: &Rc<Anim>) {
    let (geo, scale) = {
        let mut a = app.borrow_mut();
        if a.visible {
            return;
        }
        a.visible = true;
        a.dwell = 0;
        a.fg_seen = false;
        a.lost = 0;
        a.geo = compute_geo();
        let (y, m, _) = today();
        a.cal = (y, m);
        ui.set_page(0);
        ui.set_status("".into());
        ui.set_tr_error("".into());
        ui.set_tr_dd(0);
        ui.set_lf_open(false);
        refresh(ui, &a);
        set_cal(ui, a.cal);
        (a.geo, a.cfg.anim_scale())
    };
    let (x, y, w, h, off, dpi) = geo;
    if app.borrow().cfg.show_notifs {
        request_notifs(ui.as_weak());
    }
    ui.window().set_size(PhysicalSize::new(w as u32, h as u32));
    ui.window().set_position(PhysicalPosition::new(off, y));
    let _ = ui.show();
    style_window(w, h, dpi);
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(40), move || {
        if let Some(u) = weak.upgrade() {
            u.global::<Motion>().set_shown(true);
        }
    });
    run_anim(ui, anim, off, x, y, 280.0 * scale, false);
}

fn close_panel(ui: &Sidebar, app: &Shared, anim: &Rc<Anim>) {
    let (y, off, scale) = {
        let mut a = app.borrow_mut();
        if !a.visible {
            return;
        }
        a.visible = false;
        a.armed = false;
        a.dwell = 0;
        (a.geo.1, a.geo.4, a.cfg.anim_scale())
    };
    ui.global::<Motion>().set_shown(false);
    let from = ui.window().position().x;
    run_anim(ui, anim, from, off, y, 200.0 * scale, true);
}

// ============================================================ main

fn main() {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if let Err(e) = run() {
        let _ = fs::write(std::env::temp_dir().join("latteify.log"), format!("{e}"));
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (cfg, first_run) = Config::load();
    if first_run {
        cfg.save();
    }
    let show_now = first_run || std::env::args().any(|a| a == "--show");
    load_dismissed();

    let ui = Sidebar::new()?;

    let tiles = Rc::new(VecModel::<TileData>::default());
    let edit_active = Rc::new(VecModel::<TileData>::default());
    let edit_avail = Rc::new(VecModel::<TileData>::default());
    let notifs = Rc::new(VecModel::<Notif>::default());
    ui.set_tiles(ModelRc::from(tiles.clone()));
    ui.set_edit_active(ModelRc::from(edit_active.clone()));
    ui.set_edit_avail(ModelRc::from(edit_avail.clone()));
    ui.set_notifications(ModelRc::from(notifs.clone()));

    let names_to: Vec<SharedString> = LANGS.iter().map(|l| SharedString::from(l.0)).collect();
    let mut names_from: Vec<SharedString> = vec![SharedString::from("Auto-detect")];
    names_from.extend(names_to.iter().cloned());
    ui.set_tr_langs_from(ModelRc::new(VecModel::from(names_from)));
    ui.set_tr_langs_to(ModelRc::new(VecModel::from(names_to)));

    if let Some(i) = load_img("banner.png") {
        ui.set_banner(i);
        ui.set_has_banner(true);
    }
    if let Some(i) = load_img("pfp.png") {
        ui.set_pfp(i);
        ui.set_has_pfp(true);
    }
    ui.global::<Motion>().set_speed(cfg.anim_scale());

    let (ty, tm, _) = today();
    let app: Shared = Rc::new(RefCell::new(App {
        cfg,
        visible: false,
        armed: true,
        dwell: 0,
        fg_seen: false,
        lost: 0,
        geo: compute_geo(),
        tiles,
        edit_active,
        edit_avail,
        notifs,
        cal: (ty, tm),
    }));
    let anim = Rc::new(Anim {
        timer: Timer::default(),
        from: Cell::new(0),
        to: Cell::new(0),
        y: Cell::new(0),
        dur_ms: Cell::new(1.0),
        hide: Cell::new(false),
        t0: Cell::new(Instant::now()),
    });
    let busy = Rc::new(Cell::new(false));

    // ---- basic callbacks
    ui.on_volume_changed(|v| set_volume(v));
    {
        let (weak, app, anim) = (ui.as_weak(), app.clone(), anim.clone());
        ui.on_dismiss(move || {
            if let Some(ui) = weak.upgrade() {
                close_panel(&ui, &app, &anim);
            }
        });
    }
    ui.on_power(|| {
        let _ = slint::quit_event_loop();
    });
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_refresh(move || {
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &app.borrow());
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_clear_notifications(move || {
            let Some(ui) = weak.upgrade() else { return };
            let m = ui.get_notifications();
            let ids: Vec<i64> = (0..m.row_count())
                .filter_map(|i| m.row_data(i))
                .filter_map(|n| n.id.parse::<i64>().ok())
                .collect();
            dismiss_ids(&ids);
            if let Some(vm) = m.as_any().downcast_ref::<VecModel<Notif>>() {
                vm.set_vec(vec![]);
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_notif_dismiss(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            if let Ok(n) = id.parse::<i64>() {
                dismiss_ids(&[n]);
            }
            let m = ui.get_notifications();
            let rest: Vec<Notif> = (0..m.row_count())
                .filter_map(|i| m.row_data(i))
                .filter(|n| n.id != id)
                .collect();
            if let Some(vm) = m.as_any().downcast_ref::<VecModel<Notif>>() {
                vm.set_vec(rest);
            }
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_username_changed(move |name| {
            if let Some(ui) = weak.upgrade() {
                let mut a = app.borrow_mut();
                a.cfg.name = name.to_string();
                a.cfg.save();
                ui.set_greeting(greeting_text(&a.cfg.name).into());
            }
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_section_toggled(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            match id.as_str() {
                "volume" => a.cfg.show_volume = !a.cfg.show_volume,
                "notifs" => a.cfg.show_notifs = !a.cfg.show_notifs,
                _ => {}
            }
            a.cfg.save();
            refresh(&ui, &a);
        });
    }
    {
        let app = app.clone();
        ui.on_dock_changed(move |i| {
            let mut a = app.borrow_mut();
            a.cfg.dock_tab = i.clamp(0, 2);
            a.cfg.save();
        });
    }

    // ---- general settings
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_autostart_toggled(move || {
            let Some(ui) = weak.upgrade() else { return };
            autostart_set(!autostart_get());
            ui.set_autostart(autostart_get());
            let _ = &app;
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_corner_changed(move |v| {
            let Some(ui) = weak.upgrade() else { return };
            let ms = (((150.0 + v.clamp(0.0, 1.0) * 850.0) / 50.0).round() * 50.0) as u32;
            let mut a = app.borrow_mut();
            a.cfg.corner_ms = ms.clamp(150, 1000);
            a.cfg.save();
            ui.set_corner_label(corner_label(a.cfg.corner_ms).into());
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_anim_changed(move |mode| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            a.cfg.anim = mode.clamp(0, 2);
            a.cfg.save();
            ui.global::<Motion>().set_speed(a.cfg.anim_scale());
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_reset_all(move || {
            let Some(ui) = weak.upgrade() else { return };
            autostart_set(false);
            let _ = fs::remove_file(data_dir().join("banner.png"));
            let _ = fs::remove_file(data_dir().join("pfp.png"));
            let mut a = app.borrow_mut();
            a.cfg = Config::defaults();
            a.cfg.save();
            ui.set_has_banner(false);
            ui.set_has_pfp(false);
            refresh(&ui, &a);
            ui.set_status("Everything was reset.".into());
        });
    }

    // ---- tiles
    {
        let (weak, app, anim) = (ui.as_weak(), app.clone(), anim.clone());
        ui.on_tile_clicked(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            match id.as_str() {
                "output" => toggle_mute(eRender),
                "mic" => toggle_mute(eCapture),
                "dark" => set_dark(!is_dark()),
                "game" => {
                    let mut a = app.borrow_mut();
                    a.cfg.game = !a.cfg.game;
                    a.cfg.save();
                }
                "bluetooth" => {
                    open_settings("ms-settings:bluetooth");
                    close_panel(&ui, &app, &anim);
                }
                "night" => {
                    open_settings("ms-settings:nightlight");
                    close_panel(&ui, &app, &anim);
                }
                other if other.starts_with('L') => {
                    let l = app.borrow().cfg.launchers.iter().find(|l| l.id == other).cloned();
                    if let Some(l) = l {
                        launch(&l);
                        close_panel(&ui, &app, &anim);
                    }
                }
                _ => {}
            }
            refresh(&ui, &app.borrow());
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_tile_moved(move |id, to_active, idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            let id = id.to_string();
            let old = a.cfg.layout.iter().position(|x| *x == id);
            if to_active && old.is_none() && a.cfg.layout.len() >= MAX_TILES {
                ui.set_status(format!("Active tiles are full ({MAX_TILES}). Remove one first.").into());
                return;
            }
            ui.set_status("".into());
            if let Some(o) = old {
                a.cfg.layout.remove(o);
            }
            if to_active {
                let mut ins = idx.max(0.0) as usize;
                if let Some(o) = old {
                    if o < ins {
                        ins -= 1;
                    }
                }
                let ins = ins.min(a.cfg.layout.len());
                a.cfg.layout.insert(ins, id);
            }
            a.cfg.save();
            sync_editor(&a);
            sync_tiles(&a.tiles, build_tiles(&a.cfg));
        });
    }

    // ---- launchers
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_launcher_edit(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let a = app.borrow();
            if let Some(l) = a.cfg.launchers.iter().find(|l| l.id == id.as_str()) {
                ui.set_lf_id(l.id.clone().into());
                ui.set_lf_name(l.name.clone().into());
                ui.set_lf_kind(l.kind);
                ui.set_lf_target(l.target.clone().into());
                ui.set_lf_open(true);
            }
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_launcher_save(move |id, name, kind, target| {
            let Some(ui) = weak.upgrade() else { return };
            let (name, target) = (name.trim().to_string(), target.trim().to_string());
            if name.is_empty() || target.is_empty() {
                ui.set_status("Enter a name and a target first.".into());
                return;
            }
            let mut a = app.borrow_mut();
            if id.is_empty() {
                let next = a
                    .cfg
                    .launchers
                    .iter()
                    .filter_map(|l| l.id.get(1..).and_then(|n| n.parse::<u32>().ok()))
                    .max()
                    .unwrap_or(0)
                    + 1;
                a.cfg.launchers.push(Launcher { id: format!("L{next}"), kind, name: name.clone(), target });
                ui.set_status(format!("Added {name}. Drag it into Active tiles to show it.").into());
            } else if let Some(l) = a.cfg.launchers.iter_mut().find(|l| l.id == id.as_str()) {
                l.kind = kind;
                l.name = name.clone();
                l.target = target;
                ui.set_status(format!("Saved {name}.").into());
            }
            a.cfg.save();
            sync_editor(&a);
            sync_tiles(&a.tiles, build_tiles(&a.cfg));
            ui.set_lf_open(false);
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_launcher_preset(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(p) = PRESETS.get(i.max(0) as usize) else { return };
            let mut a = app.borrow_mut();
            if a.cfg.launchers.iter().any(|l| l.target == p.2) {
                ui.set_status(format!("{} is already in your launchers.", p.0).into());
                return;
            }
            let next = a
                .cfg
                .launchers
                .iter()
                .filter_map(|l| l.id.get(1..).and_then(|n| n.parse::<u32>().ok()))
                .max()
                .unwrap_or(0)
                + 1;
            a.cfg.launchers.push(Launcher {
                id: format!("L{next}"),
                kind: p.1,
                name: p.0.to_string(),
                target: p.2.to_string(),
            });
            a.cfg.save();
            sync_editor(&a);
            ui.set_status(format!("Added {}. Drag it into Active tiles to show it.", p.0).into());
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_launcher_delete(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            let id = id.to_string();
            a.cfg.launchers.retain(|l| l.id != id);
            a.cfg.layout.retain(|x| *x != id);
            a.cfg.save();
            sync_editor(&a);
            sync_tiles(&a.tiles, build_tiles(&a.cfg));
            ui.set_lf_open(false);
            ui.set_status("Launcher removed.".into());
        });
    }
    {
        let (weak, busy) = (ui.as_weak(), busy.clone());
        ui.on_browse(move |kind| {
            let Some(ui) = weak.upgrade() else { return };
            let picked = dialog_guard(&ui, &busy, || {
                if kind == 1 {
                    rfd::FileDialog::new().pick_folder()
                } else {
                    rfd::FileDialog::new()
                        .add_filter("Apps and shortcuts", &["exe", "lnk", "bat", "cmd"])
                        .pick_file()
                }
            });
            if let Some(p) = picked {
                ui.set_lf_target(p.to_string_lossy().to_string().into());
            }
        });
    }

    // ---- profile images
    {
        let (weak, busy) = (ui.as_weak(), busy.clone());
        ui.on_pick_banner(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(p) = pick_image(&ui, &busy) {
                match process_banner(&p) {
                    Ok(()) => {
                        if let Some(i) = load_img("banner.png") {
                            ui.set_banner(i);
                            ui.set_has_banner(true);
                        }
                        ui.set_status("Banner updated".into());
                    }
                    Err(e) => ui.set_status(e.into()),
                }
            }
        });
    }
    {
        let (weak, busy) = (ui.as_weak(), busy.clone());
        ui.on_pick_pfp(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(p) = pick_image(&ui, &busy) {
                match process_pfp(&p) {
                    Ok(()) => {
                        if let Some(i) = load_img("pfp.png") {
                            ui.set_pfp(i);
                            ui.set_has_pfp(true);
                        }
                        ui.set_status("Profile photo updated".into());
                    }
                    Err(e) => ui.set_status(e.into()),
                }
            }
        });
    }

    // ---- translator
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_tr_settings_changed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            a.cfg.tr_engine = ui.get_tr_engine();
            a.cfg.tr_key = ui.get_tr_key().to_string();
            a.cfg.tr_model = ui.get_tr_model().to_string();
            a.cfg.tr_email = ui.get_tr_email().to_string();
            a.cfg.save();
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_tr_pick(move |is_from, idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            if is_from {
                a.cfg.tr_from = (idx.max(0) as usize).min(LANGS.len());
            } else {
                a.cfg.tr_to = (idx.max(0) as usize + 1).clamp(1, LANGS.len());
            }
            a.cfg.save();
            apply_tr(&ui, &a.cfg);
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_tr_swap(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            if a.cfg.tr_from == 0 {
                ui.set_tr_error("Pick a source language (not Auto-detect) to swap.".into());
                return;
            }
            let (f, t) = (a.cfg.tr_from, a.cfg.tr_to);
            a.cfg.tr_from = t;
            a.cfg.tr_to = f;
            a.cfg.save();
            apply_tr(&ui, &a.cfg);
            let (i, o) = (ui.get_tr_input(), ui.get_tr_output());
            ui.set_tr_input(o);
            ui.set_tr_output(i);
            ui.set_tr_error("".into());
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_tr_translate(move || {
            let Some(ui) = weak.upgrade() else { return };
            let text = ui.get_tr_input().to_string();
            if text.trim().is_empty() {
                return;
            }
            let engine = ui.get_tr_engine();
            let key = ui.get_tr_key().to_string();
            let model = ui.get_tr_model().to_string();
            let email = ui.get_tr_email().to_string();
            let (from, to) = {
                let mut a = app.borrow_mut();
                a.cfg.tr_engine = engine;
                a.cfg.tr_key = key.clone();
                a.cfg.tr_model = model.clone();
                a.cfg.tr_email = email.clone();
                a.cfg.save();
                (lang_from(a.cfg.tr_from), lang_from(a.cfg.tr_to))
            };
            ui.set_tr_busy(true);
            ui.set_tr_error("".into());
            let weak2 = ui.as_weak();
            std::thread::spawn(move || {
                let res = translate(engine, &key, &model, &email, &from, &to, &text);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak2.upgrade() {
                        ui.set_tr_busy(false);
                        match res {
                            Ok(t) => ui.set_tr_output(t.into()),
                            Err(e) => ui.set_tr_error(e.into()),
                        }
                    }
                });
            });
        });
    }

    // ---- calendar
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_cal_shift(move |dir| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            let (mut y, m) = a.cal;
            let mut mm = m as i32 + dir;
            if mm < 1 {
                mm = 12;
                y -= 1;
            } else if mm > 12 {
                mm = 1;
                y += 1;
            }
            a.cal = (y, mm as u32);
            set_cal(&ui, a.cal);
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_cal_today(move || {
            let Some(ui) = weak.upgrade() else { return };
            let (y, m, _) = today();
            let mut a = app.borrow_mut();
            a.cal = (y, m);
            set_cal(&ui, a.cal);
        });
    }

    // ---- system viewer sampler (only runs while that dock tab is showing)
    let perf: Rc<RefCell<Option<Perf>>> = Rc::new(RefCell::new(None));
    let sys_timer = Timer::default();
    {
        let (weak, app, perf) = (ui.as_weak(), app.clone(), perf.clone());
        sys_timer.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
            let Some(ui) = weak.upgrade() else { return };
            let vis = app.try_borrow().map(|a| a.visible).unwrap_or(false);
            if !vis || ui.get_page() != 0 || ui.get_dock_tab() != 1 {
                return;
            }
            let mut p = perf.borrow_mut();
            if p.is_none() {
                *p = Perf::new();
            }
            if let Some(pf) = p.as_mut() {
                ui.set_metrics(ModelRc::new(VecModel::from(pf.sample())));
            }
        });
    }

    // ---- tray icon
    let tray = {
        let a = app.borrow();
        setup_tray(a.cfg.game, autostart_get())
    };
    let (_tray_keep, game_i, auto_i) = match tray {
        Some((t, g, a)) => (Some(t), Some(g), Some(a)),
        None => (None, None, None),
    };
    let tickn = Cell::new(0u32);

    // ---- hot corner + click-outside-to-close (one cheap timer)
    let tick = Timer::default();
    {
        let (weak, app, anim, busy) = (ui.as_weak(), app.clone(), anim.clone(), busy.clone());
        tick.start(TimerMode::Repeated, Duration::from_millis(80), move || {
            #[derive(PartialEq)]
            enum Act {
                None,
                Open,
                Close,
            }
            let Some(ui) = weak.upgrade() else { return };
            let mut p = POINT::default();
            if unsafe { GetCursorPos(&mut p) }.is_err() {
                return;
            }
            // read every tick so the "pressed since last call" bit never goes stale
            let mouse = |vk: i32| (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8001) != 0;
            let down = mouse(VK_LBUTTON.0 as i32) || mouse(VK_RBUTTON.0 as i32);

            // commands from the tray icon / its menu
            let cmds: Vec<u8> = TRAY_CMDS.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
            if !cmds.is_empty() {
                for c in cmds {
                    match c {
                        10 => {
                            let vis = app.borrow().visible;
                            if vis {
                                close_panel(&ui, &app, &anim);
                            } else {
                                open_panel(&ui, &app, &anim);
                            }
                        }
                        1 => open_panel(&ui, &app, &anim),
                        2 => {
                            if let Some(g) = &game_i {
                                let mut a = app.borrow_mut();
                                a.cfg.game = g.is_checked();
                                a.cfg.save();
                            }
                        }
                        3 => {
                            if let Some(g) = &auto_i {
                                autostart_set(g.is_checked());
                            }
                        }
                        4 => {
                            let _ = slint::quit_event_loop();
                        }
                        _ => {}
                    }
                }
                return;
            }
            // light housekeeping: tray checkmarks + periodic notification refresh
            let n = tickn.get().wrapping_add(1);
            tickn.set(n);
            if n % 12 == 0 {
                if let (Some(g), Ok(a)) = (&game_i, app.try_borrow()) {
                    if g.is_checked() != a.cfg.game {
                        g.set_checked(a.cfg.game);
                    }
                }
            }
            if n % 125 == 0 {
                let want = app
                    .try_borrow()
                    .map(|a| a.visible && a.cfg.show_notifs)
                    .unwrap_or(false);
                if want && ui.get_page() == 0 && !ui.get_expanded() {
                    request_notifs(ui.as_weak());
                }
            }
            let act = {
                let Ok(mut a) = app.try_borrow_mut() else { return };
                if !a.visible {
                    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
                    let in_corner = p.x >= sw - 4 && p.y >= sh - 4;
                    if !in_corner {
                        a.armed = true;
                        a.dwell = 0;
                        Act::None
                    } else if a.armed && !a.cfg.game && !fullscreen_busy() {
                        a.dwell = a.dwell.saturating_add(1);
                        // dwell time from settings: quick flicks through the corner are ignored
                        let need = (((a.cfg.corner_ms + 79) / 80) as u8).max(2);
                        if a.dwell >= need { Act::Open } else { Act::None }
                    } else {
                        a.dwell = 0;
                        Act::None
                    }
                } else if busy.get() {
                    Act::None
                } else {
                    let ours = unsafe { FindWindowW(PCWSTR::null(), w!("latteify-panel")) }.ok();
                    if let Some(h) = ours {
                        strip_frame(h);
                    }
                    let fg = unsafe { GetForegroundWindow() };
                    if ours.map(|h| h == fg).unwrap_or(false) {
                        a.fg_seen = true;
                        a.lost = 0;
                    } else if a.fg_seen {
                        a.lost = a.lost.saturating_add(1);
                    }
                    let (gx, gy, gw, gh, _, _) = a.geo;
                    let inside = p.x >= gx && p.x < gx + gw && p.y >= gy && p.y < gy + gh;
                    // one click anywhere outside (or the panel losing focus) closes it
                    if (down && !inside) || a.lost >= 2 || fullscreen_busy() {
                        Act::Close
                    } else {
                        Act::None
                    }
                }
            };
            match act {
                Act::Open => open_panel(&ui, &app, &anim),
                Act::Close => close_panel(&ui, &app, &anim),
                Act::None => {}
            }
        });
    }

    if show_now {
        let (weak, app, anim) = (ui.as_weak(), app.clone(), anim.clone());
        Timer::single_shot(Duration::from_millis(150), move || {
            if let Some(ui) = weak.upgrade() {
                open_panel(&ui, &app, &anim);
            }
        });
    } else {
        Timer::single_shot(Duration::from_secs(2), trim_memory);
    }

    slint::run_event_loop_until_quit()?;
    drop(tick);
    drop(sys_timer);
    drop(_tray_keep);
    Ok(())
}
