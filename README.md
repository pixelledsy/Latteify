# slint-sidebar 0.3

Android-style quick-settings panel for Windows (Slint + Rust, software renderer).

- Open: park the cursor in the bottom-right screen corner (~0.35 s). Disabled in fullscreen games and while Game Mode is on.
- Close: click outside, press Esc, or switch to another app. Red power button quits the sidebar.
- Gear: Customize (banner, profile photo, name, quick-tile editor, launcher buttons, sections)
- Bottom bar: translator (Gemini or MyMemory), system viewer, calendar
- Launcher buttons: App / Folder / Website / Roblox (game link or id). Off until dragged into Active tiles.
- Data: %APPDATA%\slint-sidebar (config.txt includes your Gemini key in plain text)
- Start visible: `slint-sidebar.exe --show`
- Font: Gabarito (SIL OFL)
