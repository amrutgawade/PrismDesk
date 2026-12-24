<div align="center">

<img src="crates/pd-engine/assets/icon/prismdesk-256.png" width="96" alt="PrismDesk">

# PrismDesk

**See and control your Android phone from Windows, over USB or Wi-Fi.**

[**Website**](https://amrutgawade.github.io/PrismDesk/) ·
[**Download**](https://github.com/amrutgawade/PrismDesk/releases/latest) ·
[Report an issue](https://github.com/amrutgawade/PrismDesk/issues)

![Windows](https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?logo=windows&logoColor=white)
![License](https://img.shields.io/badge/license-MIT-8b5cf6)
![Version](https://img.shields.io/badge/version-0.2.0-34e0d4)

</div>

---

![The PrismDesk dashboard, mirroring a phone](docs/devices-dark.webp)

## Features

- **USB or Wi-Fi.** Plug in and click **Start mirroring**. To go wireless, press one button while the phone is plugged in, or scan a QR code and never plug in at all.
- **Low latency.** Frames are decoded on the GPU and shown as they arrive; late frames are dropped, never queued.
- **Full control.** Tap, swipe, scroll, pinch and type. Back, Home, volume, rotate and more sit on a toolbar beside the picture.
- **Sound.** Hear the phone through your PC, with a buffer that adapts to the connection and follows you when you switch headphones.
- **Recording that survives.** MP4 with sound, split cleanly when the phone rotates. If the app is killed mid-recording, everything up to about the last second still plays.
- **Screenshots** at full resolution, to a file or straight to the clipboard.
- **Captures.** Browse, open, copy and tidy up everything you've saved.
- **Shared clipboard**, and **drag and drop**: drop an `.apk` to install it, or any other file to copy it to the phone.
- **Several phones at once**, each with its own window and remembered settings.
- **Picks up where it left off** when a cable comes loose or the phone sleeps.
- **Light and dark themes**, keyboard focus and screen-reader names throughout.

## Requirements

| | |
|---|---|
| **OS** | Windows 10 or 11, 64-bit |
| **GPU** | One that decodes H.264 in hardware, which is nearly all of them. If you have several, an NVIDIA card is preferred. Developed on a **GTX 1650**; AMD and Intel are untested. |
| **Phone** | Android with **USB debugging** on. Sound needs Android 11, and so does pairing over Wi-Fi without a cable. |
| **HEVC** | Optional. The **Crisp** preset uses it if *HEVC Video Extensions* from the Microsoft Store is installed, and H.264 if not. |

`adb` is bundled, and there are no runtimes to install.

## Download &amp; install

From [**Releases**](https://github.com/amrutgawade/PrismDesk/releases/latest):

- **`PrismDesk-x.y.z-setup.exe`** installs for your user only, without admin rights.
- **`PrismDesk-x.y.z-portable-win64.zip`** runs from any folder.

> The build isn't code-signed, so Windows SmartScreen may say *"Unknown publisher"* the first time.
> Click **More info → Run anyway**.

On the phone, turn on **USB debugging** (Settings → Developer options), connect it, and tap **Allow**.

## Controls

| Input | Action |
|---|---|
| Click, drag, wheel | Tap, swipe, scroll |
| `Ctrl` + drag | Pinch to zoom |
| Right click | Back |
| Middle click, `Ctrl` + `H` | Home |
| Type, `Ctrl` + `V` | Enter or paste text |
| `Ctrl` + `S`, `Ctrl` + `Shift` + `S` | Save or copy a screenshot |
| `Ctrl` + `R` | Start or stop recording |
| `Ctrl` + `N` | Open notifications |
| `Ctrl` + `L` | Rotate |
| `Ctrl` + `O`, `Ctrl` + `P` | Phone screen off or on, power button |
| `Ctrl` + `↑` `↓` | Volume |
| `Ctrl` + `M` | Mute |
| `F11` | Full screen |
| `Ctrl` + `T`, `Ctrl` + `B`, `Ctrl` + `I` | Keep on top, toolbar, stream statistics |

Screenshots go to `Pictures\PrismDesk` and recordings to `Videos\PrismDesk`; change both in Settings.

## How it works

The phone runs [scrcpy](https://github.com/Genymobile/scrcpy)'s server, which streams H.264 or HEVC through an
`adb` tunnel. PrismDesk decodes it with Media Foundation into textures that stay in video memory, and presents
them on a D3D11 flip-model swapchain with a frame latency of one. There is no FFmpeg, no browser and no video
buffer. Each mirror is its own process, so one that fails can't take down the others or the dashboard.

| Crate | Does |
|---|---|
| `pd-engine` | The app: dashboard, `adb`, phone connection, control, recording |
| `pd-render` | The mirror window: D3D11 video, Direct2D toolbar and messages, input |
| `pd-decode` | Hardware H.264 and HEVC decoding |
| `pd-audio` | Playback with an adaptive jitter buffer |
| `pd-media` | Crash-safe MP4 writing and bitstream parsing |
| `sim-adb` (in `tools`) | A stand-in for `adb` and a phone, for working without hardware |

If something goes wrong, **Settings → Open logs** shows what happened.

## Building from source

PrismDesk builds against a standalone **GNU** Rust toolchain (`x86_64-pc-windows-gnu`).
A small shim is vendored in `tools/gnu-shim/` to work around missing assembler/import-lib
tooling — regenerate it once with `tools/setup-gnu-shim.ps1`, then put it first on `PATH`:

```powershell
# from the repo root
$env:Path = "$PWD\tools\gnu-shim;$env:Path"
cargo build -p pd-engine --release
```

With no phone to hand, run it against a simulated one:

```powershell
powershell -File tools\sim.ps1
```

Check your changes the way CI does:

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Package it (needs Google's platform-tools in `C:\platform-tools`; both write to `dist\`):

```powershell
powershell -File packaging\make-portable.ps1     # portable folder + zip
powershell -File packaging\make-installer.ps1    # + NSIS installer (needs makensis)
```

## Credits &amp; license

PrismDesk is licensed under the [MIT License](LICENSE).

It bundles or builds on these excellent projects:

| Component | License |
|---|---|
| [scrcpy](https://github.com/Genymobile/scrcpy) server (Genymobile) | Apache-2.0 |
| Android platform-tools / `adb` (Google) | Android SDK terms |
| [Geist &amp; Geist Mono](https://github.com/vercel/geist-font) fonts (Vercel) | OFL-1.1 |
| [Lucide](https://github.com/lucide-icons/lucide) icons | ISC |
| [egui / eframe](https://github.com/emilk/egui), [windows-rs](https://github.com/microsoft/windows-rs), [cpal](https://github.com/RustAudio/cpal) | MIT / Apache-2.0 |

Every crate and license text is listed in the `THIRD-PARTY.txt` that ships with the app.

Not affiliated with Google or Genymobile.

---

Designed &amp; built by [**Amrut Gawade**](https://amrut.is-a.dev) ·
Support &amp; feature requests: [webdeveloper.amrut@gmail.com](mailto:webdeveloper.amrut@gmail.com) ·
[Buy me a coffee ☕](https://buymeacoffee.com/amrutgawade)
