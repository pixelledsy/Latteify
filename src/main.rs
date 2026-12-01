#![windows_subsystem = "windows"]

use image::imageops::FilterType;
use slint::{
    ComponentHandle, Image, Model, ModelRc, PhysicalPosition, PhysicalSize, Rgba8Pixel,
    SharedPixelBuffer, Timer, TimerMode, VecModel,
};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{BOOL, POINT, RECT},
        Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn},
        Media::Audio::{
            eCapture, eMultimedia, eRender, EDataFlow, Endpoints::IAudioEndpointVolume,
            IMMDeviceEnumerator, MMDeviceEnumerator,
        },
        System::{
            Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
            SystemInformation::{GetLocalTime, GetTickCount64},
            Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
        },
        UI::{
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
            Shell::{
                SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE,
                QUNS_RUNNING_D3D_FULL_SCREEN,
            },
            WindowsAndMessaging::*,
        },
    },
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

slint::include_modules!();

// ============================================================ config

const FEATURES: [(&str, &str); 10] = [
    ("bluetooth", "Bluetooth"),
    ("mic", "Audio input"),
    ("output", "Audio output"),
    ("night", "Night Light"),
    ("dark", "Dark Mode"),
    ("game", "Game Mode"),
    ("network", "Network"),
    ("volume", "Volume slider"),
    ("notifs", "Notifications"),
    ("date", "Date line"),
];

struct Config {
    name: String,
    on: [bool; 10],
    game: bool, // Game Mode: hot corner disabled
}

fn data_dir() -> PathBuf {
    let d = PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into()))
        .join("slint-sidebar");
    let _ = fs::create_dir_all(&d);
    d
}

impl Config {
    fn load() -> (Config, bool) {
        let mut c = Config {
            name: std::env::var("USERNAME").unwrap_or_else(|_| "user".into()),
            on: [true; 10],
            game: false,
        };
        let Ok(txt) = fs::read_to_string(data_dir().join("config.txt")) else {
            return (c, true);
        };
        for line in txt.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k {
                    "name" => c.name = v.to_string(),
                    "game" => c.game = v == "1",
                    _ => {
                        if let Some(id) = k.strip_prefix("f.") {
                            if let Some(i) = FEATURES.iter().position(|f| f.0 == id) {
                                c.on[i] = v == "1";
                            }
                        }
                    }
                }
            }
        }
        (c, false)
    }

    fn save(&self) {
        let mut s = format!(
            "name={}\ngame={}\n",
            self.name.replace('\n', " "),
            self.game as u8
        );
        for (i, f) in FEATURES.iter().enumerate() {
            s.push_str(&format!("f.{}={}\n", f.0, self.on[i] as u8));
        }
        let _ = fs::write(data_dir().join("config.txt"), s);
    }

    fn has(&self, id: &str) -> bool {
        FEATURES
            .iter()
            .position(|f| f.0 == id)
            .map(|i| self.on[i])
            .unwrap_or(false)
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

/// True while a fullscreen game / video / presentation is in front.
fn fullscreen_busy() -> bool {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(s) => s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE,
        Err(_) => false,
    }
}

/// Drops the working set so Task Manager shows the real idle cost.
/// Pages are loaded back from RAM/cache on demand the next time the panel opens.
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

fn date_text() -> String {
    const DAYS: [&str; 7] = [
        "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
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
    // Stored at panel size (small!) instead of keeping a multi-megabyte image in RAM.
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

fn pick_file(ui: &Sidebar, busy: &Cell<bool>) -> Option<PathBuf> {
    busy.set(true);
    ui.set_pinned(false); // so the dialog isn't hidden behind the always-on-top panel
    let r = rfd::FileDialog::new()
        .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
        .pick_file();
    ui.set_pinned(true);
    busy.set(false);
    r
}

// ============================================================ app state

struct App {
    cfg: Config,
    visible: bool,
    armed: bool,
    dwell: u8,
    /// x, y, w, h (physical), off-screen x, dpi scale
    geo: (i32, i32, i32, i32, i32, f32),
    tiles: Rc<VecModel<TileData>>,
    feats: Rc<VecModel<Feature>>,
    notifs: Rc<VecModel<Notif>>,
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

fn build_tiles(cfg: &Config) -> Vec<TileData> {
    let dark = is_dark();
    let out_muted = get_mute(eRender);
    let in_muted = get_mute(eCapture);
    let t = |id: &str, glyph: &str, title: &str, sub: &str, active: bool, dim: bool| TileData {
        id: id.into(),
        glyph: glyph.into(),
        title: title.into(),
        subtitle: sub.into(),
        active,
        dim,
    };
    let mut v = Vec::new();
    if cfg.has("bluetooth") {
        v.push(t("bluetooth", "\u{E702}", "Bluetooth", "Open settings", false, true));
    }
    if cfg.has("mic") {
        v.push(t("mic", "\u{E720}", "Audio input", if in_muted { "Muted" } else { "On" }, !in_muted, false));
    }
    if cfg.has("output") {
        v.push(t("output", "\u{E767}", "Audio output", if out_muted { "Muted" } else { "Default device" }, !out_muted, false));
    }
    if cfg.has("night") {
        v.push(t("night", "\u{E706}", "Night Light", "Open settings", false, false));
    }
    if cfg.has("dark") {
        v.push(t("dark", "\u{E708}", "Dark Mode", if dark { "Dark" } else { "Light" }, dark, false));
    }
    if cfg.has("game") {
        v.push(t("game", "\u{E7FC}", "Game Mode", if cfg.game { "Corner off" } else { "Corner on" }, cfg.game, false));
    }
    if cfg.has("network") {
        v.push(t("network", "\u{E774}", "Network", "Open settings", false, false));
    }
    v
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

fn refresh(ui: &Sidebar, a: &App) {
    ui.set_volume(get_volume());
    ui.set_greeting(greeting_text(&a.cfg.name).into());
    ui.set_username(a.cfg.name.clone().into());
    ui.set_uptime(uptime_text().into());
    ui.set_date_text(date_text().into());
    ui.set_show_volume(a.cfg.has("volume"));
    ui.set_show_notifs(a.cfg.has("notifs"));
    ui.set_show_date(a.cfg.has("date"));
    sync_tiles(&a.tiles, build_tiles(&a.cfg));
}

fn style_window(w: i32, h: i32, dpi: f32) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), w!("slint-sidebar-panel")) {
            // no taskbar button
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW.0 as isize);
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = ShowWindow(hwnd, SW_SHOW);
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
    anim.dur_ms.set(ms);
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
    let geo = {
        let mut a = app.borrow_mut();
        if a.visible {
            return;
        }
        a.visible = true;
        a.dwell = 0;
        a.geo = compute_geo();
        ui.set_page(0);
        ui.set_status("".into());
        refresh(ui, &a);
        a.geo
    };
    let (x, y, w, h, off, dpi) = geo;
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
    run_anim(ui, anim, off, x, y, 280.0, false);
}

fn close_panel(ui: &Sidebar, app: &Shared, anim: &Rc<Anim>) {
    let (y, off) = {
        let mut a = app.borrow_mut();
        if !a.visible {
            return;
        }
        a.visible = false;
        a.armed = false;
        a.dwell = 0;
        (a.geo.1, a.geo.4)
    };
    ui.global::<Motion>().set_shown(false);
    let from = ui.window().position().x;
    run_anim(ui, anim, from, off, y, 200.0, true);
}

// ============================================================ main

fn main() {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if let Err(e) = run() {
        let _ = fs::write(std::env::temp_dir().join("slint-sidebar.log"), format!("{e}"));
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (cfg, first_run) = Config::load();
    if first_run {
        cfg.save();
    }
    let show_now = first_run || std::env::args().any(|a| a == "--show");

    let ui = Sidebar::new()?;

    let tiles = Rc::new(VecModel::<TileData>::default());
    let notifs = Rc::new(VecModel::from(vec![
        Notif { app: "Screenshot".into(), title: "Screenshot copied to clipboard".into(), time: "32m".into() },
        Notif { app: "Game Mode".into(), title: "On - performance profile".into(), time: "1h".into() },
    ]));
    let feats = Rc::new(VecModel::from(
        FEATURES
            .iter()
            .enumerate()
            .map(|(i, f)| Feature { id: f.0.into(), label: f.1.into(), on: cfg.on[i] })
            .collect::<Vec<_>>(),
    ));
    ui.set_tiles(ModelRc::from(tiles.clone()));
    ui.set_notifications(ModelRc::from(notifs.clone()));
    ui.set_features(ModelRc::from(feats.clone()));

    if let Some(i) = load_img("banner.png") {
        ui.set_banner(i);
        ui.set_has_banner(true);
    }
    if let Some(i) = load_img("pfp.png") {
        ui.set_pfp(i);
        ui.set_has_pfp(true);
    }

    let app: Shared = Rc::new(RefCell::new(App {
        cfg,
        visible: false,
        armed: true,
        dwell: 0,
        geo: compute_geo(),
        tiles,
        feats,
        notifs,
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

    // ---- callbacks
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
        let app = app.clone();
        ui.on_clear_notifications(move || app.borrow().notifs.set_vec(vec![]));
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
        ui.on_feature_toggled(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut a = app.borrow_mut();
            if let Some(i) = FEATURES.iter().position(|f| f.0 == id.as_str()) {
                a.cfg.on[i] = !a.cfg.on[i];
                if let Some(mut row) = a.feats.row_data(i) {
                    row.on = a.cfg.on[i];
                    a.feats.set_row_data(i, row);
                }
                a.cfg.save();
                refresh(&ui, &a);
            }
        });
    }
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
                "network" => {
                    open_settings("ms-settings:network");
                    close_panel(&ui, &app, &anim);
                }
                _ => {}
            }
            refresh(&ui, &app.borrow());
        });
    }
    {
        let (weak, busy) = (ui.as_weak(), busy.clone());
        ui.on_pick_banner(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(p) = pick_file(&ui, &busy) {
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
            if let Some(p) = pick_file(&ui, &busy) {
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
                        a.dwell += 1;
                        // ~0.35s dwell: quick flicks through the corner are ignored
                        if a.dwell >= 4 { Act::Open } else { Act::None }
                    } else {
                        a.dwell = 0;
                        Act::None
                    }
                } else if busy.get() {
                    Act::None
                } else {
                    let (gx, gy, gw, gh, _, _) = a.geo;
                    let inside = p.x >= gx && p.x < gx + gw && p.y >= gy && p.y < gy + gh;
                    let down = (unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000) != 0;
                    if (down && !inside) || fullscreen_busy() { Act::Close } else { Act::None }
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
    Ok(())
}
