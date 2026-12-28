//! Runtime tests of std on the Taroko target: threads, atomics, thread
//! locals, soft float, panics and unwinding, allocation, networking, time,
//! files. Each section prints "<name>: ok" or the failed checks; the exit
//! status is the number of failed sections.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::panic;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU16, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Section {
    name: &'static str,
    failed: Vec<String>,
}

impl Section {
    fn new(name: &'static str) -> Self {
        Section { name, failed: Vec::new() }
    }
    fn check(&mut self, cond: bool, what: &str) {
        if !cond {
            self.failed.push(what.to_string());
        }
    }
}

macro_rules! check {
    ($s:expr, $cond:expr) => {
        $s.check($cond, concat!(line!(), ": ", stringify!($cond)))
    };
}

fn threads(s: &mut Section) {
    let counter = Arc::new(Mutex::new(0u64));
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let (c, b) = (counter.clone(), barrier.clone());
            thread::Builder::new()
                .name(format!("worker{i}"))
                .stack_size(64 * 1024)
                .spawn(move || {
                    b.wait();
                    for _ in 0..5000 {
                        *c.lock().unwrap() += 1;
                    }
                    thread::current().name().unwrap().to_string()
                })
                .unwrap()
        })
        .collect();
    for (i, h) in handles.into_iter().enumerate() {
        check!(s, h.join().unwrap() == format!("worker{i}"));
    }
    check!(s, *counter.lock().unwrap() == 40_000);

    let rw = Arc::new(RwLock::new(vec![1, 2, 3]));
    let r2 = rw.clone();
    thread::spawn(move || r2.write().unwrap().push(4)).join().unwrap();
    check!(s, rw.read().unwrap().len() == 4);

    let (tx, rx) = mpsc::channel();
    for i in 0..4u32 {
        let tx = tx.clone();
        thread::spawn(move || tx.send(i * i).unwrap());
    }
    drop(tx);
    check!(s, rx.iter().sum::<u32>() == 14);

    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let p2 = pair.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        *p2.0.lock().unwrap() = true;
        p2.1.notify_one();
    });
    let (m, cv) = &*pair;
    let g = cv.wait_while(m.lock().unwrap(), |ready| !*ready).unwrap();
    check!(s, *g);
    let scoped = thread::scope(|sc| {
        let a = sc.spawn(|| 20);
        let b = sc.spawn(|| 22);
        a.join().unwrap() + b.join().unwrap()
    });
    check!(s, scoped == 42);
    check!(s, thread::available_parallelism().map(|n| n.get() >= 1).unwrap_or(true));
}

fn atomics(s: &mut Section) {
    static A32: AtomicU32 = AtomicU32::new(0);
    static NEG: AtomicI32 = AtomicI32::new(0);
    let hs: Vec<_> = (0..4)
        .map(|_| {
            thread::spawn(|| {
                for _ in 0..20000 {
                    A32.fetch_add(1, Ordering::SeqCst);
                    NEG.fetch_sub(2, Ordering::AcqRel);
                }
            })
        })
        .collect();
    hs.into_iter().for_each(|h| h.join().unwrap());
    check!(s, A32.load(Ordering::SeqCst) == 80_000);
    check!(s, NEG.load(Ordering::SeqCst) == -160_000);
    let b = AtomicU8::new(250);
    check!(s, b.fetch_add(10, Ordering::Relaxed) == 250 && b.load(Ordering::Relaxed) == 4);
    let h = AtomicU16::new(7);
    check!(s, h.compare_exchange(7, 9, Ordering::AcqRel, Ordering::Acquire) == Ok(7));
    // The LLVM inside rustc fails on these two for MIPS II; the patched lld,
    // which generates the code here, does not.
    check!(s, h.fetch_max(3, Ordering::AcqRel) == 9);
    check!(s, h.fetch_min(3, Ordering::AcqRel) == 9);
    check!(s, h.load(Ordering::Relaxed) == 3);
    let u = AtomicUsize::new(0b1010);
    check!(s, u.fetch_xor(0b1111, Ordering::SeqCst) == 0b1010 && u.load(Ordering::SeqCst) == 0b0101);
    let flag = AtomicBool::new(false);
    check!(s, !flag.swap(true, Ordering::SeqCst) && flag.load(Ordering::SeqCst));
    std::sync::atomic::fence(Ordering::SeqCst);
}

thread_local! {
    static TL: Cell<u32> = const { Cell::new(5) };
    static TL_HEAP: RefCell<Vec<u32>> = RefCell::new(vec![1, 2, 3]);
}

struct DropFlag(Arc<AtomicU32>);
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
thread_local!(static TL_DROP: RefCell<Option<DropFlag>> = const { RefCell::new(None) });

fn tls(s: &mut Section) {
    let drops = Arc::new(AtomicU32::new(0));
    let hs: Vec<_> = (1..=6u32)
        .map(|i| {
            let d = drops.clone();
            thread::spawn(move || {
                TL_DROP.with(|t| *t.borrow_mut() = Some(DropFlag(d)));
                let first = TL.get();
                for _ in 0..1000 {
                    TL.set(TL.get() + i);
                }
                TL_HEAP.with(|v| v.borrow_mut().push(i));
                (first, TL.get(), TL_HEAP.with(|v| v.borrow().len()), thread::current().id())
            })
        })
        .collect();
    let mut ids = Vec::new();
    for (i, h) in hs.into_iter().enumerate() {
        let (first, last, len, id) = h.join().unwrap();
        let i = i as u32 + 1;
        check!(s, first == 5 && last == 5 + 1000 * i && len == 4);
        ids.push(id);
    }
    check!(s, TL.get() == 5);
    ids.sort_by_key(|id| format!("{id:?}"));
    ids.dedup();
    check!(s, ids.len() == 6);
    // Thread-local destructors ran when the threads exited.
    check!(s, drops.load(Ordering::SeqCst) == 6);
}

fn float(s: &mut Section) {
    let third = std::hint::black_box(1.0f64) / 3.0;
    check!(s, format!("{third:.17}") == "0.33333333333333331");
    check!(s, (2.0f64.sqrt() - std::f64::consts::SQRT_2).abs() < 1e-15);
    check!(s, ((std::f64::consts::PI / 6.0).sin() - 0.5).abs() < 1e-15);
    check!(s, (10f64.ln().exp() - 10.0).abs() < 1e-13);
    check!(s, (2.5f32 * 4.0) as i32 == 10);
    check!(s, "6.02214076e23".parse::<f64>().unwrap() == 6.02214076e23);
    check!(s, f64::NAN.is_nan() && (1.0f64 / std::hint::black_box(0.0)).is_infinite());
    check!(s, (-1e15f64 - 0.5) as i64 == -1_000_000_000_000_000);
    check!(s, (u64::MAX as f64) as u64 == u64::MAX);
    check!(s, (-1.5f64) as u32 == 0 && f64::NAN as i32 == 0);
    check!(s, 1.0e300f64 * 1.0e300 == f64::INFINITY);
    check!(s, (0.1f32 + 0.2f32).to_bits() == 0x3e99999a);
    check!(s, u64::MAX / std::hint::black_box(7) == 2635249153387078802);
    check!(s, i128::MAX / std::hint::black_box(3) == 56713727820156410577229101238628035242);
    check!(s, std::hint::black_box(0x0001_2345u32).leading_zeros() == 15);
    check!(s, std::hint::black_box(0x1122_3344u32).swap_bytes() == 0x4433_2211);
    check!(s, std::hint::black_box(0x1234_5678u32).rotate_right(8) == 0x7812_3456);
}

#[derive(Debug)]
struct Boom(u32);

/// Panic message, whether the payload is a `&'static str` (constant format
/// arguments) or a `String`.
fn payload(e: &(dyn std::any::Any + Send)) -> Option<String> {
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
}

fn panics(s: &mut Section) {
    let drops = Arc::new(AtomicU32::new(0));
    panic::set_hook(Box::new(|_| {}));
    let d = drops.clone();
    let r = panic::catch_unwind(move || {
        let _a = DropFlag(d.clone());
        let _b = DropFlag(d.clone());
        let v: Vec<u32> = Vec::new();
        v[std::hint::black_box(3)]
    });
    check!(s, r.is_err());
    check!(s, drops.load(Ordering::SeqCst) == 2);
    let r = panic::catch_unwind(|| panic::panic_any(Boom(42)));
    check!(s, matches!(r.as_ref().err().and_then(|e| e.downcast_ref::<Boom>()), Some(Boom(42))));
    let r = panic::catch_unwind(|| {
        let x: Option<u32> = std::hint::black_box(None);
        x.expect("expected failure")
    });
    check!(s, r.err().and_then(|e| payload(&*e)).as_deref() == Some("expected failure"));
    // Panic in another thread, observed through join.
    let h = thread::spawn(|| -> u32 { panic!("thread {}", 7) });
    let e = h.join().unwrap_err();
    check!(s, payload(&*e).as_deref() == Some("thread 7"));
    // A poisoned mutex after a panic while locked.
    let m = Arc::new(Mutex::new(1));
    let m2 = m.clone();
    let _ = thread::spawn(move || {
        let _g = m2.lock().unwrap();
        panic!("poison");
    })
    .join();
    check!(s, m.is_poisoned());
    // Unwinding through several frames.
    #[inline(never)]
    fn deep(n: u32) -> u32 {
        if n == 0 {
            panic!("bottom")
        }
        deep(n - 1) + 1
    }
    check!(s, panic::catch_unwind(|| deep(50)).is_err());
    let _ = panic::take_hook();
    let bt = std::backtrace::Backtrace::force_capture();
    check!(s, matches!(bt.status(), std::backtrace::BacktraceStatus::Captured));
}

fn alloc(s: &mut Section) {
    let mut v: Vec<u64> = Vec::new();
    for i in 0..200_000u64 {
        v.push(i * i);
    }
    check!(s, v[199_999] == 199_999 * 199_999);
    v.truncate(10);
    v.shrink_to_fit();
    check!(s, v.capacity() >= 10 && v.len() == 10);
    let big = vec![0x5au8; 32 << 20];
    check!(s, big.iter().step_by(4096).all(|&b| b == 0x5a));
    drop(big);
    let mut m = HashMap::new();
    for i in 0..50_000u32 {
        m.insert(format!("key{i}"), i);
    }
    check!(s, m.len() == 50_000 && m["key4242"] == 4242);
    let b: BTreeMap<u32, String> = (0..1000).map(|i| (i, i.to_string())).collect();
    check!(s, b.range(500..).next().map(|(k, _)| *k) == Some(500));
    let hs: Vec<_> = (0..4)
        .map(|t| {
            thread::spawn(move || {
                let mut keep = Vec::new();
                for i in 0..20_000usize {
                    let x = vec![t as u8; (i * 7919) % 3000 + 1];
                    if i % 3 == 0 {
                        keep.push(x);
                    }
                }
                keep.iter().all(|x| x.iter().all(|&b| b == t as u8))
            })
        })
        .collect();
    check!(s, hs.into_iter().all(|h| h.join().unwrap()));
    let layout = std::alloc::Layout::from_size_align(4096, 4096).unwrap();
    unsafe {
        let p = std::alloc::alloc_zeroed(layout);
        check!(s, !p.is_null() && p as usize % 4096 == 0 && *p == 0);
        std::alloc::dealloc(p, layout);
    }
}

fn net(s: &mut Section) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let srv = thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut buf = [0u8; 64];
        let n = c.read(&mut buf).unwrap();
        c.write_all(&buf[..n]).unwrap();
    });
    let mut c = TcpStream::connect(addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    c.set_nodelay(true).unwrap();
    c.write_all(b"taroko tcp echo").unwrap();
    let mut buf = [0u8; 15];
    c.read_exact(&mut buf).unwrap();
    check!(s, &buf == b"taroko tcp echo");
    srv.join().unwrap();

    let u1 = UdpSocket::bind("127.0.0.1:0").unwrap();
    let u2 = UdpSocket::bind("127.0.0.1:0").unwrap();
    u2.send_to(b"dgram", u1.local_addr().unwrap()).unwrap();
    u1.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut b = [0u8; 16];
    let (n, from) = u1.recv_from(&mut b).unwrap();
    check!(s, &b[..n] == b"dgram" && from == u2.local_addr().unwrap());
    let r = TcpStream::connect_timeout(&"127.0.0.1:1".parse().unwrap(), Duration::from_secs(2));
    check!(s, r.is_err());
    use std::net::ToSocketAddrs;
    check!(s, ("127.0.0.1", 80).to_socket_addrs().map(|mut a| a.next().is_some()).unwrap_or(false));
}

fn time(s: &mut Section) {
    let t0 = Instant::now();
    thread::sleep(Duration::from_millis(30));
    let dt = t0.elapsed();
    check!(s, dt >= Duration::from_millis(25) && dt < Duration::from_secs(5));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    check!(s, now.as_secs() > 1_500_000_000);
    // Timed waits: futex with a timeout.
    let m = Mutex::new(());
    let cv = Condvar::new();
    let t1 = Instant::now();
    let (_g, r) = cv.wait_timeout(m.lock().unwrap(), Duration::from_millis(40)).unwrap();
    check!(s, r.timed_out() && t1.elapsed() >= Duration::from_millis(35));
    // Consume a wake-up token left by earlier threads, then time out.
    thread::park_timeout(Duration::ZERO);
    let t2 = Instant::now();
    thread::park_timeout(Duration::from_millis(20));
    check!(s, t2.elapsed() >= Duration::from_millis(15));
    let (tx, rx) = mpsc::channel::<u8>();
    check!(s, rx.recv_timeout(Duration::from_millis(20)).is_err());
    drop(tx);
}

fn files(s: &mut Section) {
    let dir = std::env::temp_dir().join(format!("rtest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("data.bin");
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&p, &data).unwrap();
    let md = std::fs::metadata(&p).unwrap();
    check!(s, md.len() == 100_000 && md.is_file());
    check!(s, md.modified().is_ok());
    check!(s, std::fs::read(&p).unwrap() == data);
    let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    check!(s, entries.len() == 1);
    std::fs::rename(&p, dir.join("moved")).unwrap();
    check!(s, !p.exists() && dir.join("moved").exists());
    std::fs::remove_dir_all(&dir).unwrap();
    check!(s, !dir.exists());
    check!(s, std::env::current_exe().is_ok());
    check!(s, std::env::args().count() >= 1);
}

/// Sums of 32x32-bit products, compiled to madd/maddu/msub/msubu chains.
fn mac(s: &mut Section) {
    #[inline(never)]
    fn dot(a: &[u32], b: &[u32]) -> u64 {
        a.iter().zip(b).fold(0, |t: u64, (&x, &y)| t.wrapping_add(x as u64 * y as u64))
    }
    #[inline(never)]
    fn cross(a: [i32; 2], b: [i32; 2]) -> i64 {
        (a[0] as i64 * b[1] as i64).wrapping_sub(a[1] as i64 * b[0] as i64)
    }
    /// The same product from shifts and additions.
    fn slow(a: u32, b: u32) -> u64 {
        (0..32).filter(|i| b >> i & 1 != 0).fold(0u64, |t, i| t.wrapping_add((a as u64) << i))
    }
    let mut x = 0x9e37_79b9u32;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    for _ in 0..2000 {
        let a = std::array::from_fn::<u32, 7, _>(|_| next());
        let b = std::array::from_fn::<u32, 7, _>(|_| next());
        let sum = a.iter().zip(&b).fold(0u64, |t, (&x, &y)| t.wrapping_add(slow(x, y)));
        check!(s, dot(&a, &b) == sum);
        let (p, q) = ([a[0] as i32, a[1] as i32], [b[0] as i32, b[1] as i32]);
        let signed = |x: i32, y: i32| {
            let m = slow(x.unsigned_abs(), y.unsigned_abs()) as i64;
            if (x < 0) != (y < 0) { m.wrapping_neg() } else { m }
        };
        check!(s, cross(p, q) == signed(p[0], q[1]).wrapping_sub(signed(p[1], q[0])));
    }
}

fn main() {
    let sections: &[(&str, fn(&mut Section))] = &[
        ("threads", threads),
        ("atomics", atomics),
        ("mac", mac),
        ("tls", tls),
        ("float", float),
        ("panic", panics),
        ("alloc", alloc),
        ("net", net),
        ("time", time),
        ("files", files),
    ];
    let only: Vec<String> = std::env::args().skip(1).collect();
    let mut failed = 0;
    for (name, f) in sections {
        if !only.is_empty() && !only.iter().any(|o| o == name) {
            continue;
        }
        let mut s = Section::new(name);
        let r = panic::catch_unwind(panic::AssertUnwindSafe(|| f(&mut s)));
        if let Err(e) = r {
            let msg = payload(&*e).unwrap_or_default();
            s.failed.push(format!("panicked: {msg}"));
        }
        if s.failed.is_empty() {
            println!("{}: ok", s.name);
        } else {
            failed += 1;
            println!("{}: FAIL", s.name);
            for f in &s.failed {
                println!("  {f}");
            }
        }
    }
    std::process::exit(failed);
}
