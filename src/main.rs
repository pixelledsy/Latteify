#![windows_subsystem = "windows"]

use image::imageops::FilterType;
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, PhysicalPosition, PhysicalSize, Rgba8Pixel,
    SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel,
};
use std::{
    cell::{Cell, RefCell},
    collections::{hash_map::DefaultHasher, HashSet, VecDeque},
    hash::{Hash, Hasher},
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::{
        atomic::{AtomicU32, AtomicU8, Ordering},
        Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use std::os::windows::process::CommandExt;
use windows::{
    core::{w, PCWSTR},
    Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState},
    Win32::{
        Foundation::{
            CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, ERROR_BUFFER_OVERFLOW, HANDLE, HMODULE, HWND,
            LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM,
        },
        Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn},
        NetworkManagement::{
            IpHelper::{
                GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
                IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_UNICAST_ADDRESS_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN},
        Media::Audio::{
            eCapture, eMultimedia, eRender, EDataFlow, Endpoints::IAudioEndpointVolume,
            IMMDeviceEnumerator, MMDeviceEnumerator, PlaySoundW, SND_ASYNC, SND_FILENAME, SND_MEMORY,
            SND_NODEFAULT,
        },
        System::{
            Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED},
            Performance::{
                PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
                PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
            },
            SystemInformation::{GetLocalTime, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{
                AttachThreadInput, CreateEventW, CreateMutexW, GetCurrentProcess, GetCurrentThreadId, OpenEventW, SetEvent,
                SetProcessWorkingSetSize, WaitForSingleObject, EVENT_MODIFY_STATE,
            },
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

static CLICK_WAV: &[u8] = include_bytes!("../assets/click.wav");
static VOLUME_WAV: &[u8] = include_bytes!("../assets/volume.wav");
static NOTIFY_WAV: &[u8] = include_bytes!("../assets/notify.wav");
static TRAY_RGBA: &[u8] = include_bytes!("../assets/tray32.rgba");

/// bit0 = click sound, bit1 = volume sound, bit2 = notification sound
static SND_ON: AtomicU8 = AtomicU8::new(0b111);
/// A custom notification .wav chosen by the user (leaked once so PlaySound can read it from memory).
/// Bumped every time the gallery reloads, so older background scans stop quietly.
static WALL_GEN: AtomicU32 = AtomicU32::new(0);
static NOTIF_CUSTOM: Mutex<Option<&'static [u8]>> = Mutex::new(None);

thread_local! {
    /// Notification ids the user cleared (never shown again).
    static DISMISSED: RefCell<HashSet<i64>> = RefCell::new(HashSet::new());
    /// Notification ids seen on the previous read (None until the first read), used to detect new arrivals.
    static SEEN: RefCell<Option<HashSet<i64>>> = RefCell::new(None);
}

// ============================================================ constants

const BUILTIN: [&str; 8] = ["bluetooth", "mic", "output", "night", "dark", "game", "network", "wallpaper"];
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

const PRESETS: [(&str, i32, &str, &str); 7] = [
    ("Screenshot", 0, "ms-screenclip:", "photo_camera"),
    ("Task Manager", 0, "taskmgr.exe", "monitoring"),
    ("Lock PC", 0, "cmd:rundll32.exe user32.dll,LockWorkStation", "lock"),
    ("Settings", 0, "ms-settings:", "settings"),
    ("Downloads", 1, "shell:Downloads", "download"),
    ("Calculator", 0, "calc.exe", "calculate"),
    ("Notepad", 0, "notepad.exe", "edit_note"),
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
    icon: String, // icon name, empty = default for the kind
    sub: String,  // subtitle, empty = default for the kind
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
    popup: i32, // 0 fade, 1 island
    theme: i32, // 0 latte, 1 matcha, 2 midnight, 3 qml file
    qml_path: String,
    bg_dim: f32,
    bg_blur: f32,
    wall_dir: String,
    snd_click: bool,
    snd_volume: bool,
    snd_notify: bool,
    notif_sound: String,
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
            popup: 0,
            theme: 0,
            qml_path: String::new(),
            bg_dim: 0.55,
            bg_blur: 0.6,
            wall_dir: String::new(),
            snd_click: true,
            snd_volume: true,
            snd_notify: true,
            notif_sound: String::new(),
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
                    if p.len() >= 4 {
                        c.launchers.push(Launcher {
                            id: p[0].into(),
                            kind: p[1].parse().unwrap_or(0),
                            name: p[2].into(),
                            target: p[3].into(),
                            icon: p.get(4).unwrap_or(&"").to_string(),
                            sub: p.get(5).unwrap_or(&"").to_string(),
                        });
                    }
                }
                "dock" => c.dock_tab = v.parse::<i32>().unwrap_or(0).clamp(0, 2),
                "corner_ms" => c.corner_ms = v.parse::<u32>().unwrap_or(350).clamp(150, 1000),
                "anim" => c.anim = v.parse::<i32>().unwrap_or(2).clamp(0, 2),
                "popup" => c.popup = v.parse::<i32>().unwrap_or(0).clamp(0, 1),
                "theme" => c.theme = v.parse::<i32>().unwrap_or(0).clamp(0, 3),
                "qml_path" => c.qml_path = v.to_string(),
                "wall_dir" => c.wall_dir = v.to_string(),
                "bg_blur" => c.bg_blur = v.parse::<f32>().unwrap_or(0.6).clamp(0.0, 1.0),
                "bg_dim" => c.bg_dim = v.parse::<f32>().unwrap_or(0.55).clamp(0.0, 0.95),
                "snd_click" => c.snd_click = v == "1",
                "snd_volume" => c.snd_volume = v == "1",
                "snd_notify" => c.snd_notify = v == "1",
                "notif_sound" => c.notif_sound = v.to_string(),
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
            s.push_str(&format!(
                "launch={}\t{}\t{}\t{}\t{}\t{}\n",
                l.id,
                l.kind,
                clean(&l.name),
                clean(&l.target),
                clean(&l.icon),
                clean(&l.sub)
            ));
        }
        s.push_str(&format!("dock={}\ncorner_ms={}\nanim={}\n", self.dock_tab, self.corner_ms, self.anim));
        s.push_str(&format!("popup={}\ntheme={}\nqml_path={}\nbg_dim={}\n", self.popup, self.theme, clean(&self.qml_path), self.bg_dim));
        s.push_str(&format!("bg_blur={}\n", self.bg_blur));
        s.push_str(&format!("wall_dir={}\n", clean(&self.wall_dir)));
        s.push_str(&format!(
            "snd_click={}\nsnd_volume={}\nsnd_notify={}\nnotif_sound={}\n",
            self.snd_click as u8,
            self.snd_volume as u8,
            self.snd_notify as u8,
            clean(&self.notif_sound)
        ));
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

fn launcher_icon(l: &Launcher) -> String {
    if l.icon.is_empty() {
        kind_glyph(l.kind).to_string()
    } else {
        l.icon.clone()
    }
}

fn launcher_sub(l: &Launcher) -> String {
    if l.sub.trim().is_empty() {
        kind_label(l.kind).to_string()
    } else {
        l.sub.clone()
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
        let cols = [[127u8, 180, 255], [199, 155, 255], [143, 214, 148], [255, 176, 103], [106, 209, 209]];
        let wave = |i: usize| -> Image { wave_image(&self.hist[i], cols[i]) };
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
        let mk = |name: &str, sub: String, value: String, c: Color, b: Image| Metric {
            name: name.into(),
            sub: sub.into(),
            value: value.into(),
            color: c,
            wave: b,
        };
        vec![
            mk(
                "CPU",
                if self.mhz > 0 { format!("Base {:.2} GHz", self.mhz as f64 / 1000.0) } else { "Processor".into() },
                pct(cpu),
                Color::from_rgb_u8(127, 180, 255),
                wave(0),
            ),
            mk(
                "Memory",
                format!("{:.1} / {:.1} GB", used, total),
                format!("{:.0}%", mem_pct),
                Color::from_rgb_u8(199, 155, 255),
                wave(1),
            ),
            mk("Disk", "Active time".into(), pct(disk), Color::from_rgb_u8(143, 214, 148), wave(2)),
            mk("Network", "Send + receive".into(), net_txt, Color::from_rgb_u8(255, 176, 103), wave(3)),
            mk("GPU", "3D engine".into(), pct(gpu), Color::from_rgb_u8(106, 209, 209), wave(4)),
        ]
    }
}

// ============================================================ colour themes

#[derive(Clone, Copy)]
struct Rgba(u8, u8, u8, u8);

const WHITE: Rgba = Rgba(255, 255, 255, 255);
const BLACK: Rgba = Rgba(0, 0, 0, 255);

impl Rgba {
    fn hex(h: u32) -> Rgba {
        Rgba((h >> 16) as u8, (h >> 8) as u8, h as u8, 255)
    }
    fn a(self, a: f32) -> Rgba {
        Rgba(self.0, self.1, self.2, (a.clamp(0.0, 1.0) * 255.0) as u8)
    }
    fn mix(self, o: Rgba, t: f32) -> Rgba {
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
        Rgba(m(self.0, o.0), m(self.1, o.1), m(self.2, o.2), 255)
    }
    fn col(self) -> Color {
        Color::from_argb_u8(self.3, self.0, self.1, self.2)
    }
}

#[derive(Clone, Copy)]
struct Palette {
    bg_top: Rgba,
    bg_bottom: Rgba,
    surface: Rgba,
    container: Rgba,
    container_dim: Rgba,
    container_hi: Rgba,
    stroke: Rgba,
    primary: Rgba,
    primary_hi: Rgba,
    primary_lo: Rgba,
    on_primary: Rgba,
    primary_soft: Rgba,
    text: Rgba,
    muted: Rgba,
    danger: Rgba,
}

fn premade(i: i32) -> Palette {
    let h = Rgba::hex;
    let stroke = Rgba(255, 255, 255, 16);
    match i {
        1 => Palette {
            bg_top: h(0x1f2a21),
            bg_bottom: h(0x121a14),
            surface: h(0x18221b),
            container: h(0x26332b),
            container_dim: h(0x1d281f),
            container_hi: h(0x32423a),
            stroke,
            primary: h(0xa9d38a),
            primary_hi: h(0xc4e6a9),
            primary_lo: h(0x8dbd6c),
            on_primary: h(0x1c3a0e),
            primary_soft: h(0xd8efc5),
            text: h(0xe4ece0),
            muted: h(0x9bab99),
            danger: h(0xa8322b),
        },
        2 => Palette {
            bg_top: h(0x1c2233),
            bg_bottom: h(0x10141f),
            surface: h(0x161b29),
            container: h(0x242b40),
            container_dim: h(0x1b2133),
            container_hi: h(0x313955),
            stroke,
            primary: h(0xaac7ff),
            primary_hi: h(0xc6d9ff),
            primary_lo: h(0x8fb2f5),
            on_primary: h(0x0a305f),
            primary_soft: h(0xd6e3ff),
            text: h(0xe3e6f0),
            muted: h(0x98a1b9),
            danger: h(0xa8322b),
        },
        _ => Palette {
            bg_top: h(0x2a201d),
            bg_bottom: h(0x171110),
            surface: h(0x211a17),
            container: h(0x2e2522),
            container_dim: h(0x251d1a),
            container_hi: h(0x3c312d),
            stroke,
            primary: h(0xffb5a0),
            primary_hi: h(0xffc6b2),
            primary_lo: h(0xff9f86),
            on_primary: h(0x561f0f),
            primary_soft: h(0xffdbd0),
            text: h(0xf4e4de),
            muted: h(0xa8948d),
            danger: h(0xb3261e),
        },
    }
}

fn quoted(s: &str) -> Option<String> {
    let a = s.find('"')?;
    let b = s[a + 1..].find('"')?;
    Some(s[a + 1..a + 1 + b].to_string())
}

fn parse_hex(h: &str) -> Option<Rgba> {
    let h = h.trim().trim_start_matches('#');
    let n = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(Rgba::hex(n)),
        8 => Some(Rgba((n >> 16) as u8, (n >> 8) as u8, n as u8, (n >> 24) as u8)), // #AARRGGBB
        _ => None,
    }
}

fn parse_qml_color(v: &str) -> Option<Rgba> {
    let v = v.trim().trim_end_matches(',').trim();
    if let Some(rest) = v.strip_prefix("Qt.alpha(") {
        let base = parse_hex(&quoted(rest)?)?;
        let after = &rest[rest.find(',')? + 1..];
        let num = after.trim().trim_end_matches(')').trim();
        let alpha: f32 = num.parse().ok()?;
        return Some(base.a(alpha));
    }
    parse_hex(&quoted(v)?)
}

/// Reads the `colors { ... }` block of a YASB / matugen theme file.
fn palette_from_qml(text: &str) -> Option<Palette> {
    let start = text.find("colors")?;
    let open = start + text[start..].find('{')?;
    let mut depth = 0i32;
    let mut end = text.len();
    for (i, ch) in text[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    let mut m = std::collections::HashMap::new();
    for line in text[open + 1..end].lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        if let Some(c) = parse_qml_color(v) {
            m.insert(k.trim().to_string(), c);
        }
    }
    let g = |k: &str| m.get(k).copied();
    let accent = g("accent")?;
    let bg = g("background")?;
    let txt = g("text")?;
    let bg2 = g("backgroundSecondary").unwrap_or_else(|| bg.mix(WHITE, 0.05));
    let card = g("card").unwrap_or_else(|| bg2.mix(WHITE, 0.04));
    let ctrl = g("control").unwrap_or_else(|| card.mix(WHITE, 0.07));
    let border = g("border").or(g("cardBorder")).unwrap_or(WHITE);
    let on_acc = g("textOnAccent").unwrap_or(Rgba(24, 20, 20, 255));
    let sec = g("textSecondary").unwrap_or_else(|| txt.mix(bg, 0.35));
    let crit = g("critical").unwrap_or(Rgba(255, 180, 171, 255));
    Some(Palette {
        bg_top: bg2,
        bg_bottom: bg,
        surface: bg.mix(bg2, 0.5),
        container: card,
        container_dim: bg.mix(card, 0.5),
        container_hi: ctrl,
        stroke: border.a(0.35),
        primary: accent,
        primary_hi: accent.mix(WHITE, 0.22),
        primary_lo: accent.mix(BLACK, 0.08),
        on_primary: on_acc,
        primary_soft: accent.mix(WHITE, 0.6),
        text: txt,
        muted: sec,
        danger: crit.mix(BLACK, 0.55),
    })
}

fn load_palette(cfg: &Config) -> Palette {
    if cfg.theme == 3 && !cfg.qml_path.is_empty() {
        if let Ok(t) = fs::read_to_string(&cfg.qml_path) {
            if let Some(p) = palette_from_qml(&t) {
                return p;
            }
        }
    }
    premade(if cfg.theme == 3 { 0 } else { cfg.theme.clamp(0, 2) })
}

fn apply_palette(ui: &Sidebar, p: &Palette, glass: bool) {
    let t = ui.global::<Theme>();
    // with a background image the cards turn slightly translucent
    let (c, cd, ch, sf) = if glass {
        (p.container.a(0.78), p.container_dim.a(0.66), p.container_hi.a(0.88), p.surface.a(0.94))
    } else {
        (p.container, p.container_dim, p.container_hi, p.surface)
    };
    t.set_bg_top(p.bg_top.col());
    t.set_bg_bottom(p.bg_bottom.col());
    t.set_surface(sf.col());
    t.set_container(c.col());
    t.set_container_dim(cd.col());
    t.set_container_hi(ch.col());
    t.set_stroke(if glass { Rgba(255, 255, 255, 48).col() } else { p.stroke.col() });
    t.set_primary(p.primary.col());
    t.set_primary_hi(p.primary_hi.col());
    t.set_primary_lo(p.primary_lo.col());
    t.set_on_primary(p.on_primary.col());
    t.set_primary_soft(p.primary_soft.col());
    t.set_text(p.text.col());
    t.set_muted(p.muted.col());
    t.set_danger(p.danger.col());
}

// ============================================================ sounds

fn play_mem(bytes: &'static [u8]) {
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(bytes.as_ptr() as *const u16),
            HMODULE::default(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

fn play_click() {
    if SND_ON.load(Ordering::Relaxed) & 1 != 0 {
        play_mem(CLICK_WAV);
    }
}

fn play_volume() {
    if SND_ON.load(Ordering::Relaxed) & 2 != 0 {
        play_mem(VOLUME_WAV);
    }
}

fn play_notify() {
    if SND_ON.load(Ordering::Relaxed) & 4 == 0 {
        return;
    }
    let custom = NOTIF_CUSTOM.lock().ok().and_then(|g| *g);
    play_mem(custom.unwrap_or(NOTIFY_WAV));
}

fn apply_sound_flags(c: &Config) {
    let v = (c.snd_click as u8) | ((c.snd_volume as u8) << 1) | ((c.snd_notify as u8) << 2);
    SND_ON.store(v, Ordering::Relaxed);
}

/// Loads a user-chosen notification sound (.wav only, max 4 MB). Empty path = built-in chime.
fn set_notif_sound(path: &str) -> Result<(), String> {
    let mut slot = NOTIF_CUSTOM.lock().map_err(|_| "sound lock".to_string())?;
    if path.is_empty() {
        *slot = None;
        return Ok(());
    }
    let bytes = fs::read(path).map_err(|e| format!("Can't read that file ({e})"))?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("That sound is too large (max 4 MB).".into());
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Only .wav files work for notification sounds.".into());
    }
    let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    *slot = Some(leaked);
    Ok(())
}

// ============================================================ background image

fn process_background(src: &Path) -> Result<(), String> {
    let img = image::open(src).map_err(|e| e.to_string())?;
    // Stored small on purpose: it saves memory and the upscale acts as a soft blur.
    let out = img.resize_to_fill(190, 500, FilterType::Triangle).to_rgba8();
    out.save(data_dir().join("background.png")).map_err(|e| e.to_string())?;
    // a second, blurred copy: the "Blur" slider cross-fades between the two
    let blurred = image::imageops::blur(&out, 7.0);
    blurred.save(data_dir().join("background_blur.png")).map_err(|e| e.to_string())
}

// ============================================================ system graph (wave)

fn wave_image(hist: &VecDeque<f32>, c: [u8; 3]) -> Image {
    const W: usize = 240;
    const H: usize = 92;
    let mut pts = vec![0.0f32; 40usize.saturating_sub(hist.len())];
    pts.extend(hist.iter().copied());
    while pts.len() < 40 {
        pts.push(0.0);
    }
    let yat = |x: f32| -> f32 {
        let t = x / (W as f32 - 1.0) * 39.0;
        let i = (t.floor() as usize).min(38);
        let f = t - i as f32;
        let sm = (1.0 - (f * std::f32::consts::PI).cos()) * 0.5;
        pts[i] + (pts[i + 1] - pts[i]) * sm
    };
    let mut buf = vec![0u8; W * H * 4];
    for x in 0..W {
        let v = yat(x as f32).clamp(0.0, 1.0);
        let top = (H as f32 - 8.0) - v * (H as f32 - 20.0);
        for y in 0..H {
            let fy = y as f32 + 0.5;
            let dist = fy - top;
            let mut a = 0.0f32;
            if dist >= 0.0 {
                let k = (dist / (H as f32 - top)).clamp(0.0, 1.0);
                a = 0.42 * (1.0 - k) + 0.03;
            }
            let line = (1.7 - dist.abs()).clamp(0.0, 1.0);
            let alpha = a.max(line);
            if alpha <= 0.0 {
                continue;
            }
            let i = (y * W + x) * 4;
            buf[i] = c[0];
            buf[i + 1] = c[1];
            buf[i + 2] = c[2];
            buf[i + 3] = (alpha * 255.0) as u8;
        }
    }
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&buf, W as u32, H as u32))
}

// ============================================================ wallpaper gallery

fn list_images(dir: &Path, out: &mut Vec<PathBuf>, depth: u8) {
    if depth > 6 || out.len() >= 600 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            list_images(&p, out, depth + 1);
        } else if let Some(ext) = p.extension().and_then(|x| x.to_str()) {
            if ["png", "jpg", "jpeg", "webp"].contains(&ext.to_lowercase().as_str()) {
                out.push(p);
            }
        }
    }
}

/// Small rounded thumbnail, cached on disk so the next opening is instant.
fn make_thumb(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let meta = fs::metadata(path).ok()?;
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    meta.len().hash(&mut h);
    meta.modified().ok().hash(&mut h);
    let cache = data_dir().join("thumbs");
    let _ = fs::create_dir_all(&cache);
    let file = cache.join(format!("{:016x}.png", h.finish()));
    if let Ok(img) = image::open(&file) {
        let r = img.to_rgba8();
        return Some((r.width(), r.height(), r.into_raw()));
    }
    let img = image::open(path).ok()?;
    let t = img.thumbnail(260, 146);
    let mut out = t.resize_to_fill(260, 146, FilterType::Triangle).to_rgba8();
    round_corners(&mut out, 20.0);
    let _ = out.save(&file);
    Some((out.width(), out.height(), out.into_raw()))
}

fn current_wallpaper() -> String {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Control Panel\Desktop")
        .and_then(|k| k.get_value::<String, _>("WallPaper"))
        .unwrap_or_default()
}

/// Sets the wallpaper in "Fill" mode.
fn set_wallpaper(path: &str) -> Result<(), String> {
    if let Ok((k, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Control Panel\Desktop") {
        let _ = k.set_value("WallpaperStyle", &"10");
        let _ = k.set_value("TileWallpaper", &"0");
    }
    let w = wide(path);
    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(w.as_ptr() as *mut c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    }
    .map_err(|e| e.to_string())
}

fn clear_walls(ui: &Sidebar) {
    WALL_GEN.fetch_add(1, Ordering::Relaxed);
    let m = ui.get_walls();
    if let Some(vm) = m.as_any().downcast_ref::<VecModel<WallItem>>() {
        vm.set_vec(vec![]);
    }
}

type ThumbBatch = Vec<(String, u32, u32, Vec<u8>)>;

fn push_walls(weak: slint::Weak<Sidebar>, batch: ThumbBatch, current: String, gen: u32) {
    let _ = slint::invoke_from_event_loop(move || {
        if WALL_GEN.load(Ordering::Relaxed) != gen {
            return;
        }
        let Some(ui) = weak.upgrade() else { return };
        let m = ui.get_walls();
        if let Some(vm) = m.as_any().downcast_ref::<VecModel<WallItem>>() {
            for (path, w, h, px) in batch {
                let img = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&px, w, h));
                let name = Path::new(&path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                let cur = path.eq_ignore_ascii_case(&current);
                vm.push(WallItem { path: path.into(), name: name.into(), thumb: img, current: cur });
            }
        }
    });
}

/// Scans the folder (subfolders included) and fills the gallery progressively.
fn request_walls(weak: slint::Weak<Sidebar>, dir: String) {
    let gen = WALL_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                let m = ui.get_walls();
                if let Some(vm) = m.as_any().downcast_ref::<VecModel<WallItem>>() {
                    vm.set_vec(vec![]);
                }
                ui.set_wall_busy(true);
            }
        });
    }
    std::thread::spawn(move || {
        let mut files = Vec::new();
        list_images(Path::new(&dir), &mut files, 0);
        files.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        files.truncate(150);
        let total = files.len();
        let current = current_wallpaper();
        {
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_wall_count(total as i32);
                }
            });
        }
        let mut batch: ThumbBatch = Vec::new();
        for (i, f) in files.iter().enumerate() {
            if WALL_GEN.load(Ordering::Relaxed) != gen {
                return; // a newer scan replaced this one
            }
            if let Some((w, h, px)) = make_thumb(f) {
                batch.push((f.to_string_lossy().to_string(), w, h, px));
            }
            if batch.len() >= 6 || i + 1 == total {
                push_walls(weak.clone(), std::mem::take(&mut batch), current.clone(), gen);
            }
        }
        let _ = slint::invoke_from_event_loop(move || {
            if WALL_GEN.load(Ordering::Relaxed) == gen {
                if let Some(ui) = weak.upgrade() {
                    ui.set_wall_busy(false);
                }
            }
        });
    });
}

// ============================================================ network (Ethernet + Wi-Fi)

#[derive(Clone, Default)]
struct NetInfo {
    eth_up: bool,
    eth_name: String,
    eth_bps: u64,
    eth_ip: String,
    wifi_present: bool,
    wifi_on: bool,
    wifi_ssid: String,
    wifi_signal: u8,
}

struct WifiNet {
    ssid: String,
    signal: u8,
    secured: bool,
    saved: bool,
    connected: bool,
}

thread_local! {
    static NET: RefCell<NetInfo> = RefCell::new(NetInfo::default());
}

fn speed_text(bps: u64) -> String {
    if bps == 0 {
        "n/a".into()
    } else if bps >= 1_000_000_000 {
        let g = bps as f64 / 1e9;
        if (g - g.round()).abs() < 0.05 {
            format!("{:.0} Gbps", g)
        } else {
            format!("{:.1} Gbps", g)
        }
    } else {
        format!("{} Mbps", bps / 1_000_000)
    }
}

fn fmt_rate(b: f64) -> String {
    if b >= 1_048_576.0 {
        format!("{:.1} MB/s", b / 1_048_576.0)
    } else {
        format!("{:.0} KB/s", b / 1024.0)
    }
}

fn wifi_icon(sig: u8) -> &'static str {
    if sig >= 75 {
        "network_wifi"
    } else if sig >= 50 {
        "network_wifi_3_bar"
    } else if sig >= 25 {
        "network_wifi_2_bar"
    } else {
        "network_wifi_1_bar"
    }
}

/// icon, title, subtitle, active, dim  (Ethernet has priority over Wi-Fi)
fn net_tile(n: &NetInfo) -> (String, String, String, bool, bool) {
    if n.eth_up {
        ("lan".into(), "Ethernet".into(), format!("Connected • {}", speed_text(n.eth_bps)), true, false)
    } else if !n.wifi_ssid.is_empty() {
        (wifi_icon(n.wifi_signal).into(), "Wi-Fi".into(), n.wifi_ssid.clone(), true, false)
    } else if n.wifi_present {
        if n.wifi_on {
            ("network_wifi".into(), "Wi-Fi".into(), "Not connected".into(), false, true)
        } else {
            ("wifi_off".into(), "Wi-Fi".into(), "Off".into(), false, true)
        }
    } else {
        ("lan".into(), "Network".into(), "Not connected".into(), false, true)
    }
}

unsafe fn first_ipv4(mut ua: *const IP_ADAPTER_UNICAST_ADDRESS_LH) -> String {
    while !ua.is_null() {
        let u = &*ua;
        let sa = u.Address.lpSockaddr;
        if !sa.is_null() && (*sa).sa_family == AF_INET {
            let sin = sa as *const SOCKADDR_IN;
            let raw = (*sin).sin_addr.S_un.S_addr;
            let ip = std::net::Ipv4Addr::from(u32::from_be(raw));
            if !ip.is_link_local() {
                return ip.to_string();
            }
        }
        ua = u.Next;
    }
    String::new()
}

fn read_adapters(info: &mut NetInfo) {
    unsafe {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 16384u32;
        let mut buf = vec![0u8; size as usize];
        let mut ret = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        );
        if ret == ERROR_BUFFER_OVERFLOW.0 {
            buf = vec![0u8; size as usize];
            ret = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            );
        }
        if ret != 0 {
            return;
        }
        let mut best: Option<(bool, String, u64, String)> = None;
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = &*p;
            let up = a.OperStatus == IfOperStatusUp;
            if a.IfType == 71 {
                info.wifi_present = true;
            }
            if a.IfType == 6 && up {
                let name = a.FriendlyName.to_string().unwrap_or_default();
                let lower = name.to_lowercase();
                let virt = ["vethernet", "vmware", "virtualbox", "hyper-v", "bluetooth", "loopback"]
                    .iter()
                    .any(|v| lower.contains(v));
                if !virt {
                    let gw = !a.FirstGatewayAddress.is_null();
                    let ip = first_ipv4(a.FirstUnicastAddress as *const IP_ADAPTER_UNICAST_ADDRESS_LH);
                    let better = match &best {
                        None => true,
                        Some(b) => gw && !b.0,
                    };
                    if better {
                        best = Some((gw, name, a.TransmitLinkSpeed, ip));
                    }
                }
            }
            p = a.Next;
        }
        if let Some((_, name, bps, ip)) = best {
            info.eth_up = true;
            info.eth_name = name;
            info.eth_bps = bps;
            info.eth_ip = ip;
        }
    }
}

fn netsh(args: &str) -> String {
    Command::new("netsh")
        .raw_arg(args)
        .creation_flags(0x0800_0000)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

/// (connected network name, signal %). Matches the English output of `netsh wlan show interfaces`.
fn wifi_connection() -> (String, u8) {
    let out = netsh("wlan show interfaces");
    let (mut ssid, mut signal, mut connected) = (String::new(), 0u8, false);
    for line in out.lines() {
        let Some((k, v)) = line.trim().split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("SSID") {
            ssid = v.to_string();
        } else if k.eq_ignore_ascii_case("State") {
            connected = v.eq_ignore_ascii_case("connected");
        } else if k.eq_ignore_ascii_case("Signal") {
            signal = v.trim_end_matches('%').trim().parse().unwrap_or(0);
        }
    }
    if connected {
        (ssid, signal)
    } else {
        (String::new(), 0)
    }
}

fn wifi_profiles() -> Vec<String> {
    netsh("wlan show profiles")
        .lines()
        .filter_map(|l| {
            if !l.starts_with(char::is_whitespace) {
                return None;
            }
            let (_, v) = l.split_once(':')?;
            let v = v.trim();
            if v.is_empty() {
                None
            } else {
                Some(v.to_string())
            }
        })
        .collect()
}

fn wifi_networks(current: &str) -> Vec<WifiNet> {
    let profiles = wifi_profiles();
    let out = netsh("wlan show networks mode=bssid");
    let mut nets: Vec<WifiNet> = Vec::new();
    for line in out.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("SSID ") {
            if let Some((num, name)) = rest.split_once(':') {
                let n = num.trim();
                if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                    nets.push(WifiNet {
                        ssid: name.trim().to_string(),
                        signal: 0,
                        secured: false,
                        saved: false,
                        connected: false,
                    });
                    continue;
                }
            }
        }
        if let Some(n) = nets.last_mut() {
            if let Some((_, v)) = t.split_once(':') {
                let v = v.trim();
                if let Some(pct) = v.strip_suffix('%') {
                    if let Ok(x) = pct.trim().parse::<u8>() {
                        n.signal = n.signal.max(x);
                    }
                } else {
                    let u = v.to_uppercase();
                    if u.contains("WPA") || u.contains("WEP") || u.contains("RSN") || u.contains("SAE") {
                        n.secured = true;
                    }
                }
            }
        }
    }
    // hidden networks have an empty name; merge duplicates
    let mut merged: Vec<WifiNet> = Vec::new();
    for n in nets.into_iter().filter(|n| !n.ssid.is_empty()) {
        if let Some(m) = merged.iter_mut().find(|m| m.ssid == n.ssid) {
            m.signal = m.signal.max(n.signal);
            m.secured |= n.secured;
        } else {
            merged.push(n);
        }
    }
    for n in &mut merged {
        n.saved = profiles.iter().any(|p| *p == n.ssid);
        n.connected = !current.is_empty() && n.ssid == current;
    }
    merged.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.saved.cmp(&a.saved))
            .then(b.signal.cmp(&a.signal))
    });
    merged
}

fn first_line(s: &str) -> String {
    s.lines().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("No response from Windows").to_string()
}

fn wifi_connect(ssid: &str) -> Result<(), String> {
    if ssid.contains('"') {
        return Err("Unsupported network name".into());
    }
    let out = netsh(&format!("wlan connect name=\"{}\"", ssid));
    if out.to_lowercase().contains("success") {
        Ok(())
    } else {
        Err(first_line(&out))
    }
}

fn wifi_disconnect() -> Result<(), String> {
    let out = netsh("wlan disconnect");
    if out.to_lowercase().contains("success") {
        Ok(())
    } else {
        Err(first_line(&out))
    }
}

fn wifi_forget(ssid: &str) -> Result<(), String> {
    if ssid.contains('"') {
        return Err("Unsupported network name".into());
    }
    let out = netsh(&format!("wlan delete profile name=\"{}\"", ssid));
    if out.to_lowercase().contains("deleted") {
        Ok(())
    } else {
        Err(first_line(&out))
    }
}

fn wifi_radio_state() -> Option<bool> {
    let radios = Radio::GetRadiosAsync().ok()?.get().ok()?;
    for r in radios {
        if r.Kind().ok()? == RadioKind::WiFi {
            return Some(r.State().ok()? == RadioState::On);
        }
    }
    None
}

fn wifi_radio_set(on: bool) -> Result<(), String> {
    let access = Radio::RequestAccessAsync()
        .map_err(|e| e.to_string())?
        .get()
        .map_err(|e| e.to_string())?;
    if access != RadioAccessStatus::Allowed {
        return Err("Windows blocked access to the Wi-Fi radio".into());
    }
    let radios = Radio::GetRadiosAsync()
        .map_err(|e| e.to_string())?
        .get()
        .map_err(|e| e.to_string())?;
    let want = if on { RadioState::On } else { RadioState::Off };
    for r in radios {
        if r.Kind().map_err(|e| e.to_string())? == RadioKind::WiFi {
            let st = r
                .SetStateAsync(want)
                .map_err(|e| e.to_string())?
                .get()
                .map_err(|e| e.to_string())?;
            if st != RadioAccessStatus::Allowed {
                return Err("Windows refused to change the Wi-Fi radio".into());
            }
            return Ok(());
        }
    }
    Err("No Wi-Fi radio found".into())
}

fn gather_net(scan: bool) -> (NetInfo, Vec<WifiNet>) {
    let mut info = NetInfo::default();
    read_adapters(&mut info);
    let mut list = Vec::new();
    if info.wifi_present {
        let (ssid, sig) = wifi_connection();
        info.wifi_ssid = ssid;
        info.wifi_signal = sig;
        info.wifi_on = wifi_radio_state().unwrap_or(true);
        if scan && info.wifi_on {
            list = wifi_networks(&info.wifi_ssid);
        }
    }
    (info, list)
}

fn apply_net_to_ui(ui: &Sidebar, n: &NetInfo, rows: Option<Vec<WifiNet>>) {
    let (icon, title, sub, _, _) = net_tile(n);
    ui.set_net_icon(icon.into());
    ui.set_net_title(title.into());
    ui.set_net_sub(sub.into());
    ui.set_eth_present(n.eth_up);
    ui.set_eth_name(n.eth_name.clone().into());
    ui.set_eth_speed(speed_text(n.eth_bps).into());
    ui.set_eth_ip(if n.eth_ip.is_empty() { "n/a".into() } else { n.eth_ip.clone() }.into());
    ui.set_wifi_present(n.wifi_present);
    ui.set_wifi_on(n.wifi_on);
    if let Some(list) = rows {
        let items: Vec<WifiRow> = list
            .into_iter()
            .map(|w| WifiRow {
                icon: wifi_icon(w.signal).into(),
                sub: if w.connected {
                    "Connected".into()
                } else if w.saved {
                    "Saved".into()
                } else {
                    "Not saved".into()
                },
                ssid: w.ssid.into(),
                secured: w.secured,
                saved: w.saved,
                connected: w.connected,
            })
            .collect();
        ui.set_wifi_rows(ModelRc::new(VecModel::from(items)));
    }
}

/// Reads network state on a background thread, then updates the tile and the popup.
fn request_net(weak: slint::Weak<Sidebar>, scan: bool, msg: Option<String>) {
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (info, list) = gather_net(scan);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            NET.with(|n| *n.borrow_mut() = info.clone());
            // update the quick tile in place
            let m = ui.get_tiles();
            if let Some(vm) = m.as_any().downcast_ref::<VecModel<TileData>>() {
                for i in 0..vm.row_count() {
                    if let Some(mut t) = vm.row_data(i) {
                        if t.id == "network" {
                            let (g, title, sub, act, dim) = net_tile(&info);
                            t.glyph = g.into();
                            t.title = title.into();
                            t.subtitle = sub.into();
                            t.active = act;
                            t.dim = dim;
                            vm.set_row_data(i, t);
                        }
                    }
                }
            }
            apply_net_to_ui(&ui, &info, if scan { Some(list) } else { None });
            if let Some(m) = msg {
                ui.set_net_msg(m.into());
            }
            ui.set_net_busy(false);
        });
    });
}

/// Live Ethernet / network throughput (only sampled while the popup is open).
struct NetMon {
    q: isize,
    recv: isize,
    sent: isize,
}

impl NetMon {
    fn new() -> Option<NetMon> {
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
            let recv = add(w!("\\Network Interface(*)\\Bytes Received/sec"));
            let sent = add(w!("\\Network Interface(*)\\Bytes Sent/sec"));
            let _ = PdhCollectQueryData(q);
            Some(NetMon { q, recv, sent })
        }
    }
    fn sample(&mut self) -> (f64, f64) {
        unsafe {
            let _ = PdhCollectQueryData(self.q);
        }
        (pdh_sum(self.recv).unwrap_or(0.0), pdh_sum(self.sent).unwrap_or(0.0))
    }
}

// ============================================================ window focus + control from outside

/// Windows only lets the foreground app take focus; borrow its input queue briefly so the
/// panel really becomes the active window (otherwise typing can go nowhere).
fn focus_panel() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), w!("latteify-panel")) {
            let fg = GetForegroundWindow();
            let cur = GetCurrentThreadId();
            let fg_thread = if fg == HWND::default() { 0 } else { GetWindowThreadProcessId(fg, None) };
            let attach = fg_thread != 0 && fg_thread != cur;
            if attach {
                let _ = AttachThreadInput(cur, fg_thread, true);
            }
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if attach {
                let _ = AttachThreadInput(cur, fg_thread, false);
            }
        }
    }
}

const CMD_EVENTS: [&str; 4] = [
    "Local\\Latteify.Show",
    "Local\\Latteify.Hide",
    "Local\\Latteify.Toggle",
    "Local\\Latteify.Quit",
];

fn create_cmd_events() -> Vec<HANDLE> {
    CMD_EVENTS
        .iter()
        .map(|n| unsafe { CreateEventW(None, false, false, PCWSTR(wide(n).as_ptr())).unwrap_or_default() })
        .collect()
}

/// A second launch (or a launcher widget) tells the running instance what to do.
fn signal_cmd(code: u8) {
    let idx = match code {
        1 => 0,
        5 => 1,
        4 => 3,
        _ => 2,
    };
    unsafe {
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide(CMD_EVENTS[idx]).as_ptr())) {
            let _ = SetEvent(h);
            let _ = CloseHandle(h);
        }
    }
}

/// 1 show, 5 hide, 10 toggle, 4 quit. Accepts `--toggle` style flags and `latteify://toggle` links.
fn parse_cmd(args: &[String]) -> Option<u8> {
    for a in args {
        let l = a.to_lowercase();
        match l.as_str() {
            "--show" | "--open" => return Some(1),
            "--hide" | "--close" => return Some(5),
            "--toggle" => return Some(10),
            "--quit" | "--exit" => return Some(4),
            _ => {}
        }
        if let Some(rest) = l.strip_prefix("latteify:") {
            let r = rest.trim_matches('/');
            return Some(match r {
                "show" | "open" => 1,
                "hide" | "close" => 5,
                "quit" | "exit" => 4,
                _ => 10,
            });
        }
    }
    None
}

/// Registers latteify:// for the current user (no admin needed) so launchers can open it.
fn register_uri_scheme() {
    let Ok(exe) = std::env::current_exe() else { return };
    if let Ok((k, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\Classes\latteify") {
        let _ = k.set_value("", &"URL:Latteify");
        let _ = k.set_value("URL Protocol", &"");
        if let Ok((c, _)) = k.create_subkey(r"shell\open\command") {
            let _ = c.set_value("", &format!("\"{}\" \"%1\"", exe.display()));
        }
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
    focus_panel();
    r
}

/// Folder a file dialog should open in. Starting somewhere ordinary (last used folder, else Pictures)
/// avoids Windows' slow "Home / Quick access" view, which stays blank for a second or two.
fn start_dir() -> PathBuf {
    if let Ok(t) = fs::read_to_string(data_dir().join("lastdir.txt")) {
        let p = PathBuf::from(t.trim());
        if p.is_dir() {
            return p;
        }
    }
    let home = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default());
    let pics = home.join("Pictures");
    if pics.is_dir() {
        pics
    } else {
        home
    }
}

fn remember_dir(p: &Path) {
    let d = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
    let _ = fs::write(data_dir().join("lastdir.txt"), d.to_string_lossy().as_bytes());
}

fn dlg() -> rfd::FileDialog {
    rfd::FileDialog::new().set_directory(start_dir())
}

fn dlg_file(name: &str, exts: &[&str]) -> Option<PathBuf> {
    let r = dlg().add_filter(name, exts).pick_file();
    if let Some(p) = &r {
        remember_dir(p);
    }
    r
}

fn dlg_folder() -> Option<PathBuf> {
    let r = dlg().pick_folder();
    if let Some(p) = &r {
        remember_dir(p);
    }
    r
}

fn pick_image(ui: &Sidebar, busy: &Cell<bool>) -> Option<PathBuf> {
    dialog_guard(ui, busy, || dlg_file("Images", &["png", "jpg", "jpeg", "webp"]))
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
        "network" => ("lan".into(), "Network".into(), "Quick tile".into()),
        "wallpaper" => ("wallpaper".into(), "Wallpaper".into(), "Quick tile".into()),
        _ => {
            let l = cfg.launchers.iter().find(|l| l.id == id)?;
            (launcher_icon(l), l.name.clone(), launcher_sub(l))
        }
    };
    Some(TileData {
        id: id.into(),
        glyph: glyph.into(),
        title: title.into(),
        subtitle: sub.into(),
        active: false,
        dim: false,
        custom: id.starts_with('L'),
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
        custom: false,
    };
    cfg.layout
        .iter()
        .filter_map(|id| match id.as_str() {
            "bluetooth" => Some(mk("bluetooth", "bluetooth", "Bluetooth", "Open settings", false, true)),
            "mic" => Some(mk("mic", if in_muted { "mic_off" } else { "mic" }, "Audio input", if in_muted { "Muted" } else { "On" }, !in_muted, false)),
            "output" => Some(mk("output", if out_muted { "volume_off" } else { "volume_up" }, "Audio output", if out_muted { "Muted" } else { "Default device" }, !out_muted, false)),
            "night" => Some(mk("night", "wb_twilight", "Night Light", "Open settings", false, false)),
            "dark" => Some(mk("dark", "dark_mode", "Dark Mode", if dark { "Dark" } else { "Light" }, dark, false)),
            "wallpaper" => Some(mk(
                "wallpaper",
                "wallpaper",
                "Wallpaper",
                if cfg.wall_dir.is_empty() { "Choose a folder" } else { "Open gallery" },
                false,
                false,
            )),
            "network" => {
                let n = NET.with(|n| n.borrow().clone());
                let (g, t, sub, act, dim) = net_tile(&n);
                Some(mk("network", &g, &t, &sub, act, dim))
            }
            "game" => Some(mk("game", "sports_esports", "Game Mode", if cfg.game { "Corner off" } else { "Corner on" }, cfg.game, false)),
            other => cfg
                .launchers
                .iter()
                .find(|l| l.id == other)
                .map(|l| {
                    let mut t = mk(&l.id, &launcher_icon(l), &l.name, &launcher_sub(l), false, false);
                    t.custom = true;
                    t
                }),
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

/// Last-modified time of Windows' notification database (cheap way to notice new notifications).
fn wpn_mtime() -> Option<SystemTime> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let base = PathBuf::from(local).join(r"Microsoft\Windows\Notifications\wpndatabase.db");
    let a = fs::metadata(&base).and_then(|m| m.modified()).ok();
    let wal = PathBuf::from(format!("{}-wal", base.display()));
    let b = fs::metadata(&wal).and_then(|m| m.modified()).ok();
    a.max(b)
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
                    let ids: HashSet<i64> = items.iter().filter_map(|n| n.id.parse::<i64>().ok()).collect();
                    let mut ring = false;
                    SEEN.with(|s| {
                        let mut s = s.borrow_mut();
                        if let Some(prev) = s.as_ref() {
                            if ids.iter().any(|i| !prev.contains(i)) {
                                ring = true;
                            }
                        }
                        *s = Some(ids);
                    });
                    if ring {
                        play_notify();
                    }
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
    TrayImage::from_rgba(TRAY_RGBA.to_vec(), 32, 32).ok()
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
    palette: Palette,
    island: bool,
    focus_tries: u8,
    slint_active: Option<bool>,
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

fn compute_geo(island: bool) -> (i32, i32, i32, i32, i32, f32) {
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
    let margin_r = if island { 0 } else { margin };
    (r.right - w - margin_r, r.top + margin, w, h, sw, dpi)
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
    ui.set_theme_index(a.cfg.theme);
    ui.set_qml_name(qml_name(&a.cfg).into());
    ui.set_popup_style(a.cfg.popup);
    ui.set_snd_click(a.cfg.snd_click);
    ui.set_snd_volume(a.cfg.snd_volume);
    ui.set_snd_notify(a.cfg.snd_notify);
    ui.set_bg_dim(a.cfg.bg_dim);
    ui.set_bg_blur(a.cfg.bg_blur);
    ui.set_wall_dir(a.cfg.wall_dir.clone().into());
    ui.set_notif_sound_name(
        Path::new(&a.cfg.notif_sound)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
            .into(),
    );
    apply_palette(ui, &a.palette, ui.get_has_bg());
    sync_tiles(&a.tiles, build_tiles(&a.cfg));
    sync_editor(a);
    apply_tr(ui, &a.cfg);
}

fn qml_name(c: &Config) -> String {
    if c.theme == 3 {
        Path::new(&c.qml_path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    }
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
    // Stray Alt / menu keystrokes must never trigger the system "ding".
    if msg == WM_SYSCHAR {
        return LRESULT(0);
    }
    if msg == WM_MENUCHAR {
        return LRESULT(1 << 16);
    }
    if msg == WM_SYSCOMMAND && (wp.0 & 0xFFF0) == 0xF100 {
        return LRESULT(0);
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

fn style_window(w: i32, h: i32, dpi: f32, island: bool) {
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
            // island: the right side is pushed past the screen edge so those corners are square
            let rgn = if island {
                CreateRoundRectRgn(0, 0, w + d, h + 1, d, d)
            } else {
                CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d)
            };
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

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn ease_out_back(t: f32) -> f32 {
    let c1 = 1.70158f32;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

fn set_region(l: i32, t: i32, r: i32, b: i32, d: i32) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), w!("latteify-panel")) {
            let rgn = CreateRoundRectRgn(l, t, r, b, d, d);
            SetWindowRgn(hwnd, rgn, true);
        }
    }
}

/// "Island" popup: the window stays put and its visible shape grows out of the screen corner
/// (width first, height a beat later, slight spring), like a dynamic island attached to the edge.
fn run_island(ui: &Sidebar, anim: &Rc<Anim>, w: i32, h: i32, dpi: f32, ms: f32, opening: bool) {
    anim.dur_ms.set(ms.max(1.0));
    anim.hide.set(!opening);
    anim.t0.set(Instant::now());
    let a = anim.clone();
    let weak = ui.as_weak();
    let d = (44.0 * dpi) as i32;
    let tab_w = 26.0 * dpi;
    let tab_h = 64.0 * dpi;
    anim.timer.start(TimerMode::Repeated, Duration::from_millis(15), move || {
        let Some(ui) = weak.upgrade() else { return };
        let t = (a.t0.get().elapsed().as_secs_f32() * 1000.0 / a.dur_ms.get()).min(1.0);
        let p = if a.hide.get() { 1.0 - t } else { t };
        // no bounce: the tab widens first, then grows to full height
        let ew = ease_out_cubic((p * 1.35).min(1.0));
        let eh = ease_out_cubic(((p - 0.05) / 0.95).clamp(0.0, 1.0));
        let cw = tab_w + (w as f32 - tab_w) * ew;
        let ch = tab_h + (h as f32 - tab_h) * eh;
        set_region((w as f32 - cw) as i32, (h as f32 - ch) as i32, w + d, h + 1, d);
        if t >= 1.0 {
            a.timer.stop();
            if a.hide.get() {
                let _ = ui.hide();
                trim_memory();
            } else {
                set_region(0, 0, w + d, h + 1, d);
            }
        }
    });
}

fn open_panel(ui: &Sidebar, app: &Shared, anim: &Rc<Anim>) {
    let (geo, scale, island) = {
        let mut a = app.borrow_mut();
        if a.visible {
            return;
        }
        a.visible = true;
        a.dwell = 0;
        a.fg_seen = false;
        a.lost = 0;
        a.focus_tries = 0;
        a.slint_active = None;
        let island = a.cfg.popup == 1;
        a.island = island;
        a.geo = compute_geo(island);
        let (y, m, _) = today();
        a.cal = (y, m);
        ui.set_page(0);
        ui.set_status("".into());
        ui.set_tr_error("".into());
        ui.set_tr_dd(0);
        ui.set_lf_open(false);
        refresh(ui, &a);
        set_cal(ui, a.cal);
        (a.geo, a.cfg.anim_scale(), island)
    };
    let (x, y, w, h, off, dpi) = geo;
    if app.borrow().cfg.show_notifs {
        request_notifs(ui.as_weak());
    }
    request_net(ui.as_weak(), false, None);
    ui.global::<Motion>().set_island(island);
    ui.window().set_size(PhysicalSize::new(w as u32, h as u32));
    ui.window().set_position(PhysicalPosition::new(if island { x } else { off }, y));
    let _ = ui.show();
    style_window(w, h, dpi, island);
    focus_panel();
    let delay = if island { 160 } else { 40 };
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(delay), move || {
        if let Some(u) = weak.upgrade() {
            u.global::<Motion>().set_shown(true);
        }
    });
    if island {
        let d = (44.0 * dpi) as i32;
        let tab_w = (26.0 * dpi) as i32;
        let tab_h = (64.0 * dpi) as i32;
        set_region(w - tab_w, h - tab_h, w + d, h + 1, d); // start as a small tab on the screen edge
        run_island(ui, anim, w, h, dpi, 420.0 * scale, true);
    } else {
        run_anim(ui, anim, off, x, y, 280.0 * scale, false);
    }
}

fn close_panel(ui: &Sidebar, app: &Shared, anim: &Rc<Anim>) {
    let (y, off, scale, island, w, h, dpi) = {
        let mut a = app.borrow_mut();
        if !a.visible {
            return;
        }
        a.visible = false;
        a.armed = false;
        a.dwell = 0;
        (a.geo.1, a.geo.4, a.cfg.anim_scale(), a.island, a.geo.2, a.geo.3, a.geo.5)
    };
    ui.global::<Motion>().set_shown(false);
    clear_walls(ui); // thumbnails are not kept in memory while the panel is hidden
    if island {
        run_island(ui, anim, w, h, dpi, 260.0 * scale, false);
    } else {
        let from = ui.window().position().x;
        run_anim(ui, anim, from, off, y, 200.0 * scale, true);
    }
}

// ============================================================ main

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = parse_cmd(&args);
    // Only one Latteify runs; launching it again (or a launcher widget) just sends a command to it.
    let _single = unsafe { CreateMutexW(None, false, w!("Local\\Latteify.Singleton")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        signal_cmd(cmd.unwrap_or(1));
        return;
    }
    register_uri_scheme();
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if let Err(e) = run(cmd) {
        let _ = fs::write(std::env::temp_dir().join("latteify.log"), format!("{e}"));
    }
}

fn run(cmd: Option<u8>) -> Result<(), Box<dyn std::error::Error>> {
    let (cfg, first_run) = Config::load();
    if first_run {
        cfg.save();
    }
    let show_now = first_run || matches!(cmd, Some(1) | Some(10));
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
    ui.set_walls(ModelRc::new(VecModel::<WallItem>::default()));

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

    let palette = load_palette(&cfg);
    apply_sound_flags(&cfg);
    let _ = set_notif_sound(&cfg.notif_sound);
    if let Some(i) = load_img("background.png") {
        ui.set_bg_image(i);
        ui.set_has_bg(true);
        if let Some(b) = load_img("background_blur.png") {
            ui.set_bg_blur_image(b);
        }
    }
    ui.set_bg_dim(cfg.bg_dim);
    ui.set_bg_blur(cfg.bg_blur);
    apply_palette(&ui, &palette, ui.get_has_bg());
    let island0 = cfg.popup == 1;
    ui.global::<Sfx>().on_click(|| play_click());
    ui.global::<Sfx>().on_volume(|| play_volume());

    let (ty, tm, _) = today();
    let app: Shared = Rc::new(RefCell::new(App {
        cfg,
        visible: false,
        armed: true,
        dwell: 0,
        fg_seen: false,
        lost: 0,
        geo: compute_geo(island0),
        tiles,
        edit_active,
        edit_avail,
        notifs,
        cal: (ty, tm),
        palette,
        island: false,
        focus_tries: 0,
        slint_active: None,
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
            a.palette = premade(0);
            apply_sound_flags(&a.cfg);
            let _ = set_notif_sound("");
            let _ = fs::remove_file(data_dir().join("background.png"));
            let _ = fs::remove_file(data_dir().join("background_blur.png"));
            ui.set_has_bg(false);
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
                "wallpaper" => {
                    let dir = app.borrow().cfg.wall_dir.clone();
                    ui.set_wall_dir(dir.clone().into());
                    ui.set_wall_msg("".into());
                    ui.set_page(3);
                    if !dir.is_empty() {
                        request_walls(ui.as_weak(), dir);
                    }
                }
                "network" => {
                    ui.set_net_msg("".into());
                    ui.set_net_open(true);
                    ui.set_net_busy(true);
                    request_net(ui.as_weak(), true, None);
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
                ui.set_lf_icon(l.icon.clone().into());
                ui.set_lf_sub(l.sub.clone().into());
                ui.set_lf_open(true);
            }
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_launcher_save(move |id, name, kind, target, icon, sub| {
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
                a.cfg.launchers.push(Launcher {
                    id: format!("L{next}"),
                    kind,
                    name: name.clone(),
                    target,
                    icon: icon.to_string(),
                    sub: sub.trim().to_string(),
                });
                ui.set_status(format!("Added {name}. Drag it into Active tiles to show it.").into());
            } else if let Some(l) = a.cfg.launchers.iter_mut().find(|l| l.id == id.as_str()) {
                l.kind = kind;
                l.name = name.clone();
                l.target = target;
                l.icon = icon.to_string();
                l.sub = sub.trim().to_string();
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
                icon: p.3.to_string(),
                sub: String::new(),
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
                    dlg_folder()
                } else {
                    dlg_file("Apps and shortcuts", &["exe", "lnk", "bat", "cmd"])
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
    let netmon: Rc<RefCell<Option<NetMon>>> = Rc::new(RefCell::new(None));
    let sys_timer = Timer::default();
    {
        let (weak, app, perf, netmon) = (ui.as_weak(), app.clone(), perf.clone(), netmon.clone());
        sys_timer.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
            let Some(ui) = weak.upgrade() else { return };
            let vis = app.try_borrow().map(|a| a.visible).unwrap_or(false);
            if vis && ui.get_net_open() {
                let mut m = netmon.borrow_mut();
                if m.is_none() {
                    *m = NetMon::new();
                }
                if let Some(nm) = m.as_mut() {
                    let (d, u) = nm.sample();
                    ui.set_eth_down(fmt_rate(d).into());
                    ui.set_eth_up(fmt_rate(u).into());
                }
            }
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

    // ---- appearance (themes, background) and sounds
    {
        let app = app.clone();
        ui.on_popup_changed(move |m| {
            let mut a = app.borrow_mut();
            a.cfg.popup = m.clamp(0, 1);
            a.cfg.save();
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_theme_pick(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            let want = i.clamp(0, 3);
            if want == 3 {
                let ok = fs::read_to_string(&a.cfg.qml_path).ok().and_then(|t| palette_from_qml(&t)).is_some();
                if !ok {
                    ui.set_status("Load a .qml theme file first (button below).".into());
                    return;
                }
            }
            a.cfg.theme = want;
            a.cfg.save();
            a.palette = load_palette(&a.cfg);
            ui.set_theme_index(want);
            apply_palette(&ui, &a.palette, ui.get_has_bg());
        });
    }
    {
        let (weak, app, busy) = (ui.as_weak(), app.clone(), busy.clone());
        ui.on_theme_qml(move || {
            let Some(ui) = weak.upgrade() else { return };
            let picked = dialog_guard(&ui, &busy, || dlg_file("QML theme", &["qml"]));
            let Some(path) = picked else { return };
            match fs::read_to_string(&path).ok().and_then(|t| palette_from_qml(&t)) {
                Some(p) => {
                    let mut a = app.borrow_mut();
                    a.cfg.theme = 3;
                    a.cfg.qml_path = path.to_string_lossy().to_string();
                    a.cfg.save();
                    a.palette = p;
                    ui.set_theme_index(3);
                    ui.set_qml_name(qml_name(&a.cfg).into());
                    apply_palette(&ui, &a.palette, ui.get_has_bg());
                    ui.set_status("Theme loaded from your file.".into());
                }
                None => ui.set_status("That file has no colors { } block with accent, background and text.".into()),
            }
        });
    }
    {
        let (weak, app, busy) = (ui.as_weak(), app.clone(), busy.clone());
        ui.on_bg_pick(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(p) = pick_image(&ui, &busy) {
                match process_background(&p) {
                    Ok(()) => {
                        if let Some(i) = load_img("background.png") {
                            ui.set_bg_image(i);
                            if let Some(b) = load_img("background_blur.png") {
                                ui.set_bg_blur_image(b);
                            }
                            ui.set_has_bg(true);
                            apply_palette(&ui, &app.borrow().palette, true);
                            ui.set_status("Background set".into());
                        }
                    }
                    Err(e) => ui.set_status(e.into()),
                }
            }
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_bg_clear(move || {
            let Some(ui) = weak.upgrade() else { return };
            let _ = fs::remove_file(data_dir().join("background.png"));
            let _ = fs::remove_file(data_dir().join("background_blur.png"));
            ui.set_has_bg(false);
            apply_palette(&ui, &app.borrow().palette, false);
            ui.set_status("Background removed".into());
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_bg_blur_changed(move |v| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            a.cfg.bg_blur = v.clamp(0.0, 1.0);
            a.cfg.save();
            ui.set_bg_blur(a.cfg.bg_blur);
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_bg_dim_changed(move |v| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            a.cfg.bg_dim = v.clamp(0.0, 0.95);
            a.cfg.save();
            ui.set_bg_dim(a.cfg.bg_dim);
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_sound_toggled(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            match id.as_str() {
                "click" => a.cfg.snd_click = !a.cfg.snd_click,
                "volume" => a.cfg.snd_volume = !a.cfg.snd_volume,
                "notify" => a.cfg.snd_notify = !a.cfg.snd_notify,
                _ => {}
            }
            a.cfg.save();
            apply_sound_flags(&a.cfg);
            ui.set_snd_click(a.cfg.snd_click);
            ui.set_snd_volume(a.cfg.snd_volume);
            ui.set_snd_notify(a.cfg.snd_notify);
        });
    }
    {
        let (weak, app, busy) = (ui.as_weak(), app.clone(), busy.clone());
        ui.on_notif_sound_pick(move || {
            let Some(ui) = weak.upgrade() else { return };
            let picked = dialog_guard(&ui, &busy, || dlg_file("WAV sound", &["wav"]));
            let Some(path) = picked else { return };
            let ps = path.to_string_lossy().to_string();
            match set_notif_sound(&ps) {
                Ok(()) => {
                    let mut a = app.borrow_mut();
                    a.cfg.notif_sound = ps;
                    a.cfg.save();
                    ui.set_notif_sound_name(
                        path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default().into(),
                    );
                    play_notify(); // preview
                }
                Err(e) => ui.set_status(e.into()),
            }
        });
    }
    {
        let (weak, app) = (ui.as_weak(), app.clone());
        ui.on_notif_sound_clear(move || {
            let Some(ui) = weak.upgrade() else { return };
            let _ = set_notif_sound("");
            let mut a = app.borrow_mut();
            a.cfg.notif_sound = String::new();
            a.cfg.save();
            ui.set_notif_sound_name("".into());
            play_notify(); // preview
        });
    }

    // ---- wallpaper gallery
    {
        let (weak, app, busy) = (ui.as_weak(), app.clone(), busy.clone());
        ui.on_wall_pick_dir(move || {
            let Some(ui) = weak.upgrade() else { return };
            let picked = dialog_guard(&ui, &busy, dlg_folder);
            let Some(dir) = picked else { return };
            let ds = dir.to_string_lossy().to_string();
            {
                let mut a = app.borrow_mut();
                a.cfg.wall_dir = ds.clone();
                a.cfg.save();
            }
            ui.set_wall_dir(ds.clone().into());
            ui.set_wall_msg("".into());
            request_walls(ui.as_weak(), ds);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_wall_set(move |path| {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_wall_msg("Applying...".into());
            let (w2, path) = (ui.as_weak(), path.to_string());
            std::thread::spawn(move || {
                let res = set_wallpaper(&path);
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = w2.upgrade() else { return };
                    match res {
                        Ok(()) => {
                            ui.set_wall_msg("Wallpaper changed".into());
                            let m = ui.get_walls();
                            if let Some(vm) = m.as_any().downcast_ref::<VecModel<WallItem>>() {
                                for i in 0..vm.row_count() {
                                    if let Some(mut it) = vm.row_data(i) {
                                        let now = it.path.as_str().eq_ignore_ascii_case(&path);
                                        if it.current != now {
                                            it.current = now;
                                            vm.set_row_data(i, it);
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => ui.set_wall_msg(format!("Couldn't change it: {e}").into()),
                    }
                });
            });
        });
    }

    // ---- network popup actions
    {
        let weak = ui.as_weak();
        ui.on_net_open_settings(move || {
            let _ = &weak;
            open_settings("ms-settings:network");
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_wifi_toggle(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_net_busy(true);
            ui.set_net_msg("Switching Wi-Fi...".into());
            let w2 = ui.as_weak();
            std::thread::spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let on = wifi_radio_state().unwrap_or(true);
                let msg = match wifi_radio_set(!on) {
                    Ok(()) => {
                        std::thread::sleep(Duration::from_millis(2500));
                        if on { "Wi-Fi turned off".to_string() } else { "Wi-Fi turned on".to_string() }
                    }
                    Err(e) => {
                        open_settings("ms-settings:network-wifi");
                        format!("Couldn't switch Wi-Fi from here ({e}). Opened Windows settings instead.")
                    }
                };
                request_net(w2, !on, Some(msg));
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_wifi_connect(move |ssid| {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_net_busy(true);
            ui.set_net_msg(format!("Connecting to {ssid}...").into());
            let (w2, ssid) = (ui.as_weak(), ssid.to_string());
            std::thread::spawn(move || {
                let msg = match wifi_connect(&ssid) {
                    Ok(()) => {
                        std::thread::sleep(Duration::from_millis(3000));
                        format!("Connected to {ssid}")
                    }
                    Err(e) => format!("Couldn't connect: {e}"),
                };
                request_net(w2, true, Some(msg));
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_wifi_disconnect(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_net_busy(true);
            let w2 = ui.as_weak();
            std::thread::spawn(move || {
                let msg = match wifi_disconnect() {
                    Ok(()) => {
                        std::thread::sleep(Duration::from_millis(1500));
                        "Disconnected".to_string()
                    }
                    Err(e) => format!("Couldn't disconnect: {e}"),
                };
                request_net(w2, true, Some(msg));
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_wifi_forget(move |ssid| {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_net_busy(true);
            let (w2, ssid) = (ui.as_weak(), ssid.to_string());
            std::thread::spawn(move || {
                let msg = match wifi_forget(&ssid) {
                    Ok(()) => format!("Forgot {ssid}"),
                    Err(e) => format!("Couldn't forget {ssid}: {e}"),
                };
                request_net(w2, true, Some(msg));
            });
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
    let cmd_events = create_cmd_events();
    let last_wpn: Cell<Option<SystemTime>> = Cell::new(None);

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

            // commands from other programs (Latteify.exe --toggle / latteify://toggle)
            for (i, h) in cmd_events.iter().enumerate() {
                if unsafe { WaitForSingleObject(*h, 0) } == WAIT_OBJECT_0 {
                    if let Ok(mut q) = TRAY_CMDS.lock() {
                        q.push([1u8, 5, 10, 4][i]);
                    }
                }
            }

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
                        5 => close_panel(&ui, &app, &anim),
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
            // every ~3 s: has Windows written a new notification? (just a file-time check)
            if n % 38 == 0 {
                let want = app
                    .try_borrow()
                    .map(|a| a.cfg.show_notifs || a.cfg.snd_notify)
                    .unwrap_or(false);
                if want {
                    let m = wpn_mtime();
                    if m != last_wpn.get() {
                        last_wpn.set(m);
                        request_notifs(ui.as_weak());
                    }
                }
            }
            if n % 125 == 0 {
                let vis = app.try_borrow().map(|a| a.visible).unwrap_or(false);
                if vis {
                    request_net(ui.as_weak(), false, None);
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
            let mut sync_active: Option<bool> = None;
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
                    let is_fg = ours.map(|h| h == fg).unwrap_or(false);
                    if a.slint_active != Some(is_fg) {
                        a.slint_active = Some(is_fg);
                        sync_active = Some(is_fg);
                    }
                    if is_fg {
                        a.fg_seen = true;
                        a.lost = 0;
                    } else if a.fg_seen {
                        a.lost = a.lost.saturating_add(1);
                    } else if a.focus_tries < 6 && n % 3 == 0 {
                        // the panel never became the active window: try again a few times
                        a.focus_tries += 1;
                        focus_panel();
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
            // tell Slint whether the panel really is the active window, so text boxes accept typing
            if let Some(v) = sync_active {
                ui.window().dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(v));
            }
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
