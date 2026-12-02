# SlackMem Fedora/RHEL spec — mirrors [package.metadata.generate-rpm]
# in Cargo.toml; use either `cargo generate-rpm` (preferred) or rpmbuild.
Name:           slackmem
Version:        1.0.0
Release:        1%{?dist}
Summary:        Local-first Slack knowledge base with a GTK4 shell
License:        MIT
URL:            https://github.com/kimpearce888/slackmem
Source0:        %{url}/archive/refs/tags/v%{version}.tar.gz
Requires:       gtk4 >= 4.10, libadwaita >= 1.4, libsecret
BuildRequires:  rust, cargo, gtk4-devel >= 4.10, libadwaita-devel, libsecret-devel, pkg-config

%description
Ingests Slack workspace archives into an SQLCipher store, builds a hybrid
lexical+vector search index, and answers questions over the archive with
a GTK4/Libadwaita shell. All data stays under the user's XDG directories.

%prep
%autosetup -n slackmem-%{version}

%build
cargo build --release

%install
install -Dm755 target/release/slackmem %{buildroot}/usr/bin/slackmem
install -Dm644 packaging/deb/io.slackmem.SlackMem.desktop %{buildroot}/usr/share/applications/io.slackmem.SlackMem.desktop
install -Dm644 packaging/icon/io.slackmem.SlackMem.svg %{buildroot}/usr/share/icons/hicolor/scalable/apps/io.slackmem.SlackMem.svg

%files
/usr/bin/slackmem
/usr/share/applications/io.slackmem.SlackMem.desktop
/usr/share/icons/hicolor/scalable/apps/io.slackmem.SlackMem.svg

%changelog
* Tue Dec 02 2026 SlackMem maintainers <maintainers@slackmem.io> - 1.0.0-1
- Initial release.
