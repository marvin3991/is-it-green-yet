//! 記憶體暫時不夠時撐過去：配置失敗先等一下再試，以及畫一格之前先看放不放得下。
//!
//! 穩定版的 Rust 配置失敗就直接中止行程（見 `process_info`）。這台電腦的記憶體被別的程式用光時，通常過幾秒就會還回來，
//! 所以 [`WaitingAllocator`] 先等。等太久還是沒有，就照原本的方式結束。
//!
//! 畫面另外處理：畫圖用的點陣圖建不起來時，softbuffer 是 `assert!`，會讓整個訊息迴圈結束。
//! [`frame_fits`] 先試著建一張同樣大小的，不行就跳過這一格、晚點再畫。

use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::Sleep;

/// 設計選擇：第一次重試前等這麼久，之後每次加倍，最多到 [`LONGEST_PAUSE_MS`]。
/// 記憶體不足時整台電腦都很忙，密集重試只會更忙，也不會比較快拿到。
const FIRST_PAUSE_MS: u32 = 20;
const LONGEST_PAUSE_MS: u32 = 1000;

/// 設計選擇：一次短缺最多等這麼久（所有執行緒合計），之後照原本的方式中止行程。等的時候畫面不會動，
/// 再久使用者會以為當掉了。
const PATIENCE_MS: u64 = 30_000;

/// 隔這麼久沒有配置失敗，就當成上一次短缺已經過去，重新給 [`PATIENCE_MS`]。
const RECOVERED_AFTER_MS: u64 = 5_000;

/// 這一次短缺從什麼時候開始、上一次失敗是什麼時候（開機以來的毫秒數）；0 是沒有。
static SHORTAGE_STARTED: AtomicU64 = AtomicU64::new(0);
static LAST_FAILURE: AtomicU64 = AtomicU64::new(0);

/// 等過幾次，給記錄用。
static WAITS: AtomicU32 = AtomicU32::new(0);

/// 執行檔用 `#[global_allocator]` 裝上。
pub struct WaitingAllocator;

/// 配置失敗之後等過幾次。
pub fn waits() -> u32 {
    WAITS.load(Ordering::Relaxed)
}

// SAFETY: 每個方法都原樣交給系統的配置器，只是失敗時用同樣的參數再試；參數的前提由呼叫端保證。
// 等待的那一段不配置記憶體，也不會 panic。
unsafe impl GlobalAlloc for WaitingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 同 trait 的前提。
        insist(|| unsafe { System.alloc(layout) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 同 trait 的前提。
        insist(|| unsafe { System.alloc_zeroed(layout) })
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: 同 trait 的前提；失敗時原本的區塊不變，可以再試一次。
        insist(|| unsafe { System.realloc(block, layout, new_size) })
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: 同 trait 的前提。
        unsafe { System.dealloc(block, layout) }
    }
}

fn insist(attempt: impl Fn() -> *mut u8) -> *mut u8 {
    let block = attempt();
    if !block.is_null() {
        return block;
    }
    wait_and_retry(attempt)
}

#[cold]
fn wait_and_retry(attempt: impl Fn() -> *mut u8) -> *mut u8 {
    let mut pause = FIRST_PAUSE_MS;
    loop {
        // SAFETY: 沒有前提。
        let now = unsafe { GetTickCount64() }.max(1);
        if !may_wait(now, &SHORTAGE_STARTED, &LAST_FAILURE) {
            return ptr::null_mut();
        }
        WAITS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: 沒有前提；不配置記憶體（標準函式庫的 sleep 也一樣，但沒有保證）。
        unsafe { Sleep(pause) };
        pause = (pause * 2).min(LONGEST_PAUSE_MS);
        let block = attempt();
        if !block.is_null() {
            return block;
        }
    }
}

/// 這次短缺還等不等。各執行緒共用：很多地方輪流失敗時，合計也只等 [`PATIENCE_MS`]。
fn may_wait(now: u64, started: &AtomicU64, last_failure: &AtomicU64) -> bool {
    let last = last_failure.swap(now, Ordering::Relaxed);
    if last == 0 || now.saturating_sub(last) > RECOVERED_AFTER_MS {
        started.store(now, Ordering::Relaxed);
    }
    now.saturating_sub(started.load(Ordering::Relaxed)) < PATIENCE_MS
}

/// 設計選擇：畫一格除了點陣圖本身，還要多少像素列的空間（寬 1000 的視窗約 1.5 MB），給字型與排版用。
const RESERVED_ROWS: u32 = 400;

/// 這麼大的視窗（實際像素）現在畫得出來嗎：試著建一張同樣大小、再大一點的點陣圖與它的裝置內容，馬上放掉。
pub fn frame_fits(width: u32, height: u32) -> bool {
    let side = |length: u32| i32::try_from(length.max(1)).unwrap_or(i32::MAX);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side(width),
            // 負的是由上往下，和 softbuffer 建的一樣。
            biHeight: -side(height.saturating_add(RESERVED_ROWS)),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = ptr::null_mut();
    // SAFETY: 結構填好了；沒有檔案對應，傳 null。建成的馬上刪掉，`bits` 不使用；是 null 時刪除只會失敗。
    unsafe {
        // softbuffer 每張點陣圖另外配一個裝置內容，少一樣都是 `assert!`。
        let context = CreateCompatibleDC(ptr::null_mut());
        let bitmap = CreateDIBSection(context, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        DeleteObject(bitmap);
        DeleteDC(context);
        !context.is_null() && !bitmap.is_null()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn 一般大小的視窗畫得出來_大得離譜的不行() {
        assert!(frame_fits(1000, 640));
        assert!(frame_fits(0, 0));
        assert!(!frame_fits(i32::MAX as u32, i32::MAX as u32));
        assert!(!frame_fits(u32::MAX, u32::MAX));
    }

    #[test]
    fn 失敗時等一下再試_拿到就回傳() {
        let (attempts, mut byte) = (Cell::new(0), 0u8);
        let block: *mut u8 = &mut byte;
        let before = waits();
        let result = insist(|| {
            attempts.set(attempts.get() + 1);
            if attempts.get() < 3 { ptr::null_mut() } else { block }
        });
        assert_eq!((result, attempts.get()), (block, 3));
        assert!(waits() >= before + 2);
    }

    #[test]
    fn 一次短缺合計只等三十秒_過去之後重新算() {
        let (started, last) = (AtomicU64::new(0), AtomicU64::new(0));
        let asks = |now| may_wait(now, &started, &last);
        assert!(asks(1_000));
        // 中間每隔幾秒又失敗一次，都算同一次短缺。
        for now in (5_000..=30_000).step_by(5_000) {
            assert!(asks(now), "{now}");
        }
        assert!(!asks(31_000));
        assert!(!asks(36_000));
        // 超過 5 秒沒有失敗。
        assert!(asks(41_001));
        assert!(asks(46_000));
    }
}
