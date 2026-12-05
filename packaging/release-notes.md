# SlackMem 1.0.0

Local-first, API-less AI Slack memory and knowledge platform for Linux
(x86-64). Ingests workspace archives into an encrypted SQLCipher store,
builds a hybrid lexical + vector index, and answers questions over the
archive in a GTK4/libadwaita shell. All data stays on disk under your XDG
directories.

## Downloads

| File | For |
| --- | --- |
| `slackmem_1.0.0-1_amd64.deb` | Debian 13 / Ubuntu 24.04 LTS or newer — install through your graphical package manager or `sudo apt install ./slackmem_1.0.0-1_amd64.deb`; dependencies are resolved automatically. |
| `SlackMem-1.0.0-x86_64.AppImage` | Any distribution with glibc >= 2.39 — mark executable and run; no installation. |

Both are x86-64 builds. SlackMem appears in the desktop application menu
after `.deb` installation; first launch initializes `~/.config/slackmem/`
and the encrypted store automatically. Network access is optional (only
the user-configured LLM endpoints), everything else works offline.

See `PACKAGING.md` in the repository for the full compatibility matrix,
host-library notes, and upgrade/uninstall behavior.
