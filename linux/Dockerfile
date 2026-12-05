# Kernel build image: the Taroko toolchain image plus what a kernel build with
# CONFIG_RUST needs (bindgen and its libclang) and the tools that package the
# boot images.
#
#   docker build -t saturn-sfu/kernel-build .
#
# The base image is built from ../toolchain.
FROM saturn-sfu/taroko-toolchain

USER root
RUN apt-get update && apt-get install -y --no-install-recommends \
        bc bison flex kmod cpio rsync xz-utils lz4 \
        libelf-dev libssl-dev \
        libclang-dev bindgen \
        u-boot-tools device-tree-compiler \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add rustfmt

ENV ARCH=mips \
    CROSS_COMPILE=mipsel-linux-gnu-
