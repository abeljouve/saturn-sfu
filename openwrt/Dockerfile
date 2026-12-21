# Build environment for OpenWrt with the Saturn SFU target.
#
# The OpenWrt tree must live on a case-sensitive file system: keep it in a
# Docker volume rather than in a bind mount from a macOS or Windows host.
#
# clang, libclang and llvm are the host LLVM that bindgen needs for Rust in
# the kernel (CONFIG_BPF_TOOLCHAIN_HOST).
FROM debian:13
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential gawk gettext git libncurses-dev libssl-dev \
    python3 python3-setuptools python3-dev rsync swig unzip zlib1g-dev \
    file wget ca-certificates flex bison bc cpio xz-utils zstd bzip2 \
    libelf-dev perl time patch diffutils which procps less \
    device-tree-compiler clang libclang-dev llvm \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 1000 builder
USER builder
WORKDIR /build
