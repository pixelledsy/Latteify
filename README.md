# Latteify

Android-style quick-settings panel for Windows (Slint + Rust, software renderer).

## Open it
- Park the cursor in the bottom-right screen corner, or left-click the tray icon.
- From another program (YASB, a shortcut, a script):
  - `Latteify.exe --toggle`  /  `--show`  /  `--hide`  /  `--quit`
  - or the link `latteify://toggle`  /  `latteify://show`  /  `latteify://hide`
  (the link is registered for your user the first time Latteify runs)

## Features
- Popup style: Fade, or Island (a tab on the screen edge that widens outward).
- Themes: Latte, Matcha, Midnight, or load a YASB / matugen `.qml` theme.
- Background image with dimming and blur; cards get glass borders.
- Network tile: Ethernet first, else Wi-Fi. Tap it for details + saved Wi-Fi networks.
- Quick tiles (up to 8), launchers with icon + subtitle, translator, system graphs, calendar.
- Data: %APPDATA%\Latteify

Icons: Material Symbols Rounded (Apache 2.0). Font: Gabarito (SIL OFL).
