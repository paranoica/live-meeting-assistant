FROM registry.fedoraproject.org/fedora:45
RUN dnf -y install rust cargo gcc gcc-c++ clang clang-devel cmake pkgconf-pkg-config git \
      pipewire-devel libX11-devel libxcb-devel webkit2gtk4.1-devel gtk3-devel libsoup3-devel \
      vulkan-headers vulkan-loader-devel glslc openssl-devel rpm-build \
    && dnf clean all \
    && CARGO_HOME=/usr/local cargo install --locked cargo-generate-rpm@0.21.1 \
    && rm -rf /usr/local/registry /usr/local/git
