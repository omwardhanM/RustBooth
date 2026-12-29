# <img src="assets/icons/rustbooth-256.png" width="40" height="40" align="left" /> RustBooth

[![GitHub Release](https://img.shields.io/github/v/release/omwardhanM/RustBooth?include_prereleases&label=GitHub%20Release)](https://github.com/omwardhanM/RustBooth/releases)
[![CI](https://github.com/omwardhanM/RustBooth/actions/workflows/ci.yml/badge.svg)](https://github.com/omwardhanM/RustBooth/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/omwardhanM/RustBooth?label=License)](LICENSE)

A fast, lightweight virtual webcam app for **Linux** (`x86_64` and `aarch64`), written in Rust as a small standalone **AppImage** (~21 MB).

RustBooth sits between your physical webcam and your video-call apps (Chrome, Chromium, Firefox, WhatsApp Web, and more). Blur your background, swap it for a solid color or custom photo, or mirror/flip your video — all processed privately on your own computer.

## Quick Start

1. **Launch RustBooth** and pick your webcam under **Camera** (your real webcam stays off until needed).
2. **Choose a background** under **Background** — keep **Original**, add **Blur**, pick a **Solid Color**, or select/drop a backdrop **Image**.
3. **Click `Start`** and select **`RustBooth Virtual Camera`** in your browser or video-call app.

## Highlights

- **Private & Local**: Everything runs on your computer — no accounts, no cloud, and no video frames ever leave your device.
- **Easy on Battery & CPU**: Your physical webcam (and its LED) stays completely off until you turn on **Preview** or a video call actually uses the virtual camera.
- **Background Effects**: Smooth background blur (`0–100%`), 4 solid color presets plus a custom color picker, and 4 built-in photo backdrops (`Office`, `Home`, `Studio`, `Nature`) or your own image with its own independent blur slider.
- **Color & Lighting**: Real-time **Radiance** (balanced brightness + contrast lift), **Brightness**, **Contrast**, **Saturation**, and **Warmth** sliders with 4 one-click presets (`Natural`, `Bright`, `Warm`, `B&W`).
- **Simple Controls**: Clean `Background`, `Color`, `Camera`, `Settings`, and `About` tabs with **Light** and **Dark** themes, mirror/flip switches, adjustable **UI Scale** (`75%–175%`), optional rounded window corners, and a **system tray** icon with a live status dot.
- **Lightweight & Portable**: Ships as a single ~21 MB AppImage with no bloated runtime bundled. Place an empty `rustbooth.conf` beside the AppImage to keep settings portable; otherwise they are saved in your standard config folder.
- **Works with Any Webcam Ratio**: Automatically preserves framing for 16:9, 4:3, and other camera aspect ratios.

## Supported Formats

- **Custom Background Images**: PNG, JPEG, WebP
- **Browsers & Apps**: Chrome, Chromium, Firefox, WhatsApp Web, and desktop apps that support PipeWire cameras *(plus optional `v4l2loopback` support for older V4L2-only apps)*

## Installation

Prebuilt AppImages are published on [GitHub Releases](https://github.com/omwardhanM/RustBooth/releases) with `.zsync` update files and `SHA256SUMS.txt` checksums (requires `glibc 2.39+`, e.g., Ubuntu 24.04+, Debian 13+, Linux Mint 22+, Fedora, or Arch).

| Platform | Package | Download |
| --- | --- | --- |
| **Linux** *(x86_64)* | **AppImage** | [`RustBooth-x86_64.AppImage`](https://github.com/omwardhanM/RustBooth/releases) |
| **Linux** *(aarch64 / ARM64)* | **AppImage** | [`RustBooth-aarch64.AppImage`](https://github.com/omwardhanM/RustBooth/releases) |

<details>
<summary>Setup notes (Gear Lever, Browser flags, Portable mode, CLI)</summary>

- **AppImage**: Open with **[Gear Lever](https://flathub.org/apps/it.mijorus.gearlever)** to add RustBooth to your app launcher, or make it executable and run:
  ```bash
  chmod +x RustBooth-*.AppImage
  ./RustBooth-*.AppImage
  ```
- **Automatic updates (`zsync`)**: Starting with `v1.0.2`, AppImages embed GitHub Releases `zsync` metadata so **[Gear Lever](https://flathub.org/apps/it.mijorus.gearlever)**, **AppImageUpdate**, and **AppImageLauncher** can check for and apply delta updates automatically.
- **Adding a custom background**: Drag and drop an image onto the window, click the dropzone to browse, or press `Ctrl+V` after copying an image file or path.
- **Portable mode**: Place an empty `rustbooth.conf` next to the `.AppImage` or `rustbooth` binary to keep preferences alongside it.
- **Verify download**: `sha256sum -c SHA256SUMS.txt --ignore-missing`
- **CLI & headless mode**: Run `rustbooth --help` (`-h`) or `rustbooth --version` (`-V`, `-v`). You can also run without a window using `--headless`.

</details>

## Troubleshooting

- **Chrome, Chromium, or Firefox doesn't see RustBooth**:
  - Open **Settings → Browser Compatibility** in RustBooth, copy the flag for your browser, enable it, and restart the browser:
    - **Chrome / Chromium**: `chrome://flags/#enable-webrtc-pipewire-camera`
    - **Firefox** (`about:config`): `media.webrtc.camera.allow-pipewire` → `true` *(already enabled by default on Fedora 41+)*
- **My webcam light is off after clicking `Start`**:
  - This is expected behavior. RustBooth activates your physical webcam only when **Preview** is enabled or an application begins reading from **RustBooth Virtual Camera**.
- **An older app doesn't support PipeWire cameras**:
  - Install/load `v4l2loopback` and RustBooth will automatically use it as a fallback.
- **Force native Wayland**:
  - Run with `WINIT_UNIX_BACKEND=wayland`. *(By default, RustBooth prefers X11/XWayland when available so drag-and-drop and minimize-to-tray work smoothly.)*

## Building from Source

Install Linux build dependencies first (on Ubuntu/Debian: `build-essential clang libclang-dev pkg-config libpipewire-0.3-dev libspa-0.2-dev libvulkan-dev libwayland-dev libxkbcommon-dev desktop-file-utils appstream`), then:

```bash
git clone https://github.com/omwardhanM/RustBooth.git
cd RustBooth
./scripts/download-models.sh
cargo test --workspace --locked
cargo run --release
```

To build and validate the AppImage:

```bash
./packaging/appimage/build-appimage.sh
```

## Feedback

To report a bug or suggest a feature, open an issue on [GitHub Issues](https://github.com/omwardhanM/RustBooth/issues/new).

## License

Licensed under the [GPL-3.0-only License](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for third-party model attribution.

Developer: [Omwardhan Mishra](https://omwardhan.pages.dev)
