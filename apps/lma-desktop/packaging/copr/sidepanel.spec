%global debug_package %{nil}
%global _lto_cflags %{nil}
%global __provides_exclude_from ^%{_prefix}/lib/lma/.*$
%global __requires_exclude ^lib(sherpa-onnx-c-api|onnxruntime)\\.so.*$
%global sherpa sherpa-onnx-v2.0.1-linux-x64-shared-lib

Name:           sidepanel
Version:        0.1.0
Release:        1%{?dist}
Summary:        Live meeting subtitles and on-demand answers in a hidden overlay
License:        AGPL-3.0-or-later AND MIT AND Apache-2.0 AND OFL-1.1
URL:            https://github.com/paranoica/live-meeting-assistant
Source0:        sidepanel-%{version}.tar.xz
Source1:        %{sherpa}.tar.bz2
ExclusiveArch:  x86_64

BuildRequires:  rust >= 1.96
BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  gcc-c++
BuildRequires:  clang
BuildRequires:  clang-devel
BuildRequires:  cmake
BuildRequires:  pkgconf-pkg-config
BuildRequires:  pipewire-devel
BuildRequires:  libX11-devel
BuildRequires:  libxcb-devel
BuildRequires:  webkit2gtk4.1-devel
BuildRequires:  gtk3-devel
BuildRequires:  libsoup3-devel
BuildRequires:  vulkan-headers
BuildRequires:  vulkan-loader-devel
BuildRequires:  glslc
BuildRequires:  openssl-devel
BuildRequires:  systemd-rpm-macros
Requires:       ca-certificates
Requires:       xdg-desktop-portal
Recommends:     pipewire
Suggests:       poppler-utils

%description
Live subtitles from the microphone and system audio, answers from a language
model on demand, in an overlay hidden from screen capture where the desktop
allows it and on a phone page.

%prep
%setup -q -a 1
mkdir -p .cargo-home
printf '[source.crates-io]\nreplace-with = "vendored"\n\n[source.vendored]\ndirectory = "%s/vendor"\n\n[net]\noffline = true\n' "$PWD" > .cargo-home/config.toml

%build
export CARGO_HOME="$PWD/.cargo-home"
export SHERPA_ONNX_LIB_DIR="$PWD/%{sherpa}/lib"
export CARGO_BUILD_JOBS=%{_smp_build_ncpus}
cargo build --release --frozen -p lma-desktop -p lma

%install
install -Dm755 target/release/lma-desktop target/release/lma -t %{buildroot}%{_bindir}/
install -Dm755 target/release/libsherpa-onnx-c-api.so target/release/libonnxruntime.so -t %{buildroot}%{_prefix}/lib/lma/
install -Dm644 apps/lma-desktop/packaging/io.github.sidepanel.App.desktop -t %{buildroot}%{_datadir}/applications/
install -Dm644 assets/brand/lma-icon.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.sidepanel.App.svg
install -Dm644 apps/lma-desktop/packaging/sidepanel.service -t %{buildroot}%{_userunitdir}/

%files
%license LICENSE apps/lma-desktop/ui/fonts/OFL-*.txt
%{_bindir}/lma-desktop
%{_bindir}/lma
%{_prefix}/lib/lma/
%{_datadir}/applications/io.github.sidepanel.App.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.github.sidepanel.App.svg
%{_userunitdir}/sidepanel.service

%changelog
* Mon Dec 21 2026 sidepanel maintainers <noreply@sidepanel.invalid> - 0.1.0-1
- First COPR build
