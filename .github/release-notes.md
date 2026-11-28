First release of linpods, the Linux port of [WPods](https://github.com/FPNDev/wpods): AirPods features on Linux.

**Tested on AirPods Pro 2:** battery, ear detection, noise control, and the stereo mic as a PipeWire source while
music stays in stereo A2DP.
**Implemented, not yet tested on real AirPods:** mic modes (noise suppression), mixer, hotkeys, nearby popup, ear
pause, ducking. Reports welcome in Issues.

## Install

| System | File | Command |
|---|---|---|
| Fedora / RPM | `linpods-0.1.0-1.x86_64.rpm` | `sudo dnf install ./linpods-0.1.0-1.x86_64.rpm` |
| Ubuntu 24.04+ / Debian 13+ | `linpods_0.1.0_amd64.deb` | `sudo apt install ./linpods_0.1.0_amd64.deb` |
| Other (AppImage) | `linpods_0.1.0_amd64.AppImage` | `chmod +x linpods_0.1.0_amd64.AppImage && ./linpods_0.1.0_amd64.AppImage` |

Then keep the sound stereo while the mic is on (turns off the mono Hands-Free switch for your user):

```bash
mkdir -p ~/.config/wireplumber/wireplumber.conf.d
cp /usr/share/linpods/51-linpods.conf ~/.config/wireplumber/wireplumber.conf.d/
systemctl --user restart wireplumber
```

Pair the AirPods in your Bluetooth settings, open linpods, and pick "AirPods … (stereo mic)" as the microphone in
your apps. Full instructions: [README](https://github.com/DriftDeV/linpods#install). Checksums: `SHA256SUMS`.

linpods is not affiliated with Apple Inc. GPL-3.0.
