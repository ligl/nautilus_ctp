//! Opt-in test-only allocation accounting. No allocator replacement in
//! production or ordinary latency benchmarks. Only the current synchronous
//! measuring thread is counted; no allocation or lock in the counter itself.

use std::{alloc::{GlobalAlloc, Layout, System}, cell::Cell};
use serde::Serialize;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Counts {
    pub alloc_calls: u64,
    pub alloc_bytes: u64,
    pub zeroed_calls: u64,
    pub zeroed_bytes: u64,
    pub realloc_calls: u64,
    pub realloc_old_bytes: u64,
    pub realloc_new_bytes: u64,
    pub dealloc_calls: u64,
    pub dealloc_bytes: u64,
    pub failed_calls: u64,
}

impl Counts {
    const ZERO: Self = Self { alloc_calls: 0, alloc_bytes: 0, zeroed_calls: 0,
        zeroed_bytes: 0, realloc_calls: 0, realloc_old_bytes: 0,
        realloc_new_bytes: 0, dealloc_calls: 0, dealloc_bytes: 0, failed_calls: 0 };

    pub(crate) fn add(&mut self, other: Self) {
        self.alloc_calls += other.alloc_calls;
        self.alloc_bytes += other.alloc_bytes;
        self.zeroed_calls += other.zeroed_calls;
        self.zeroed_bytes += other.zeroed_bytes;
        self.realloc_calls += other.realloc_calls;
        self.realloc_old_bytes += other.realloc_old_bytes;
        self.realloc_new_bytes += other.realloc_new_bytes;
        self.dealloc_calls += other.dealloc_calls;
        self.dealloc_bytes += other.dealloc_bytes;
        self.failed_calls += other.failed_calls;
    }
}

thread_local! {
    static ACTIVE: Cell<Option<Counts>> = const { Cell::new(None) };
}

fn record(update: impl FnOnce(&mut Counts)) {
    // The const, no-drop TLS cell does not allocate. Ignore teardown where
    // TLS is no longer available. No formatting, locks or heap use here.
    let _ = ACTIVE.try_with(|cell| {
        if let Some(mut counts) = cell.get() {
            update(&mut counts);
            cell.set(Some(counts));
        }
    });
}

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

// SAFETY: Forward exact pointers/layouts to System. Accounting never
// accesses allocation contents and has no ownership of the memory.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let result = unsafe { System.alloc(layout) };
        record(|c| {
            c.alloc_calls += 1;
            c.alloc_bytes += layout.size() as u64;
            c.failed_calls += u64::from(result.is_null());
        });
        result
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let result = unsafe { System.alloc_zeroed(layout) };
        record(|c| {
            c.zeroed_calls += 1;
            c.zeroed_bytes += layout.size() as u64;
            c.failed_calls += u64::from(result.is_null());
        });
        result
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let result = unsafe { System.realloc(ptr, layout, new_size) };
        record(|c| {
            c.realloc_calls += 1;
            c.realloc_old_bytes += layout.size() as u64;
            c.realloc_new_bytes += new_size as u64;
            c.failed_calls += u64::from(result.is_null());
        });
        result
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        record(|c| {
            c.dealloc_calls += 1;
            c.dealloc_bytes += layout.size() as u64;
        });
    }
}

struct Scope;

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with(|cell| cell.set(None));
    }
}

/// Measure one synchronous operation, excluding caller setup and output
/// consumption unless explicitly inside f. Do not nest or await.
pub(crate) fn measure<T>(f: impl FnOnce() -> T) -> (T, Counts) {
    ACTIVE.with(|cell| {
        assert!(cell.get().is_none(), "Nested allocation measurement");
        cell.set(Some(Counts::ZERO));
    });
    let guard = Scope;
    let result = std::hint::black_box(f());
    let counts = ACTIVE.with(|cell| cell.get().expect("Active allocation scope"));
    drop(guard);
    (result, counts)
}

pub(crate) fn report(path: &str, scale: usize, samples: usize, counts: Counts) {
    assert!(samples > 0 && counts.failed_calls == 0);
    println!("M5_ALLOC {}", serde_json::json!({
        "path": path, "scale": scale, "samples": samples, "counts": counts,
    }));
}

#[test]
fn allocation_counter_self_test() {
    // Explicit allocator calls with runtime-observable pointers; counting
    // optimized-away Rust allocations is not a valid calibration.
    let layout = Layout::from_size_align(64, 8).unwrap();
    let next = Layout::from_size_align(128, 8).unwrap();
    let (_, counts) = measure(|| unsafe {
        let ptr = std::hint::black_box(ALLOCATOR.alloc(layout));
        assert!(!ptr.is_null());
        let ptr = std::hint::black_box(ALLOCATOR.realloc(ptr, layout, 128));
        assert!(!ptr.is_null());
        ALLOCATOR.dealloc(ptr, next);
        let ptr = std::hint::black_box(ALLOCATOR.alloc_zeroed(layout));
        assert!(!ptr.is_null());
        ALLOCATOR.dealloc(ptr, layout);
    });
    assert_eq!(counts, Counts { alloc_calls: 1, alloc_bytes: 64,
        zeroed_calls: 1, zeroed_bytes: 64, realloc_calls: 1,
        realloc_old_bytes: 64, realloc_new_bytes: 128,
        dealloc_calls: 2, dealloc_bytes: 192, failed_calls: 0 });
    let (_, empty) = measure(|| std::hint::black_box(42));
    assert_eq!(empty, Counts::ZERO);
    let _ = std::panic::catch_unwind(|| measure(|| panic!("scope unwind calibration")));
    let (_, empty) = measure(|| ());
    assert_eq!(empty, Counts::ZERO);
}
