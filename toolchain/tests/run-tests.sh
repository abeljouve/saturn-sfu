#!/bin/sh
# Test suite of the Taroko toolchain. Run inside the toolchain image:
#   ./run.sh tests/run-tests.sh
#
# For every test program:
#   1. build it: C with the clang chain (Lexra TLS) and the GCC reference
#      chain (rdhwr TLS), Rust with build-std;
#   2. gate the binary with isacheck (profile user, or user-rdhwr for GCC);
#   3. run it under qemu-mipsel with the Taroko CPU model, which rejects
#      instructions the core lacks (MIPS32, rdhwr...);
#   4. run it again as on Linux 4.4: system calls above 4359 fail with ENOSYS,
#      and the calls refused that way are listed.
#
# Outputs go to build/tests (binaries, logs, summary.txt). Exit status: number
# of failed steps.
set -u
here=$(cd "$(dirname "$0")" && pwd)
top=$(cd "$here/.." && pwd)
out=${OUT:-$top/build/tests}
export CARGO_TARGET_DIR=$out/cargo
mkdir -p "$out/bin" "$out/log"
: > "$out/summary.txt"
failed=0
LINUX44_MAX=4359

say() { printf '%s\n' "$*" | tee -a "$out/summary.txt"; }
result() { # name step status [detail]
  printf '%-24s %-10s %-6s %s\n' "$1" "$2" "$3" "${4:-}" | tee -a "$out/summary.txt"
  [ "$3" = ok ] || [ "$3" = xfail ] || failed=$((failed + 1))
}

# gate NAME BINARY PROFILE
gate() {
  if isacheck check -q --profile "$3" "$2" > "$out/log/$1.isacheck" 2>&1; then
    result "$1" isacheck ok "$(isacheck hist "$2" | sed -n 's/^== .*: \([0-9]*\) words.*/\1 words/p')"
  else
    result "$1" isacheck FAIL "$(head -3 "$out/log/$1.isacheck" | tail -2 | tr -s ' ' | tr '\n' ' ')"
  fi
}

# execute NAME BINARY CPU [args...]: normal run, then Linux 4.4 run.
execute() {
  name=$1 bin=$2 cpu=$3
  shift 3
  if QEMU_CPU=$cpu timeout 300 qemu-mipsel -strace "$bin" "$@" \
       > "$out/log/$name.run" 2> "$out/log/$name.strace"; then
    result "$name" "run $cpu" ok "$(tail -1 "$out/log/$name.run")"
  else
    result "$name" "run $cpu" FAIL "exit $?: $(tail -2 "$out/log/$name.run" | tr '\n' ' ')"
  fi
  if QEMU_CPU=$cpu QEMU_O32_SYSCALL_MAX=$LINUX44_MAX QEMU_O32_SYSCALL_LOG=1 \
       timeout 300 qemu-mipsel "$bin" "$@" > "$out/log/$name.run44" 2> "$out/log/$name.err44"; then
    refused=$(sed -n 's/^qemu: o32 system call \([0-9]*\) -> ENOSYS/\1/p' "$out/log/$name.err44" \
              | sort -un | tr '\n' ' ')
    result "$name" "linux-4.4" ok "ENOSYS fallback for: ${refused:-none}"
  else
    result "$name" "linux-4.4" FAIL "exit $?: $(tail -2 "$out/log/$name.run44" | tr '\n' ' ')"
  fi
}

say "== toolchain"
mipsel-taroko-linux-musl-clang --version | head -1 | tee -a "$out/summary.txt"
mipsel-taroko-linux-musl-gcc --version | head -1 | tee -a "$out/summary.txt"
rustc --version | tee -a "$out/summary.txt"
qemu-mipsel -version | head -1 | tee -a "$out/summary.txt"

say "== C"
for src in "$here"/c/*.c; do
  n=$(basename "$src" .c)
  extra=
  [ "$n" = unwind ] && extra="-funwind-tables -lunwind"
  for chain in clang gcc; do
    bin=$out/bin/$n-$chain
    if mipsel-taroko-linux-musl-$chain -O2 -Wall -pthread -o "$bin" "$src" $extra \
         > "$out/log/$n-$chain.build" 2>&1; then
      result "$n-$chain" build ok "$(stat -c %s "$bin") bytes"
    else
      result "$n-$chain" build FAIL "$(head -3 "$out/log/$n-$chain.build" | tr '\n' ' ')"
      continue
    fi
    if [ $chain = clang ]; then
      gate "$n-$chain" "$bin" user
      execute "$n-$chain" "$bin" Taroko
    else
      gate "$n-$chain" "$bin" user-rdhwr
      execute "$n-$chain" "$bin" Taroko-rdhwr
    fi
  done
done

# Negative control: compiler TLS through rdhwr must be caught, statically by
# isacheck and dynamically by the Taroko CPU model.
bin=$out/bin/tls-clang-rdhwr
mipsel-taroko-linux-musl-clang -O2 -pthread -mno-lexra-tls -o "$bin" "$here/c/tls.c" > /dev/null 2>&1
if isacheck check -q --profile user "$bin" > /dev/null 2>&1; then
  result tls-clang-rdhwr isacheck FAIL "rdhwr not detected"
else
  result tls-clang-rdhwr isacheck xfail "rdhwr detected"
fi
if QEMU_CPU=Taroko timeout 60 qemu-mipsel "$bin" > /dev/null 2>&1; then
  result tls-clang-rdhwr "run Taroko" FAIL "rdhwr executed"
else
  result tls-clang-rdhwr "run Taroko" xfail "rdhwr rejected"
fi

say "== Rust"
cargo_build() { # name dir [cargo args...]
  name=$1 dir=$2
  shift 2
  start=$(date +%s)
  if (cd "$dir" && cargo build --release "$@") > "$out/log/$name.build" 2>&1; then
    result "$name" build ok "$(( $(date +%s) - start )) s"
  else
    result "$name" build FAIL "$(grep -m2 -E '^error' "$out/log/$name.build" | tr '\n' ' ')"
    return 1
  fi
}
musl=$CARGO_TARGET_DIR/mipsel-taroko-linux-musl/release
none=$CARGO_TARGET_DIR/mipsel-taroko-none/release

if cargo_build rtest "$here/rust"; then
  cp "$musl/rtest" "$out/bin/rtest"
  gate rtest "$out/bin/rtest" user
  execute rtest "$out/bin/rtest" Taroko
fi
if cargo_build hello "$top/rust/hello"; then
  cp "$musl/hello" "$out/bin/hello"
  gate hello "$out/bin/hello" user
  execute hello "$out/bin/hello" Taroko
fi
if cargo_build isaprobe "$top/rust/isaprobe"; then
  cp "$musl/isaprobe" "$out/bin/isaprobe"
  isacheck check -q --profile user --skip-section .isaprobe "$out/bin/isaprobe" \
    > "$out/log/isaprobe.isacheck" 2>&1 \
    && result isaprobe isacheck ok "harness only (.isaprobe skipped)" \
    || result isaprobe isacheck FAIL "$(sed -n 2p "$out/log/isaprobe.isacheck")"
  # The MIPS16 probe makes qemu-user abort: run it last and skip it here.
  execute isaprobe "$out/bin/isaprobe" Taroko --no-mips16
fi
if cargo_build bare "$top/rust/bare" --features linux-user; then
  cp "$none/bare" "$out/bin/bare-linux-user"
  gate bare "$out/bin/bare-linux-user" user
  execute bare "$out/bin/bare-linux-user" Taroko
fi
if cargo_build bare-ram "$top/rust/bare"; then
  cp "$none/bare" "$out/bin/bare-ram"
  gate bare-ram "$out/bin/bare-ram" kernel
fi

say "== Rust IR through the patched LLVM (native thread locals)"
# rustc compiles with its own LLVM; the IR it emits for a #[thread_local]
# goes through the patched llc to show what a rustc built on it would emit.
ir=$out/ir && mkdir -p "$ir"
sed 's/"os": "none",/"os": "none",\n  "has-thread-local": true,/' \
  /opt/taroko/rust/targets/mipsel-taroko-none.json > "$ir/mipsel-taroko-tls.json"
mkdir -p "$ir/src"
printf '[package]\nname = "tl"\nversion = "0.0.0"\nedition = "2024"\n' > "$ir/Cargo.toml"
cat > "$ir/src/lib.rs" <<'EOF'
#![no_std]
#![feature(thread_local)]
#[thread_local]
static mut COUNTER: u32 = 0;
#[unsafe(no_mangle)]
pub fn bump() -> u32 {
    unsafe {
        COUNTER += 1;
        COUNTER
    }
}
EOF
if (cd "$ir" && cargo rustc --release -Zbuild-std=core -Zjson-target-spec \
      --target "$ir/mipsel-taroko-tls.json" -- --emit=llvm-ir) > "$out/log/ir.build" 2>&1; then
  ll=$(find "$CARGO_TARGET_DIR/mipsel-taroko-tls" -name 'tl-*.ll' | head -1)
  llc -O2 -relocation-model=static -mcpu=mips2 -mattr=+mips4_32,+soft-float,+noabicalls,+lexra-tls \
    -filetype=obj -o "$ir/tl-lexra.o" "$ll" \
  && llc -O2 -relocation-model=static -mcpu=mips2 -mattr=+mips4_32,+soft-float,+noabicalls \
    -filetype=obj -o "$ir/tl-rdhwr.o" "$ll"
  lx=$(llvm-objdump -d --mattr=+lexra "$ir/tl-lexra.o" | grep -c 'mflxc0')
  rd=$(llvm-objdump -d --mattr=+lexra "$ir/tl-lexra.o" | grep -c 'rdhwr')
  rd0=$(llvm-objdump -d "$ir/tl-rdhwr.o" | grep -c 'rdhwr')
  if [ "$lx" -ge 1 ] && [ "$rd" -eq 0 ] && [ "$rd0" -ge 1 ]; then
    result rust-ir-tls llc ok "+lexra-tls: $lx mflxc0, 0 rdhwr; default: $rd0 rdhwr"
  else
    result rust-ir-tls llc FAIL "mflxc0 $lx, rdhwr $rd, default rdhwr $rd0"
  fi
else
  result rust-ir-tls build FAIL "$(grep -m2 error "$out/log/ir.build" | tr '\n' ' ')"
fi

say "== system calls seen (all binaries, normal runs)"
cat "$out"/log/*.strace 2>/dev/null | sed -n 's/^[0-9]* \([a-z_0-9]*\)(.*/\1/p' | sort | uniq -c \
  | sort -rn | awk '{printf "%s(%s) ", $2, $1} END {print ""}' | tee -a "$out/summary.txt"

say "== $failed failed step(s)"
exit "$failed"
