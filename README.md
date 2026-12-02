# Latteify

Android-style quick-settings panel for Windows (Slint + Rust, software renderer).

- Open: park the cursor in the bottom-right screen corner (delay is adjustable in Customize). Disabled in fullscreen games and while Game Mode is on.
- Close: click outside, press Esc, or switch to another app. Red power button quits.
- Dock: Calendar / System / Translate tabs under the notifications
- Gear: Customize (banner, photo, name, sections, general settings, quick tiles + launchers)
- Quick tiles: up to 8 active. Drag to reorder; "New launcher" for apps, folders, websites, Roblox
- Data: %APPDATA%\Latteify (config.txt includes your Gemini key in plain text). Settings from the old "slint-sidebar" folder are copied on first launch.
- Start visible: `latteify.exe --show`
- Font: Gabarito (SIL OFL)
