# Toolchain image for the Realtek Taroko core (RLX5281 family) of the CA8271x.
#
#   clang/LLVM + lld   patched for the Taroko core (-march=taroko), Mips only
#   compiler-rt        builtins and crt objects, MIPS II soft-float
#   musl               libc, Lexra TLS (clang) and rdhwr TLS (GCC) variants
#   libunwind          for Rust panic=unwind
#   GCC                Debian cross compiler, used as a reference chain
#   Rust               stable, build-std through RUSTC_BOOTSTRAP, JSON targets
#   QEMU user mode     patched: "Taroko" CPU model, o32 system call limit
#   isacheck           instruction set gate for every produced binary
#
# Build: ./build.sh   Use: ./run.sh <command>   See README.md.

ARG DEBIAN_IMAGE=debian:13-slim

# ------------------------------------------------------------- sources ---
# The archives everything below is built from, on their own:
#   docker build --target sources --output <directory> .
FROM scratch AS sources
ARG LLVM_VERSION=23.1.7
ADD --checksum=sha256:dad1251bcc0b96000c6dc68097b571b7de9794cb77c30c0adbd35d297de6923c \
    https://github.com/llvm/llvm-project/releases/download/llvmorg-${LLVM_VERSION}/llvm-project-${LLVM_VERSION}.src.tar.xz \
    /llvm-project-${LLVM_VERSION}.src.tar.xz
ARG QEMU_VERSION=11.1.4
ADD --checksum=sha256:2ec793f6eb71425797906837e05f7539df2ba580810d5bcfcbb06f2dc9b07458 \
    https://download.qemu.org/qemu-${QEMU_VERSION}.tar.xz /qemu-${QEMU_VERSION}.tar.xz
ARG MUSL_VERSION=1.2.5
# A mirror: musl.libc.org is not always reachable. The checksum decides.
ARG MUSL_MIRROR=https://sources.openwrt.org
ADD --checksum=sha256:a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4 \
    ${MUSL_MIRROR}/musl-${MUSL_VERSION}.tar.gz /musl-${MUSL_VERSION}.tar.gz

FROM ${DEBIAN_IMAGE} AS base
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential cmake ninja-build python3 python3-venv pkg-config \
      ca-certificates curl xz-utils file patch git \
      gcc-mipsel-linux-gnu binutils-mipsel-linux-gnu \
      libglib2.0-dev flex bison \
 && rm -rf /var/lib/apt/lists/*
ENV TAROKO=/opt/taroko

# ---------------------------------------------------------------- LLVM ---
FROM base AS llvm
COPY --from=sources /llvm-project-*.tar.xz /src/llvm-project.tar.xz
COPY patches/llvm /patches/llvm
COPY scripts/apply-patches.sh scripts/build-llvm.sh /scripts/
ARG LLVM_VERSION=23.1.7
ARG JOBS
RUN /scripts/build-llvm.sh

# ---------------------------------------------------------------- QEMU ---
FROM base AS qemu
COPY --from=sources /qemu-*.tar.xz /src/qemu.tar.xz
COPY patches/qemu /patches/qemu
COPY scripts/build-qemu.sh /scripts/
ARG JOBS
RUN /scripts/build-qemu.sh

# ---------------------------------------------------------------- Rust ---
FROM base AS rust
ARG RUST_VERSION=1.100.1
ENV RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/opt/rust/cargo \
    PATH=/opt/rust/cargo/bin:$PATH
RUN arch=$(uname -m) \
 && curl -sSf -o /tmp/rustup-init https://static.rust-lang.org/rustup/dist/${arch}-unknown-linux-gnu/rustup-init \
 && curl -sSf -o /tmp/rustup-init.sha256 https://static.rust-lang.org/rustup/dist/${arch}-unknown-linux-gnu/rustup-init.sha256 \
 && echo "$(cut -d' ' -f1 /tmp/rustup-init.sha256)  /tmp/rustup-init" | sha256sum -c - \
 && chmod +x /tmp/rustup-init \
 && /tmp/rustup-init -y --no-modify-path --profile minimal \
      --default-toolchain ${RUST_VERSION} --component rust-src \
 && rm /tmp/rustup-init* \
 && RUSTC_BOOTSTRAP=1 cargo fetch --manifest-path "$(rustc --print sysroot)/lib/rustlib/src/rust/library/Cargo.toml" \
 && chmod -R a+rwX "$CARGO_HOME"

# ------------------------------------------------------------ isacheck ---
FROM rust AS isacheck
COPY isacheck /work/isacheck
RUN cd /work/isacheck && cargo build --release --locked --offline \
 && cargo test --release --locked --offline \
 && install -D target/release/isacheck /opt/taroko/bin/isacheck

# ------------------------------------------------------------ runtimes ---
FROM base AS runtimes
COPY --from=llvm /opt/taroko /opt/taroko
COPY --from=sources /llvm-project-*.tar.xz /src/llvm-project.tar.xz
COPY --from=sources /musl-*.tar.gz /src/musl.tar.gz
COPY patches/musl /patches/musl
COPY cc /opt/taroko/cc
COPY scripts/build-runtimes.sh scripts/install-cc.sh /scripts/
ARG JOBS
RUN /scripts/install-cc.sh && /scripts/build-runtimes.sh

# --------------------------------------------------------------- final ---
FROM base
COPY --from=runtimes /opt/taroko /opt/taroko
COPY --from=qemu /opt/taroko/bin/qemu-mipsel /opt/taroko/bin/qemu-mipsel
COPY --from=rust /opt/rust /opt/rust
COPY --from=isacheck /opt/taroko/bin/isacheck /opt/taroko/bin/isacheck
COPY rust/targets /opt/taroko/rust/targets
ENV RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/opt/rust/cargo \
    PATH=/opt/taroko/bin:/opt/rust/cargo/bin:$PATH \
    RUST_TARGET_PATH=/opt/taroko/rust/targets \
    RUSTC_BOOTSTRAP=1 \
    QEMU_CPU=Taroko
WORKDIR /work
