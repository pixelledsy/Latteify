# slint-sidebar

Android-style quick-settings panel for Windows (Slint + Rust, software renderer).

- Open: park the cursor in the **bottom-right screen corner** for ~0.35 s
  (flicks are ignored; disabled during fullscreen games and while Game Mode is on)
- Close: click outside, press Esc, or move to another app
- Red power button: quits the sidebar
- Gear / pencil: opens Customize (banner, profile photo, name, feature toggles)
- Data lives in %APPDATA%\slint-sidebar (config.txt, banner.png, pfp.png)
- Start with the panel visible: `slint-sidebar.exe --show`
- Font: Gabarito (SIL OFL). To change it, swap the .ttf files in fonts/ and the family name in ui/sidebar.slint
