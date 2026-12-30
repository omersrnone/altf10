# altf10

Instant replay for your desktop. altf10 keeps the last few minutes of your screen and audio ready. Press a shortcut and they become a clip.

[Türkçe](README.tr.md)

## Features

- **Instant replay:** keeps the last 1 to 180 minutes in memory or on disk. Saves with `Ctrl+Alt+F10`.
- **Low load:** uses the video encoder on your graphics card (NVIDIA, AMD or Intel). On Windows laptops with two graphics cards it uses the more powerful one.
- **Separate audio tracks:** every output device and microphone is its own track. Turn tracks on or off and set their volume while watching or exporting to MP4.
- **Searchable speech:** turns clips into text with [whisper.cpp](https://github.com/ggml-org/whisper.cpp) on your own computer. Click a line to jump to that moment.
- **Encrypted clipboard history (off by default):** text, links, images and files, opened with `Ctrl+Alt+V` and protected by a password.
- **English and Turkish:** follows the Windows language on first start. You can change it in Settings.

## Install on Windows

1. Download the zip from [Releases](https://github.com/omersrnone/altf10/releases/latest) and extract it to a folder you can write to.
2. Run `altf10.exe`. An icon appears in the tray and recording starts.
3. Click the tray icon to open your clips and settings.

You need 64-bit Windows 10 or 11 and a graphics card with a hardware H.264 or H.265 encoder. The program is not signed, so Windows SmartScreen may show a warning.

altf10 checks GitHub for a new version every six hours and downloads it in the background. It installs the next time altf10 starts, or right away when you click **Update and restart** in the tray menu. You can turn this off in Settings.

To update by hand, quit altf10 from the tray and extract the new zip over the old folder. Your settings, log and clipboard vault live next to `altf10.exe` and are not in the zip.

## Linux and macOS (experimental)

These packages pass the automated tests, but nobody has recorded a screen with them on a real computer yet. They do not update themselves. If something breaks, please [open an issue](https://github.com/omersrnone/altf10/issues) with your `log.txt`. Both keep settings and the log in your user config folder: `~/.config/altf10` on Linux.

**Linux (x64, Ubuntu 24.04, Debian 13 or newer):** download the `linux-x64-experimental.tar.gz`, install GStreamer, then run `altf10`. Other distributions need the matching packages.

```bash
sudo apt install gstreamer1.0-plugins-{base,good,bad,ugly} gstreamer1.0-{libav,pulseaudio,pipewire,x}
```

On Wayland, programs cannot register global shortcuts. Bind the command `altf10 save` to a shortcut in your system settings.

**macOS (13 or newer, Apple silicon):** download the `macos-arm64-experimental.zip`, move `altf10.app` to Applications and open it. The app is not signed with an Apple developer account, so macOS blocks it the first time. Allow it under System Settings > Privacy & Security > Open Anyway, then allow Screen Recording and Microphone.

## Privacy

Clips, transcripts and clipboard history stay on your computer. altf10 goes online only to check GitHub for updates, which you can turn off, and to download the speech model (574 MB) when you choose to.

The clipboard vault is a SQLCipher database. If you forget the password, its contents cannot be recovered. When it is on, the history also keeps copies that password managers mark as private.

## Build

You need [Rust](https://rustup.rs) stable.

**Windows:** install the Visual Studio C++ build tools and GStreamer, then use `dev.ps1`, which finds GStreamer and runs cargo.

```powershell
winget install gstreamerproject.gstreamer
.\dev.ps1 run --release
.\dev.ps1 test
```

**Linux and macOS:** the libraries to install are listed in [.github/actions](.github/actions). Then use `cargo` directly. `package.sh` makes the packages.

## Release

Set `version` in `Cargo.toml`, build once so `Cargo.lock` follows, commit, then push a matching tag. CI tests, builds and publishes the packages.

```powershell
git tag v0.1.0
git push origin v0.1.0
```

## Third-party software

The Windows and macOS packages contain [GStreamer](https://gstreamer.freedesktop.org) libraries. Their licenses are in the `licenses` folder, on macOS inside `altf10.app/Contents/Resources`.
