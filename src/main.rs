#![windows_subsystem = "windows"]

use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, PhysicalSize, VecModel};
use std::error::Error;
use winreg::{enums::HKEY_CURRENT_USER, RegKey};
use windows::Win32::{
    Media::Audio::{
        eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
        MMDeviceEnumerator,
    },
    System::{
        Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
        SystemInformation::{GetLocalTime, GetTickCount64},
    },
    UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
};

slint::include_modules!();

// ---------- system helpers ----------

fn endpoint() -> windows::core::Result<IAudioEndpointVolume> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = e.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
    }
}

fn get_volume() -> f32 {
    endpoint()
        .and_then(|v| unsafe { v.GetMasterVolumeLevelScalar() })
        .unwrap_or(0.5)
}

fn set_volume(v: f32) {
    if let Ok(ep) = endpoint() {
        unsafe {
            let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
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

fn uptime_text() -> String {
    let secs = unsafe { GetTickCount64() } / 1000;
    format!("Up • {}h, {}m", secs / 3600, (secs % 3600) / 60)
}

fn greeting_text() -> String {
    let hour = unsafe { GetLocalTime().wHour };
    let part = match hour {
        5..=11 => "Good Morning",
        12..=17 => "Good Afternoon",
        _ => "Good Evening",
    };
    let user = std::env::var("USERNAME").unwrap_or_default();
    format!("{part}, {user}")
}

// ---------- UI glue ----------

fn refresh(ui: &Sidebar) {
    ui.set_volume(get_volume());
    ui.set_dark(is_dark());
    ui.set_greeting(greeting_text().into());
    ui.set_uptime(uptime_text().into());
}

fn place(ui: &Sidebar) {
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let scale = ui.window().scale_factor();
    let margin = (12.0 * scale) as i32;
    let w = (400.0 * scale) as i32;
    let h = sh - margin * 2 - (48.0 * scale) as i32; // leave room for the taskbar
    ui.window().set_size(PhysicalSize::new(w as u32, h as u32));
    ui.window()
        .set_position(PhysicalPosition::new(sw - w - margin, margin));
}

fn sample_notifications() -> ModelRc<Notif> {
    let n = |app: &str, title: &str, body: &str, time: &str| Notif {
        app: app.into(),
        title: title.into(),
        body: body.into(),
        time: time.into(),
    };
    ModelRc::new(VecModel::from(vec![
        n("Screenshot", "Screenshot copied to clipboard", "Saved to clipboard", "32m"),
        n("Game Mode", "Game Mode", "On - performance profile", "1h"),
    ]))
}

fn main() -> Result<(), Box<dyn Error>> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };

    let ui = Sidebar::new()?;
    ui.set_notifications(sample_notifications());
    refresh(&ui);

    ui.on_volume_changed(|v| set_volume(v));

    let weak = ui.as_weak();
    ui.on_toggle_dark(move || {
        if let Some(ui) = weak.upgrade() {
            let next = !ui.get_dark();
            set_dark(next);
            ui.set_dark(next);
        }
    });

    let weak = ui.as_weak();
    ui.on_close(move || {
        if let Some(ui) = weak.upgrade() {
            let _ = ui.hide();
        }
    });

    // Global hotkey: Ctrl+Alt+S toggles the panel. The window is created once and
    // only shown/hidden, so there is no startup cost after launch.
    let manager = GlobalHotKeyManager::new()?;
    let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyS);
    manager.register(hotkey)?;

    let weak = ui.as_weak();
    GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
        if ev.id() != hotkey.id() || ev.state() != HotKeyState::Pressed {
            return;
        }
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.window().is_visible() {
                    let _ = ui.hide();
                } else {
                    refresh(&ui); // only poll system state while opening
                    let _ = ui.show();
                    place(&ui);
                }
            }
        });
    }));

    // Starts hidden; stays alive in the background until the process is killed.
    slint::run_event_loop_until_quit()?;
    drop(manager);
    Ok(())
}
