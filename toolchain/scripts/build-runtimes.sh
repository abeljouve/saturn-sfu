#!/bin/sh
# Build the target runtimes with the patched clang:
#   1. musl headers                   -> $TAROKO/sysroot/include
#   2. compiler-rt builtins and crt   -> clang resource directory
#   3. musl, Lexra TLS, by clang      -> $TAROKO/sysroot
#   4. LLVM libunwind                 -> $TAROKO/sysroot/lib/libunwind.a
#   5. musl, rdhwr TLS, by GCC        -> $TAROKO/sysroot-gcc (reference chain)
set -eu
: "${TAROKO:=/opt/taroko}"
JOBS=${JOBS:-$(nproc)}
TRIPLE=mipsel-taroko-linux-musl
B=$TAROKO/bin
CC=$B/$TRIPLE-clang
SYSROOT=$TAROKO/sysroot
SYSROOT_GCC=$TAROKO/sysroot-gcc
export PATH="$B:$PATH"

mkdir -p /build && cd /build
P=$(tar tf /src/llvm-project.tar.xz | head -1 | cut -d/ -f1)
tar xf /src/llvm-project.tar.xz \
  "$P/compiler-rt" "$P/libunwind" "$P/cmake" "$P/llvm/cmake"
L=$(echo /build/llvm-project-*.src)
tar xf /src/musl.tar.gz
M=$(echo /build/musl-*)
for p in /patches/musl/*.patch; do
  echo "applying $p"
  (cd "$M" && patch -p1 --forward < "$p")
done

# 1. musl headers (no compiler needed).
make -C "$M" ARCH=mips prefix="$SYSROOT" install-headers

# 2. compiler-rt builtins and crtbegin/crtend.
RES=$($CC -print-resource-dir)
cmake -G Ninja -S "$L/compiler-rt/lib/builtins" -B /build/builtins \
  -DCMAKE_SYSTEM_NAME=Linux \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_C_COMPILER="$CC" -DCMAKE_CXX_COMPILER="$B/$TRIPLE-clang++" \
  -DCMAKE_ASM_COMPILER="$CC" \
  -DCMAKE_C_COMPILER_TARGET=$TRIPLE -DCMAKE_CXX_COMPILER_TARGET=$TRIPLE \
  -DCMAKE_ASM_COMPILER_TARGET=$TRIPLE \
  -DCMAKE_AR="$B/llvm-ar" -DCMAKE_RANLIB="$B/llvm-ranlib" -DCMAKE_NM="$B/llvm-nm" \
  -DCMAKE_C_COMPILER_WORKS=ON -DCMAKE_CXX_COMPILER_WORKS=ON -DCMAKE_ASM_COMPILER_WORKS=ON \
  -DLLVM_CONFIG_PATH="$B/llvm-config" \
  -DCOMPILER_RT_DEFAULT_TARGET_ONLY=ON \
  -DCOMPILER_RT_BUILD_CRT=ON \
  -DCOMPILER_RT_EXCLUDE_ATOMIC_BUILTIN=OFF \
  -DLLVM_ENABLE_PER_TARGET_RUNTIME_DIR=ON \
  -DCMAKE_INSTALL_PREFIX="$RES"
ninja -C /build/builtins -j"$JOBS" install

# 3. musl with the Lexra thread pointer (the driver defines __mips_lexra_tls).
mkdir -p /build/musl-clang && cd /build/musl-clang
CC="$CC" AR="$B/llvm-ar" RANLIB="$B/llvm-ranlib" CFLAGS="-O2" \
  "$M/configure" --target=mipsel-linux-muslsf --prefix="$SYSROOT" --disable-shared
make -j"$JOBS" && make install

# 4. LLVM libunwind, static, for Rust panic=unwind and _Unwind_Backtrace.
U=$L/libunwind
O=/build/unwind && mkdir -p "$O"
F="-O2 -fPIC -fno-exceptions -funwind-tables -fvisibility=hidden \
   -D_LIBUNWIND_IS_NATIVE_ONLY -DNDEBUG -I$U/include"
"$B/$TRIPLE-clang++" $F -std=c++17 -nostdinc++ -fno-rtti -c "$U/src/libunwind.cpp" -o "$O/libunwind.o"
for f in UnwindLevel1 UnwindLevel1-gcc-ext; do
  $CC $F -std=c99 -c "$U/src/$f.c" -o "$O/$f.o"
done
for f in UnwindRegistersSave UnwindRegistersRestore; do
  $CC $F -c "$U/src/$f.S" -o "$O/$f.o"
done
rm -f "$SYSROOT/lib/libunwind.a"
"$B/llvm-ar" rcs "$SYSROOT/lib/libunwind.a" "$O"/*.o

# 5. Reference: musl by GCC, standard rdhwr thread pointer.
mkdir -p /build/musl-gcc && cd /build/musl-gcc
CC=mipsel-linux-gnu-gcc CROSS_COMPILE=mipsel-linux-gnu- \
  CFLAGS="-O2 -march=mips2 -mno-branch-likely -mdivide-breaks -msoft-float \
          -fno-isolate-erroneous-paths-dereference" \
  "$M/configure" --target=mipsel-linux-muslsf --prefix="$SYSROOT_GCC" --disable-shared
make -j"$JOBS" && make install
cp "$RES/lib/$TRIPLE/libclang_rt.builtins.a" "$RES/lib/$TRIPLE/clang_rt.crtbegin.o" \
   "$RES/lib/$TRIPLE/clang_rt.crtend.o" "$SYSROOT/lib/libunwind.a" "$SYSROOT_GCC/lib/"

cd / && rm -rf /build
