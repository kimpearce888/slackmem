# SlackMem native Linux packaging (PSD 8.1)

| Target | Tool | Command | Depends |
| --- | --- | --- | --- |
| Debian/Ubuntu `.deb` | cargo-deb | `cargo deb` | `libgtk-4-1 libadwaita-1-0 libsecret-1-0` |
| Fedora/RHEL `.rpm` | cargo-generate-rpm | `cargo generate-rpm` | `gtk4 libadwaita libsecret` |
| Arch `PKGBUILD` | makepkg (AUR) | `makepkg -si` in `packaging/arch/` | `gtk4 libadwaita libsecret` |
| Universal `AppImage` | linuxdeploy + GTK4 plugin | `packaging/appimage/build_appimage.sh` | bundles GTK itself (glibc ≥ 2.38 hosts) |

All four install the desktop entry `io.slackmem.SlackMem.desktop` and the
hicolor SVG icon `io.slackmem.SlackMem.svg`; the deb/rpm/AppImage variants
ship the release binary as `/usr/bin/slackmem`. Release verification:
`./scripts/verify.sh && ./scripts/verify_removal.sh --all && cargo build --release`.
