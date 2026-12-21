//! The program of the second core: a loop that runs the commands the first core
//! leaves in the mailbox, one at a time, and writes back what it measured.
//!
//! It runs uncached from the image (KSEG1), on its own stack in the scratch
//! area, never prints and never returns. Its stores go through [`w1`], which
//! only accepts the scratch area, the `at` words the first core named, the
//! semaphores and the registers of its own side of the interrupt tests; any
//! other address parks the core with `E_REFUSED`, where the first core sees it.

use core::ptr::{read_volatile, write_volatile};

use super::asm::*;
use super::shared::*;

#[inline(always)]
pub fn rd(a: u32) -> u32 {
    unsafe { read_volatile(a as usize as *const u32) }
}

fn mb(i: u32) -> u32 {
    rd(MB + 4 * i)
}

fn set_mb(i: u32, v: u32) {
    unsafe { write_volatile((MB + 4 * i) as usize as *mut u32, v) }
}

fn arg(i: u32) -> u32 {
    mb(MB_ARG + i)
}

fn res(i: u32, v: u32) {
    if i < MB_RN {
        set_mb(MB_R + i, v);
    }
}

fn exc_word(off: u32) -> u32 {
    rd(EXC + off)
}

fn set_exc_word(off: u32, v: u32) {
    unsafe { write_volatile((EXC + off) as usize as *mut u32, v) }
}

/// Registers the second core writes in the interrupt and semaphore tests.
const WRITABLE_REGS: [u32; 9] = [IPC1_BELL, IPC1_STAT, IPC1_EN, SW_INT0, SW_INT1, SW_EXT0, SW_EXT1, IPC_SOFT1, SYSTEM_INT1];

fn writable1(a: u32) -> bool {
    if a & 3 != 0 {
        return false;
    }
    if in_scratch(a) {
        return true;
    }
    let at = mb(MB_AT);
    let p = a & 0x1fff_ffff;
    if at != 0 && (a >= 0x8000_0000 && a < 0xc000_0000) && (p == at || p == at + 4) {
        return true;
    }
    if (SEM..SEM + 4 * SEM_COUNT).contains(&a) {
        return true;
    }
    WRITABLE_REGS.contains(&a)
}

/// The only store of the second core outside its mailbox and stack.
#[inline(never)]
pub fn w1(a: u32, v: u32) {
    if !writable1(a) {
        park(E_REFUSED, a);
    }
    unsafe { write_volatile(a as usize as *mut u32, v) }
}

fn park(code: u32, what: u32) -> ! {
    res(MB_RN - 1, what);
    set_mb(MB_ERR, code);
    set_mb(MB_PHASE, 0xdead);
    loop {}
}

/// Spins until `f()` or the time-out, in Count ticks. True if `f()` held.
fn spin_until(ticks: u32, mut f: impl FnMut() -> bool) -> bool {
    let t0 = count();
    loop {
        if f() {
            return true;
        }
        if count().wrapping_sub(t0) > ticks {
            return false;
        }
    }
}

const SPIN_TMO: u32 = 1000 * TICKS_PER_MS;

/// Waits for the first core to set flag `i` to `v`.
fn wait_flag(i: u32, v: u32) -> bool {
    spin_until(SPIN_TMO, || mb(MB_FLAG + i) == v)
}

#[unsafe(no_mangle)]
extern "C" fn core1_main(_arg: u32) -> ! {
    set_mb(MB_BOOT, prid());
    set_mb(MB_BOOT + 1, status());
    set_mb(MB_BOOT + 2, cause());
    set_mb(MB_BOOT + 3, count());
    set_mb(MB_BOOT + 4, cctl());
    set_mb(MB_BOOT + 5, unsafe { lx_estatus() });
    set_mb(MB_BOOT + 6, unsafe { lx_ecause() });
    set_mb(MB_BOOT + 7, unsafe { lx_intvec() });
    set_mb(MB_BOOT + 8, compare());
    set_mb(MB_BOOT + 9, config());
    set_mb(MB_BOOT + 10, random());
    set_mb(MB_BOOT + 11, super::sp());
    set_mb(MB_MAGIC, CORE1_MAGIC);
    let mut last = 0;
    loop {
        let c = mb(MB_CMD);
        let seq = c >> 16;
        if seq != 0 && seq != last {
            last = seq;
            set_mb(MB_ERR, E_OK);
            set_mb(MB_PHASE, c & 0xffff);
            let e = run(c & 0xffff);
            set_mb(MB_ERR, e);
            set_mb(MB_ACK, seq);
        }
    }
}

fn run(op: u32) -> u32 {
    match op {
        C_HELLO => {
            res(0, prid());
            res(1, status());
            res(2, cause());
            res(3, count());
            res(4, compare());
            res(5, cctl());
            res(6, unsafe { lx_estatus() });
            res(7, unsafe { lx_ecause() });
            res(8, unsafe { lx_intvec() });
            res(9, config());
            res(10, random());
            res(11, context());
            E_OK
        }
        C_COUNT => {
            res(0, count());
            E_OK
        }
        C_CACHED => {
            // The same function through KSEG0: fetched through the instruction
            // cache of this core.
            let f: unsafe extern "C" fn() -> u32 = unsafe { core::mem::transmute(cached(ret_600d as usize as u32) as usize) };
            let t0 = count();
            let v = unsafe { f() };
            let t1 = count();
            let v2 = unsafe { f() };
            let t2 = count();
            res(0, v);
            res(1, t1.wrapping_sub(t0));
            res(2, v2);
            res(3, t2.wrapping_sub(t1));
            E_OK
        }
        C_READ => {
            // arg0 = list address, arg1 = count; values go to LIST_OUT.
            let (list, n) = (arg(0), arg(1));
            if n > LIST_MAX || !in_scratch(list) {
                return E_ARGS;
            }
            for i in 0..n {
                let a = rd(list + 4 * i);
                w1(LIST_OUT + 4 * i, rd(a));
            }
            E_OK
        }
        C_WRITE => {
            w1(arg(0), arg(1));
            E_OK
        }
        C_EXC => exc_test(arg(0), arg(1)),
        C_BEV => {
            let s = status();
            set_status(if arg(0) != 0 { s | (1 << 22) } else { s & !(1 << 22) });
            res(0, status());
            E_OK
        }
        C_TLB => tlb_op(arg(0), arg(1), arg(2), arg(3)),
        C_TIMER => timer_op(arg(0), arg(1)),
        C_SNAP => {
            res(0, cause());
            res(1, unsafe { lx_ecause() });
            res(2, status());
            res(3, unsafe { lx_estatus() });
            res(4, count());
            E_OK
        }
        C_IRQ_WAIT => irq_wait(arg(0), arg(1), arg(2)),
        C_RING => {
            // arg0/arg1: a register and its value; arg2/arg3: a second pair, or 0.
            w1(arg(0), arg(1));
            if arg(2) != 0 {
                w1(arg(2), arg(3));
            }
            E_OK
        }
        C_ECHO => echo(arg(0), arg(1), arg(2), arg(3)),
        C_SEM => {
            let a = SEM + 4 * (arg(0) % SEM_COUNT);
            if arg(1) == 0 {
                // Read: an acquisition attempt.
                res(0, rd(a));
            } else {
                w1(a, SEM_RELEASE);
            }
            E_OK
        }
        C_SEMLOOP => sem_loop(arg(0), arg(1), arg(2)),
        C_LLSC => {
            let (a, n) = (arg(0), arg(1));
            if !in_scratch(a) {
                return E_ARGS;
            }
            set_mb(MB_FLAG + 1, 1);
            if !wait_flag(0, 1) {
                return E_TIMEOUT;
            }
            // Run cached, as the first core does.
            let f: unsafe extern "C" fn(u32, u32) -> u32 =
                unsafe { core::mem::transmute(cached(llsc_loop as usize as u32) as usize) };
            let t0 = count();
            let fails = unsafe { f(a, n) };
            res(0, fails);
            res(1, count().wrapping_sub(t0));
            res(2, rd(a));
            E_OK
        }
        C_LL => {
            if !in_scratch(arg(0)) {
                return E_ARGS;
            }
            res(0, unsafe { ll_load(arg(0)) });
            E_OK
        }
        C_SC => {
            if !in_scratch(arg(0)) {
                return E_ARGS;
            }
            res(0, unsafe { sc_store(arg(0), arg(1)) });
            E_OK
        }
        C_CACHE => cache_op(arg(0), arg(1), arg(2)),
        C_SETCOUNT => {
            let before = count();
            set_count(arg(0));
            let after = count();
            res(0, before);
            res(1, after);
            E_OK
        }
        _ => E_ARGS,
    }
}

/// Copies the last log entry of the handler to results 8..15, with the
/// number of exceptions taken during `f` in result 0.
fn with_exceptions(f: impl FnOnce() -> u32) -> u32 {
    let n0 = exc_word(X_COUNT);
    set_exc_word(X_MODE, 1);
    let v = f();
    set_exc_word(X_MODE, 0);
    let n1 = exc_word(X_COUNT);
    res(0, n1.wrapping_sub(n0));
    res(1, v);
    copy_last_entry(n1);
    E_OK
}

fn copy_last_entry(n: u32) {
    let k = n.wrapping_sub(1) & (X_ENTRIES - 1);
    for i in 0..8 {
        res(8 + i, exc_word(X_LOG + 32 * k + 4 * i));
    }
}

fn exc_test(id: u32, a: u32) -> u32 {
    match id {
        X_BREAK => with_exceptions(|| unsafe {
            x_break();
            0
        }),
        X_SYSCALL => with_exceptions(|| unsafe {
            x_syscall();
            0
        }),
        X_ADEL => {
            if !in_scratch(a) {
                return E_ARGS;
            }
            with_exceptions(|| unsafe { x_adel(a) })
        }
        X_RI => with_exceptions(|| unsafe {
            x_ri();
            0
        }),
        X_CPU => with_exceptions(|| unsafe {
            x_cpu();
            0
        }),
        X_TLBL => {
            if a >= 0x8000_0000 {
                return E_ARGS;
            }
            with_exceptions(|| unsafe { x_load(a) })
        }
        X_BREAK_IE => {
            // Interrupts enabled (IEc) with every line masked: the exception
            // must push IEc to IEp, and rfe must bring it back.
            let s = status();
            set_status((s & !0xff00) | 1);
            let r = with_exceptions(|| unsafe {
                x_break();
                status()
            });
            set_status(s);
            r
        }
        _ => E_ARGS,
    }
}

fn tlb_op(op: u32, a: u32, b: u32, c: u32) -> u32 {
    match op {
        T_SCAN => {
            // Entries holding anything, and the first such entry.
            let mut n = 0;
            let mut first = 0xffff_ffff;
            for i in 0..64 {
                let hi = unsafe { tlb_read(i) };
                let lo = entrylo();
                if hi != 0 || lo != 0 {
                    if n == 0 {
                        first = i;
                        res(2, hi);
                        res(3, lo);
                    }
                    n += 1;
                }
            }
            res(0, n);
            res(1, first);
            E_OK
        }
        T_FLUSH => {
            // As the R3000 code of Linux: every entry an unmapped KSEG0 page,
            // invalid, so that no two entries can ever match.
            for i in 0..64 {
                unsafe { tlb_write(i, 0x8000_0000 + (i << 12), 0) };
            }
            set_entryhi(0);
            E_OK
        }
        T_WRITE => {
            unsafe { tlb_write(a, b, c) };
            E_OK
        }
        T_READ => {
            let hi = unsafe { tlb_read(a) };
            res(0, hi);
            res(1, entrylo());
            E_OK
        }
        T_PROBE => {
            let old = entryhi();
            let i = unsafe { tlb_probe(a) };
            set_entryhi(old);
            res(0, i);
            E_OK
        }
        T_LOAD => {
            if a >= 0x8000_0000 {
                return E_ARGS;
            }
            with_exceptions(|| unsafe { x_load(a) })
        }
        T_STORE => {
            if a >= 0x8000_0000 {
                return E_ARGS;
            }
            with_exceptions(|| {
                unsafe { x_store(a, b) };
                0
            })
        }
        T_ASID => {
            set_entryhi(a);
            res(0, entryhi());
            E_OK
        }
        T_CONTEXT => {
            let old = context();
            set_context(a);
            res(0, context());
            set_context(old);
            res(1, context());
            E_OK
        }
        _ => E_ARGS,
    }
}

fn timer_op(op: u32, delay: u32) -> u32 {
    match op {
        TM_ARM => {
            // A Compare in the future; any write of Compare also clears a
            // pending timer interrupt.
            res(0, cause());
            let now = count();
            set_compare(now.wrapping_add(delay));
            res(1, cause());
            res(2, now);
            res(3, compare());
            E_OK
        }
        TM_ACK => {
            res(0, cause());
            set_compare(compare());
            res(1, cause());
            E_OK
        }
        TM_IRQ | TM_WAIT => {
            let n0 = exc_word(X_COUNT);
            let s = status();
            let target = count().wrapping_add(delay);
            set_compare(target);
            set_status((s & !0xff00) | (1 << 15) | 1);
            let mut after_wait = 0;
            if op == TM_WAIT {
                unsafe { cpu_wait() };
                after_wait = count();
            }
            let taken = spin_until(10 * delay.max(TICKS_PER_MS), || exc_word(X_COUNT) != n0);
            set_status(s);
            let n1 = exc_word(X_COUNT);
            res(0, n1.wrapping_sub(n0));
            res(1, target);
            res(2, after_wait);
            res(3, taken as u32);
            res(4, cause());
            // Clear the pending interrupt.
            set_compare(count().wrapping_sub(1));
            res(5, cause());
            copy_last_entry(n1);
            E_OK
        }
        _ => E_ARGS,
    }
}

/// Enables the lines `im` (Status.IM bits) and `em` (ESTATUS bits 23:16),
/// with the vectored table in INTVEC, raises flag 1, and waits until an
/// interrupt is taken or the time-out (ticks).
fn irq_wait(im: u32, em: u32, ticks: u32) -> u32 {
    let n0 = exc_word(X_COUNT);
    let s = status();
    let old_intvec = unsafe { lx_intvec() };
    res(2, cause());
    res(3, unsafe { lx_ecause() });
    unsafe {
        lx_set_intvec(c1_vtab as usize as u32);
        lx_set_estatus(em & 0x00ff_0000);
    }
    set_status((s & !0xff00) | (im & 0xff00) | 1);
    set_mb(MB_FLAG + 1, 1);
    let taken = spin_until(ticks, || exc_word(X_COUNT) != n0);
    set_status(s);
    unsafe { lx_set_estatus(0) };
    let n1 = exc_word(X_COUNT);
    res(0, n1.wrapping_sub(n0));
    res(1, taken as u32);
    res(4, cause());
    res(5, unsafe { lx_ecause() });
    unsafe { lx_set_intvec(old_intvec) };
    copy_last_entry(n1);
    E_OK
}

/// Round trips: raises flag 1, then `n` times: waits until `reg & mask`,
/// then writes `bell` with `value`. The first core acknowledges both sides
/// between turns and sets flag 2 to the turn number when the next may start.
fn echo(reg: u32, mask: u32, bell: u32, value: u32) -> u32 {
    let n = mb(MB_FLAG + 3);
    set_mb(MB_FLAG + 1, 1);
    let mut misses = 0;
    for turn in 1..=n {
        if !spin_until(100 * TICKS_PER_MS, || rd(reg) & mask != 0) {
            misses += 1;
        } else {
            w1(bell, value);
        }
        if !wait_flag(2, turn) {
            return E_TIMEOUT;
        }
    }
    res(0, misses);
    E_OK
}

/// Contention on a semaphore: `n` times, acquire (spin), increment the word,
/// release. Returns the spins and the longest spin.
fn sem_loop(sem: u32, n: u32, word: u32) -> u32 {
    if !in_scratch(word) {
        return E_ARGS;
    }
    let a = SEM + 4 * (sem % SEM_COUNT);
    set_mb(MB_FLAG + 1, 1);
    if !wait_flag(0, 1) {
        return E_TIMEOUT;
    }
    let t0 = count();
    let mut spins = 0u32;
    let mut worst = 0u32;
    for _ in 0..n {
        let mut k = 0u32;
        while rd(a) == 0 {
            k += 1;
            if k > 1_000_000 {
                res(0, spins);
                res(1, worst);
                return E_TIMEOUT;
            }
        }
        spins += k;
        worst = worst.max(k);
        w1(word, rd(word) + 1);
        w1(a, SEM_RELEASE);
    }
    res(0, spins);
    res(1, worst);
    res(2, count().wrapping_sub(t0));
    E_OK
}

fn cache_op(op: u32, a: u32, v: u32) -> u32 {
    if !in_scratch(a) {
        return E_ARGS;
    }
    match op {
        K_LOAD => res(0, unsafe { mload(a) }),
        K_STORE => unsafe { mstore(a, v) },
        K_INV_D => unsafe { cache_inv_d(a) },
        K_WBINV_D => unsafe { cache_wbinv_d(a) },
        K_CCTL_WBINV_D => unsafe { cctl_pulse(0x200) },
        K_CALL => {
            let f: unsafe extern "C" fn() -> u32 = unsafe { core::mem::transmute(a as usize) };
            res(0, unsafe { f() });
        }
        K_INV_I => unsafe { cache_inv_i(a) },
        K_CCTL_INV_I => unsafe { cctl_pulse(2) },
        K_LL => res(0, unsafe { ll_load(a) }),
        _ => return E_ARGS,
    }
    res(1, cctl());
    E_OK
}
