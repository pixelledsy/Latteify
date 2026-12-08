# Latteify

An Android-style quick-settings panel for Windows, built with Rust and Slint using the software renderer.

[![Platform](https://img.shields.io/badge/platform-Windows-blue.svg)](https://github.com/YOUR_USERNAME/Latteify)
[![Built With](https://img.shields.io/badge/built%20with-Rust%20%2B%20Slint-orange.svg)](https://slint.rs/)
[![License](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

## Showcase

<!-- Replace with a GIF demonstrating Island vs Fade animations or a main screenshot -->
![Latteify Overview](assets/preview.gif)
Showcase also features a custom YASB bar which is not included in here.

| Latte | Matcha | Midnight |
| :---: | :---: | :---: |
| ![Latte Theme](assets/theme-latte.png) | ![Matcha Theme](assets/theme-matcha.png) | ![Midnight Theme](assets/theme-midnight.png) |

## Features

- **Popup Styles:** Switch between `Fade` and `Island` (a tab anchored to the screen edge that widens outward).
- **Theming:** Includes built-in `Latte`, `Matcha`, and `Midnight` themes, or loads external YASB / matugen `.qml` theme files.
- **Custom Backgrounds:** Supports background images with adjustable dimming, blur, and glass card borders.
- **Network Tile:** Prioritizes Ethernet over Wi-Fi; click to view connection details and switch saved Wi-Fi networks.
- **Widgets & Controls:** Up to 8 configurable quick tiles, custom launchers (icon + subtitle), built-in translator, system graphs, and calendar.
- **Software Rendered:** Runs on Slint's CPU software renderer with zero GPU context overhead.

## Getting Started

### Installation

1. Download the latest `Latteify.exe` from the [Releases](https://github.com/YOUR_USERNAME/Latteify/releases) page (or [build from source](#building-from-source)).
2. Run `Latteify.exe`. On first launch, it creates its data folder and automatically registers the `latteify://` URI scheme for your user account.
3. Open the panel by moving your cursor to the **bottom-right corner** of the screen or **left-clicking** the system tray icon.

### CLI & URI Triggers

Control Latteify from external programs, scripts, AutoHotkey, or desktop shortcuts:

| Action | CLI Flag | URI Scheme |
| :--- | :--- | :--- |
| Toggle | `Latteify.exe --toggle` | `latteify://toggle` |
| Show | `Latteify.exe --show` | `latteify://show` |
| Hide | `Latteify.exe --hide` | `latteify://hide` |
| Quit | `Latteify.exe --quit` | — |

## Tutorials

### Using Custom Themes (YASB / matugen)

All configuration files, background images, and custom themes are stored in:

```text
%APPDATA%\Latteify
