# AUR package

`linpods/` holds the PKGBUILD and .SRCINFO published as the AUR package `linpods` (built from the release
tarball; tested with `makepkg` in an `archlinux:latest` container).

## First publication

Needs an AUR account with your SSH public key (https://aur.archlinux.org, My Account, SSH Public Key).

```bash
git clone ssh://aur@aur.archlinux.org/linpods.git aur-linpods
cp packaging/aur/linpods/PKGBUILD aur-linpods/
cd aur-linpods && updpkgsums && makepkg --printsrcinfo > .SRCINFO
git add PKGBUILD .SRCINFO
git commit -m "linpods 0.1.0"
git push
```

## New release

1. Set `pkgver` (and `pkgrel=1`) in the PKGBUILD.
2. `updpkgsums` (from pacman-contrib) to set the tarball checksum (the repo copy keeps `SKIP`, as the tarball contains the PKGBUILD itself).
3. `makepkg --printsrcinfo > .SRCINFO`, test with `makepkg -si`, commit and push to the AUR repository.
