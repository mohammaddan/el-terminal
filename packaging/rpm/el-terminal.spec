# Builds from a checked-out source tree, as the release workflow does:
#
#   rpmbuild -bb --define "srcdir $PWD" --define "pkgversion 1.2.3" \
#       packaging/rpm/el-terminal.spec
#
# Library requirements (GTK 4, VTE) are found from the binary by rpmbuild.

%global debug_package %{nil}

Name:           el-terminal
Version:        %{pkgversion}
Release:        1%{?dist}
Summary:        Lightweight borderless terminal emulator (GTK4 + VTE)
License:        MIT
URL:            https://github.com/mohammaddan/el-terminal

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(vte-2.91-gtk4)

# GTK loads this at run time, so rpmbuild can't see it in the binary. Without
# it the app aborts on a minimal Fedora 45.
Requires:       libGLESv2.so.2()(64bit)

%description
El-Terminal is a lightweight borderless terminal emulator built with GTK4 and
VTE. Supports multi-tab sessions, split panes, themes, and optional Ask AI.

%build
cd %{srcdir}
cargo build --release --locked

%install
cd %{srcdir}
packaging/install.sh %{buildroot} target/release/el-terminal

%files
%license %{_datadir}/licenses/el-terminal/LICENSE
%{_bindir}/el-terminal
%{_datadir}/applications/el-terminal.desktop
%{_datadir}/icons/hicolor/512x512/apps/el-terminal.png
%{_datadir}/pixmaps/el-terminal.png
%{_datadir}/el-terminal/
%doc %{_docdir}/el-terminal/
