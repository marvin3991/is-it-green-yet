//! `IsItGreenYet.exe`。程式都在函式庫（`iigy_app`），測試才用得到。

#![windows_subsystem = "windows"]

use iigy_win::memory_guard::WaitingAllocator;

/// 記憶體暫時不夠時等一下再試，不要馬上結束整個行程。
#[global_allocator]
static ALLOCATOR: WaitingAllocator = WaitingAllocator;

fn main() {
    iigy_app::startup::main();
}
