FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      curl gcc g++ clang libclang-dev cmake pkg-config git ca-certificates \
      libpipewire-0.3-dev libx11-dev libxcb1-dev libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
      libvulkan-dev glslc libssl-dev dpkg-dev \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup PATH=/opt/rustup-cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | CARGO_HOME=/opt/rustup-cargo sh -s -- -y --profile minimal --default-toolchain 1.96 --no-modify-path \
    && CARGO_HOME=/opt/rustup-cargo cargo install --locked cargo-deb@3.8.0 \
    && chmod -R a+rX /opt/rustup /opt/rustup-cargo
