# Taroko toolchain

A reproducible C and Rust toolchain for the Realtek Taroko core (RLX5281 family, Lexra LX) of the CA8271x, packaged as a Docker image. Everything is built from source releases with pinned checksums. See [../docs/cpu.md](../docs/cpu.md) for the instruction set analysis this toolchain follows.

| Component | Version | Role |
| --- | --- | --- |
| clang, lld, LLVM tools | 23.1.7 + [patches](patches/llvm) | C compiler and linker, Mips back end only |
| compiler-rt | 23.1.7 | builtins (soft float, 64-bit division, atomics), `crtbegin`/`crtend` |
| musl | 1.2.5 + [Lexra patch](patches/musl) | C library, static |
| LLVM libunwind | 23.1.7 | Rust `panic=unwind`, `_Unwind_Backtrace` |
| GCC | Debian `gcc-mipsel-linux-gnu` | reference C chain |
| Rust | stable 1.100.1, `build-std` | user space and bare metal targets |
| QEMU user mode | 11.1.4 + [Taroko patch](patches/qemu) | test runs with a Taroko CPU model |
| [isacheck](isacheck) | | instruction set gate for every binary |

## Target

The code generated for this core is **MIPS II plus `movn`/`movz`, o32, soft float, little endian**, with three restrictions:

- no branch likely (LLVM never emits them; GCC needs `-mno-branch-likely`);
- no conditional trap for division by zero (`-mno-check-zero-division` for LLVM, `-mdivide-breaks` for GCC);
- the thread pointer is read from the Lexra register TLPTR with `mflxc0 $x, $8`, as the vendor C library does, instead of `rdhwr $29`.

Every binary the toolchain produces is checked against this set by `isacheck` (profile `user`): MIPS I, `ll`/`sc`, `sync`, `movn`/`movz`, `mflxc0 $8`, nothing else.

## Build the image

```sh
./build.sh                 # docker build -t saturn-sfu/taroko-toolchain .
```

The build compiles LLVM (Mips only), QEMU (user mode, mipsel only), compiler-rt, two musl builds and libunwind, installs Rust, and runs the lit tests of the LLVM patch and the unit tests of `isacheck`. A build from scratch takes about 16 minutes with 18 cores, most of it for LLVM; the image takes 2.4 GB.

## Use

`run.sh` runs a command in the image with the current directory mounted at the same path:

```sh
./run.sh mipsel-taroko-linux-musl-clang -O2 -pthread hello.c -o hello
./run.sh isacheck check hello
./run.sh qemu-mipsel hello          # QEMU_CPU=Taroko is the default in the image
./run.sh                            # shell
```

| Command | What it is |
| --- | --- |
| `mipsel-taroko-linux-musl-clang`, `-clang++` | clang with [mipsel-taroko-linux-musl.cfg](cc/mipsel-taroko-linux-musl.cfg): `-march=mips2 +mips4_32 -msoft-float -mno-check-zero-division -mlexra-tls`, musl sysroot, lld, compiler-rt, static |
| `mipsel-taroko-linux-musl-gcc` | [reference GCC chain](cc/mipsel-taroko-linux-musl-gcc): `-march=mips2 -mno-branch-likely -mdivide-breaks -msoft-float`, musl built by GCC (thread pointer through `rdhwr`), compiler-rt builtins |
| `mipsel-taroko-linux-musl-{ar,nm,objdump,readelf,strip,...}` | LLVM binary tools; `llvm-objdump --mattr=+lexra` decodes `mflxc0`/`mtlxc0` |
| `qemu-mipsel` | user mode emulator with the `Taroko` and `Taroko-rdhwr` CPU models |
| `isacheck` | instruction set histogram and gate |
| `cargo`, `rustc` | Rust with `RUSTC_BOOTSTRAP=1` and the targets of [rust/targets](rust/targets) |

The GCC chain does not use the libgcc of the cross compiler: that library targets another ISA level and a hard-float ABI. It links the compiler-rt builtins instead, which follow the same soft-float calling convention.

## The thread pointer

On this core `rdhwr $29` is not known to work: its encoding coincides with a Radiax store through register zero. The vendor kernel keeps the thread pointer in the LX register TLPTR (`$8`), which user mode reads with `mflxc0`. Three ways to handle thread-local storage:

| Way | Compiler | C library | Kernel requirement |
| --- | --- | --- | --- |
| **Lexra TLS** (default) | clang `-mlexra-tls` (patched LLVM) | musl with the [TLPTR patch](patches/musl) | TLPTR written by `set_thread_area` and at context switch, as the vendor kernel does |
| **No compiler TLS** | any LLVM, including the one inside `rustc`: Rust targets set `has-thread-local: false`, C code avoids `__thread` | musl with the TLPTR patch | same as above |
| **rdhwr** | unpatched clang or GCC | stock musl (`sysroot-gcc`) | `rdhwr $29` emulated by the kernel in its fault path |

The LLVM patch adds two subtarget features to the Mips back end, exposed by clang as `-mlexra` and `-mlexra-tls`:

- `lexra`: the instructions `mflxc0 rt, rd` and `mtlxc0 rt, rd` (COP0 format, `rs` = 3 and 7) in the assembler and the disassembler;
- `lexra-tls`: `llvm.thread.pointer` and the initial-exec and local-exec TLS models read the thread pointer with `mflxc0 $x, $8` instead of `rdhwr $3, $29`. clang then defines `__mips_lexra_tls`, which the musl patch keys on.

The Rust compiler embeds its own LLVM, so the Rust targets use the second way: thread locals go through `pthread_getspecific`, and no `rdhwr` is emitted. A `rustc` built on the patched LLVM could use native thread locals with the feature `+lexra-tls`; the test suite shows the code it would produce by passing the LLVM IR of a `#[thread_local]` through the patched `llc`.

## Rust

Targets, in [rust/targets](rust/targets), installed in the image under `/opt/taroko/rust/targets`:

| Target | Use | Notes |
| --- | --- | --- |
| `mipsel-taroko-linux-musl` | Linux user space | `std`, static musl, `panic=unwind` or `abort`, links through the clang driver |
| `mipsel-taroko-none` | kernel, boot code, firmware | `core`/`alloc`, static relocation, no abicalls, `panic=abort`, `rust-lld` |

Each project carries the `build-std` configuration in `.cargo/config.toml`:

```toml
[build]
target = "/opt/taroko/rust/targets/mipsel-taroko-linux-musl.json"

[unstable]
build-std = ["std", "panic_abort"]
json-target-spec = true
```

Examples:

| Project | Content |
| --- | --- |
| [rust/hello](rust/hello) | small static program (about 140 KiB with `optimize_for_size` and `-Cpanic=immediate-abort`): kernel release, a thread with its own thread local |
| [rust/isaprobe](rust/isaprobe) | runs about forty candidate instructions one by one (MIPS32, MIPS32r2, branch likely, traps, `rdhwr`, `mflxc0`, Radiax, MIPS16, load and HI/LO interlocks) and reports which ones the core executes, traps on, or executes with other semantics |
| [rust/bare](rust/bare) | `no_std` program for RAM, console on UART0; the `linux-user` feature builds the same code as a Linux executable for QEMU |
| [tests/rust](tests/rust) | runtime tests of `std`: threads, atomics, thread locals, soft float, panics and unwinding, allocation, networking, time, files |

Inline and global assembly for MIPS need `#![feature(asm_experimental_arch)]`, available through `RUSTC_BOOTSTRAP=1`.

**Known issue.** The LLVM inside `rustc` aborts on `fetch_max` and `fetch_min` of atomic integers when compiling for MIPS II: its expansion for cores without `movn` ends with a `j` that the branch expansion pass does not handle, and it does not notice that `mips4_32` provides `movn`. [patches/llvm/0002](patches/llvm) fixes both for clang; in Rust, use `fetch_update` instead.

## QEMU

The patch of [patches/qemu](patches/qemu) is for the user-mode QEMU of this image; those of [patches/qemu-system](patches/qemu-system/README.md) build the full-system `saturn-sfu` machine, apart from the image. The user-mode patch adds two CPU models to `qemu-mipsel`:

- `Taroko`: MIPS II with `movn`/`movz` and `mflxc0 $x, $8` readable in user mode (it returns the thread pointer set by `set_thread_area`). MIPS32 instructions (`mul`, `madd`, `clz`...), MIPS32r2 instructions (`ext`, `seb`, `synci`...), `pref`, the FPU and `rdhwr` raise a reserved instruction exception (`SIGILL`). A binary that runs on this model does not depend on instructions the core is known to lack. `rotr` and `rotrv` execute as `srl` and `srlv`, as on a pre-MIPS32r2 core.
- `Taroko-rdhwr`: the same, with `rdhwr $29` executed as a kernel emulating it would.

Branch likely and conditional traps are MIPS II instructions and execute on both models; `isacheck` rejects them statically.

Two environment variables reproduce an older kernel:

- `QEMU_O32_SYSCALL_MAX=4359`: system calls numbered above 4359 fail with `ENOSYS`, as on Linux 4.4, whose last o32 system call is `mlock2` (4359);
- `QEMU_O32_SYSCALL_LOG=1`: each call refused that way is reported on stderr.

## isacheck

```sh
isacheck check [--profile user|user-rdhwr|kernel|mips1] [--allow insn] [--deny insn] [--skip-section name] elf...
isacheck hist [--json file] elf...
isacheck raw file start end vaddr
```

Its decoder is its own: disassemblers that only know MIPS32r2 decode the Radiax words of major opcode `0x1f` as SPECIAL3 instructions. `check` exits with status 1 and lists each rejected instruction with up to five addresses and their symbols. `hist` also counts the load-use and HI/LO hazards that only an interlocked core tolerates. Two kinds of words in executable sections are counted as data: the padding lld writes between input sections (`0x04170001`), and the words that follow the delay slot of a short forward `bal` when they do not decode as MIPS I instructions (the position-independent start-up idiom `bal 1f; nop; .gpword ...; 1:` of musl).

Profiles: `user` (MIPS I, `ll`/`sc`, `sync`, `movn`/`movz`, `mflxc0 $8`); `user-rdhwr` (adds `rdhwr $29`); `kernel` (adds `mfc0`/`mtc0` without select, `tlbr`/`tlbwi`/`tlbwr`/`tlbp`, `rfe`, `cache`, `mflxc0`/`mtlxc0`); `mips1`.

## Tests

```sh
./run.sh tests/run-tests.sh
```

For each C program of [tests/c](tests/c) (threads, atomics, TLS, soft float, allocation, networking, unwinding, integer helpers), built by both chains, and for each Rust program: build, `isacheck`, run under `qemu-mipsel -cpu Taroko` (`Taroko-rdhwr` for the GCC chain), then run again with `QEMU_O32_SYSCALL_MAX=4359` and list the system calls that fell back. A negative control builds the TLS test with `-mno-lexra-tls` and expects both `isacheck` and the `Taroko` model to reject it. Results go to `build/tests/summary.txt`.

## Running on the vendor Linux

The binaries are static and need nothing from the vendor root file system. Copy them to a tmpfs such as `/tmp`, make them executable and run them.

- **System calls.** The vendor kernel is Linux 4.4. musl 1.2.5 tries the 64-bit time system calls (4403 and up) and `statx` first and falls back to the older calls on `ENOSYS`; the Rust standard library falls back the same way. The test suite runs every program with the limit of Linux 4.4.
- **Instructions.** The binaries need `ll`/`sc`, `sync` and `movn`/`movz`, which the vendor firmware also uses, and `mflxc0 $8` from user mode, which the vendor C library uses for its thread pointer.
- **Order.** Run `isaprobe` first: it reports what the core does with every instruction this toolchain avoids, and confirms the ones it relies on.

## Patches

| Patch | Content |
| --- | --- |
| [patches/llvm/0001](patches/llvm) | Mips: `lexra` and `lexra-tls` features, `MFLXC0`/`MTLXC0` with their own decoder table (the `rs` = 3 encoding is shared with the virtualization ASE `mfgc0`), thread pointer selection, scheduling entries; clang: `-mlexra`, `-mlexra-tls`, `__mips_lexra_tls`; lit tests for code generation, assembler, disassembler, driver and preprocessor |
| [patches/llvm/0002](patches/llvm) | Mips: atomic min/max loops use `movn`/`movz` whenever `mips4_32` is present, and an unconditional `b` instead of `j` on cores without them; regression test |
| [patches/musl](patches/musl) | `__get_tp` reads TLPTR with `mflxc0` when `__mips_lexra_tls` is defined |
| [patches/qemu](patches/qemu) | `Taroko` and `Taroko-rdhwr` CPU models, `mflxc0 $8` in user mode, `mul` rejected on them, o32 system call limit |

## Limits

- The ISA subset relies on the analysis of the vendor firmware; `isaprobe` has to confirm it on the core, in particular `sync` and `mflxc0 $8` from user mode.
- QEMU does not model the load and HI/LO interlocks (it has no delay of any kind) nor the Lexra MMU and caches: it checks instruction sets and run-time behaviour, not timing.
- `rdhwr` on the real core is expected to fault as a store, not as a reserved instruction; the `Taroko` model raises a reserved instruction instead.
- Rust needs `RUSTC_BOOTSTRAP=1` for JSON targets, `build-std` and MIPS assembly.
- No dynamic linking and no C++ standard library.
