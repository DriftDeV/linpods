# linpods

AirPods features on Linux: battery, ear detection, noise control, and the stereo AirPods mic as a PipeWire source
while music stays in stereo A2DP. Linux port of [WPods](https://github.com/FPNDev/wpods) by fpndev.

> [!WARNING]
> Early release (0.1). Battery, ear detection, noise control and the stereo mic were tested on AirPods Pro 2.
> Mic modes, mixer, hotkeys, the nearby popup and ear pause are implemented but not yet tested on real AirPods.
> Please [report](https://github.com/DriftDeV/linpods/issues) what works and what doesn't on your model.

linpods is an independent project. It is not made, affiliated with, sponsored or endorsed by Apple Inc.
Apple and AirPods are trademarks of Apple Inc., used only to describe compatibility.

## Features

- Battery (left, right, case), ear detection, noise control (Off, Transparency, Adaptive, Noise Cancellation).
- **Stereo sound with the mic on** (AirPods 4, 4 ANC, 5, Pro 2, Pro 3, Max 2): the mic shows up as
  "AirPods … (stereo mic)" and the AirPods stay in A2DP instead of dropping to mono Hands-Free.
- Mic modes with local noise suppression (GTCRN, DPDFNet, NSNet2, FastEnhancer, DeepFilterNet, WebRTC) and voice
  enhancement. The mic only streams while an app records.
- Conversation awareness, Personalized Volume, Hearing Aid and Media Assist (Pro 2/3), press speed, press-and-hold.
- Nearby popup when your AirPods are close and connected to another device, one click to take them over.
- Tray icon with battery, global hotkeys with an on-screen display, ear pause (MPRIS), low battery notification,
  mixer (hear your mic or other devices in your AirPods), low audio latency, start at login. 54 languages.

## Install

Download the file for your system from the [latest release](https://github.com/DriftDeV/linpods/releases/latest).

**Fedora (and other RPM distributions)**

```bash
sudo dnf install ./linpods-0.1.0-1.x86_64.rpm
```

**Ubuntu 24.04+ / Debian 13+**

```bash
sudo apt install ./linpods_0.1.0_amd64.deb
```

**Arch Linux**: the AUR package is pending (AUR registrations are paused). Until then, build the same
PKGBUILD from this repository:

```bash
git clone https://github.com/DriftDeV/linpods.git
cd linpods/packaging/aur/linpods
makepkg -si
```

**Other distributions (AppImage)**: needs PipeWire, BlueZ and GStreamer with the libav plugin from your
distribution. Global hotkeys on Wayland need the desktop file installed, which AppImage does not do.

```bash
chmod +x linpods_0.1.0_amd64.AppImage
./linpods_0.1.0_amd64.AppImage
```

### Keep the sound stereo while the mic is on

By default PipeWire switches Bluetooth headsets to the mono Hands-Free profile as soon as an app records. Turn
that off for your user (it applies to every Bluetooth headset; delete the file to undo):

```bash
mkdir -p ~/.config/wireplumber/wireplumber.conf.d
cp /usr/share/linpods/51-linpods.conf ~/.config/wireplumber/wireplumber.conf.d/
systemctl --user restart wireplumber
```

With the AppImage, take the file from [`contrib/wireplumber/51-linpods.conf`](contrib/wireplumber/51-linpods.conf).

### First run

1. Pair your AirPods in your system's Bluetooth settings (open the case, hold the back button until the light
   flashes white, choose them in the list).
2. Open linpods. It finds them by itself whenever they are connected.
3. In your apps, pick "AirPods … (stereo mic)" as the microphone.
4. The nearby popup works after your AirPods have connected to this computer once.

## Requirements

Linux with BlueZ 5, PipeWire with WirePlumber 0.5, GStreamer 1.x with the libav plugin (AAC-ELD decoder),
WebKitGTK 4.1, a Bluetooth adapter. x86_64.

## Build from source

Fedora: `sudo dnf install rust cargo nodejs webkit2gtk4.1-devel libappindicator-gtk3-devel gstreamer1-devel
gstreamer1-plugins-base-devel pipewire-devel dbus-devel clang-devel meson ninja-build gstreamer1-plugin-libav`.

```bash
(cd ui && npm ci && npm run build)
scripts/fetch-models.sh          # noise-suppression models into ~/.local/share/linpods/models
cargo run -p linpods
```

Layout: `crates/core` (AAP protocol over BlueZ L2CAP, nearby BLE), `crates/mic` (AAC-ELD decode and PipeWire
nodes via GStreamer), `crates/dsp` (mic modes), `ui` (the WPods web UI), `src-tauri` (the Tauri 2 app).
[TEST.md](TEST.md) has the hardware test checklist.

## License

GPL-3.0, see [LICENSE](LICENSE). Contains code derived from WPods, Copyright (C) 2026 fpndev, GPL-3.0.
Third-party components and model licenses: [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
