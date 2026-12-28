#!/bin/sh
# Build clang, lld and the LLVM tools for the Mips target only, with the
# Lexra patch, install them in $TAROKO and run the lit tests of the patch.
set -eu
: "${TAROKO:=/opt/taroko}"
JOBS=${JOBS:-$(nproc)}

mkdir -p /build && cd /build
tar xf /src/llvm-project.tar.xz
cd llvm-project-*.src
/scripts/apply-patches.sh . /patches/llvm "${LLVM_VERSION:-}"

components="clang;clang-resource-headers;lld;llc;llvm-mc;llvm-mca;llvm-ar;llvm-ranlib;\
llvm-nm;llvm-objdump;llvm-objcopy;llvm-strip;llvm-readobj;llvm-readelf;\
llvm-size;llvm-addr2line;llvm-symbolizer;llvm-config"

cmake -G Ninja -S llvm -B build \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$TAROKO" \
  -DLLVM_ENABLE_PROJECTS="clang;lld" \
  -DLLVM_TARGETS_TO_BUILD=Mips \
  -DLLVM_DEFAULT_TARGET_TRIPLE=mipsel-taroko-linux-musl \
  -DLLVM_ENABLE_ASSERTIONS=OFF \
  -DLLVM_ENABLE_ZLIB=OFF -DLLVM_ENABLE_ZSTD=OFF -DLLVM_ENABLE_LIBXML2=OFF \
  -DLLVM_INCLUDE_BENCHMARKS=OFF -DLLVM_INCLUDE_EXAMPLES=OFF \
  -DLLVM_INCLUDE_TESTS=ON -DCLANG_INCLUDE_TESTS=ON \
  -DLLVM_BUILD_LLVM_DYLIB=OFF \
  -DCLANG_DEFAULT_RTLIB=compiler-rt \
  -DCLANG_DEFAULT_LINKER=lld \
  -DLLVM_DISTRIBUTION_COMPONENTS="$components"

ninja -C build -j"$JOBS" install-distribution

# Tests of the patches: code generation, assembler, disassembler, scheduling
# model, driver.
ninja -C build -j"$JOBS" FileCheck not count
python3 build/bin/llvm-lit -j"$JOBS" -v \
  llvm/test/CodeGen/Mips/tls-lexra.ll \
  llvm/test/CodeGen/Mips/atomic-min-max.ll \
  llvm/test/CodeGen/Mips/atomic-min-max-mips2.ll \
  llvm/test/CodeGen/Mips/cpus.ll \
  llvm/test/CodeGen/Mips/madd-chain.ll \
  llvm/test/CodeGen/Mips/shift-parts-mips4_32.ll \
  llvm/test/CodeGen/Mips/taroko.ll \
  llvm/test/MC/Mips/hilo-madd.s \
  llvm/test/MC/Mips/lexra \
  llvm/test/MC/Mips/rfe.s \
  llvm/test/MC/Mips/rotations32.s \
  llvm/test/MC/Mips/taroko \
  llvm/test/MC/Disassembler/Mips/lexra \
  llvm/test/MC/Disassembler/Mips/taroko \
  llvm/test/tools/llvm-mca/Mips/taroko.s \
  clang/test/Driver/mips-features.c \
  clang/test/Driver/mips-taroko.c \
  clang/test/Misc/target-invalid-cpu-note/mips.c \
  clang/test/Preprocessor/mips-lexra-tls.c \
  clang/test/Preprocessor/mips-taroko.c

cd / && rm -rf /build
