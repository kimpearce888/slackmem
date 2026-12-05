# Packaging & Compatibility

SlackMem ships two install-ready Linux artifacts, both built from this
repository by `scripts/build_packages.sh` (CI: `.github/workflows/release.yml`).

## Artifacts

| Artifact | Tool | Installed layout |
| --- | --- | --- |
| `dist/slackmem_<ver>_amd64.deb` | `cargo deb` | `/usr/bin/slackmem`, desktop entry + icon + AppStream metainfo under `/usr/share/` |
| `dist/SlackMem-<ver>-x86_64.AppImage` | linuxdeploy + GTK4 plugin | self-contained: 120+ bundled libs incl. GTK 4, libadwaita, OpenSSL, libxml stack; `/usr/bin/slackmem` inside the bundle |

## Supported distributions and architecture

- **CPU architecture:** x86-64 (amd64) only, for both artifacts.
- **`.deb`:** Debian 13 (trixie) and Ubuntu 24.04 LTS or newer. The
  package declares `Depends: ${shlibs:Depends}, libgtk-4-1,
  libadwaita-1-0, libsecret-1-0`; any APT-based package manager
  (Ubuntu Software, GNOME Software, Discover, `apt`, gdebi) resolves and
  installs those automatically — no manual dependency work.
- **`.AppImage`:** any distribution with **glibc >= 2.39** (measured from
  the bundled binary's `GLIBC_2.39` symbol versions): Ubuntu 24.04+,
  Debian 13+, Fedora 40+, Arch (rolling), openSUSE Leap 15.6+. No
  installation step: mark executable and run.

## Minimum system requirements

- 2 CPU cores, 4 GB RAM, ~120 MB disk for the app plus archive storage.
- A graphical session: X11 or Wayland (via XWayland).
- DBus session bus (present on every mainstream desktop).
- Network **optional** — only for the user-configured LLM endpoints;
  ingest, index, search, and evidence browsing work fully offline.

## Unavoidable host-system libraries (AppImage)

The bundle carries GTK4/libadwaita/GLib/Pango/rsvg/OpenSSL and the pixbuf
loader set. It intentionally uses the host for what must match the running
system:

- glibc family (`libc`, `libm`, `ld-linux`) — required ≥ 2.39
- `libstdc++.so.6` (gcc ≥ 13 runtime)
- `libz.so.1`
- Mesa/GL driver stack and hardware GPU drivers (rendering)
- X11/Wayland client libraries resolved by GDK at runtime, dbus daemon,
  fontconfig and host fonts, at-spi for accessibility

## Installation

- **`.deb`**: open with the graphical package manager, or
  `sudo apt install ./slackmem_1.0.0-1_amd64.deb`. SlackMem then appears
  in the desktop application menu (`io.slackmem.SlackMem.desktop`).
- **`.AppImage`**: `chmod +x SlackMem-1.0.0-x86_64.AppImage && ./SlackMem-1.0.0-x86_64.AppImage`.
  With AppImageLauncher installed, first launch offers menu integration.
- **First run:** the app creates `~/.config/slackmem/` and its
  `config.toml` defaults and initializes the SQLCipher store
  automatically — no manual setup, no dev tools, no external services.

## Upgrade / uninstall

- Upgrade: install the new `.deb` over the old one (`apt` preserves user
  data, which lives in XDG dirs, not in `/usr`).
- Uninstall: remove via the package manager, or delete the AppImage file.
  User data remains in `~/.config/slackmem/` and `~/.local/share/slackmem/`
  until deleted by the user.

## Release integrity

Every release attaches `SHA256SUMS.txt` covering both packages; the
release notes embed the same checksums and name the exact source commit
the artifacts were built from. Verify after download:

    sha256sum --check SHA256SUMS.txt

## Building from source

    ./scripts/verify.sh            # policy + test gate
    ./scripts/build_packages.sh    # .deb + .AppImage + SHA256SUMS.txt

Build deps: `cargo` (stable), `cargo-deb`, `libgtk-4-dev`,
`libadwaita-1-dev` (>= 1.5), `libsecret-1-dev`, `pkg-config`.
