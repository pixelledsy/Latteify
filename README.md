# Latteify

Android-style quick-settings panel for Windows (Slint + Rust, software renderer).

- Open: park the cursor in the bottom-right screen corner, or left-click the tray icon. Disabled in fullscreen games and while Game Mode is on.
- Close: click outside, press Esc, or switch to another app. Red power button / tray menu Quit exits.
- Up-arrow on the date line expands the dock (hides notifications) so the calendar / system / translator get the full height.
- Notifications: read from Windows' own notification database (unofficial). Clearing hides them in Latteify only.
- Tray: left-click toggles the panel; right-click menu has Open, Game Mode, Start with Windows, Quit.
- Icons: Material Symbols Rounded (Apache 2.0). Font: Gabarito (SIL OFL).
- Data: %APPDATA%\Latteify (config.txt includes your Gemini key in plain text).
- Start visible: `latteify.exe --show`
