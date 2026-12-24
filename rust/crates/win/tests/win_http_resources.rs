//! WinHTTP 傳輸層在各種時機被丟掉時不外洩、不碰已經釋放的記憶體。
//! 配置器是整個程式共用的，所以這裡只有一個測試，不和其他測試放在同一個檔。

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

use iigy_core::http::HttpTransport;
use iigy_win::WinHttpTransport;
use support::{GENEROUS, TestServer, block_on, get, post, within};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

/// 記下還沒釋放的區塊數；釋放前把內容塗掉，之後才碰到的話會當掉或讀到錯的值，不會剛好沒事。
struct CheckingAllocator;

static LIVE_BLOCKS: AtomicIsize = AtomicIsize::new(0);

const FREED: u8 = 0xDD;

// SAFETY: 都轉給系統的配置器，只多了計數與塗掉內容。
unsafe impl GlobalAlloc for CheckingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE_BLOCKS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: 前提和這個函式一樣，由呼叫端保證。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        LIVE_BLOCKS.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: 呼叫端保證 `block` 是這裡配置的、大小是 `layout`，而且之後不再用。
        unsafe {
            block.write_bytes(FREED, layout.size());
            System.dealloc(block, layout);
        }
    }
}

#[global_allocator]
static ALLOCATOR: CheckingAllocator = CheckingAllocator;

/// 每一輪的次數。漏掉一次就會多出這麼多。
const REQUESTS: u32 = 300;

/// 不是外洩的變動：WinHTTP 的執行緒池、連線池、伺服器還沒結束的執行緒。遠小於 [`REQUESTS`]。
const TOLERANCE: isize = 60;

fn handle_count() -> isize {
    let mut count = 0;
    // SAFETY: 目前行程的虛擬控制代碼一直有效；指標指向有效的區域變數。
    assert_ne!(unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) }, 0);
    isize::try_from(count).unwrap()
}

/// 依請求的路徑決定怎麼回：立刻回完、只回標頭、不回、一直送內容。
fn serve(mut connection: support::Connection) {
    const PART: [u8; 8192] = [b'x'; 8192];
    while let Some(request) = connection.read_request() {
        let path = request.split(' ').nth(1).unwrap_or_default();
        if path.starts_with("/ok") {
            connection.write("HTTP/1.1 200 OK\r\nX-Test: 1\r\nContent-Length: 5\r\n\r\nhello");
        } else if path.starts_with("/headers") {
            connection.write("HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\nhello");
            return connection.wait_closed();
        } else if path.starts_with("/silent") {
            return connection.wait_closed();
        } else {
            connection.write("HTTP/1.1 200 OK\r\n\r\n");
            while connection.write(PART) {}
            return;
        }
    }
}

/// 送出請求、讀內容，在 `limit` 到的時候不管做到哪裡都丟掉。
async fn abandon_after(transport: &WinHttpTransport, server: &TestServer, path: &str, limit: Duration) {
    let request = if path == "/silent" { post(server.url(path)) } else { get(server.url(path)) };
    let _ = tokio::time::timeout(limit, async {
        if let Ok(mut response) = transport.send(request).await {
            while let Ok(Some(_)) = response.body.chunk().await {}
        }
    })
    .await;
}

async fn one_round(server: &TestServer) {
    let transport = WinHttpTransport::new().unwrap();
    // 先建立連線，之後的時間才會落在各個階段。
    abandon_after(&transport, server, "/ok", GENEROUS).await;
    for index in 0..REQUESTS {
        let path = ["/ok", "/headers", "/silent", "/endless"][index as usize % 4];
        // 0～2.5 毫秒，用質數錯開，中止的時機才會散布在每個階段。
        let limit = Duration::from_micros(u64::from(index) * 7919 % 2500);
        abandon_after(&transport, server, path, limit).await;
        if index % 7 == 0 {
            // 完全沒有 poll 過。
            drop(transport.send(get(server.url("/ok"))));
        }
    }
    // 依序完成的請求。
    for _ in 0..REQUESTS {
        let mut response = transport.send(get(server.url("/ok"))).await.unwrap();
        let mut body = Vec::new();
        while let Some(chunk) = response.body.chunk().await.unwrap() {
            body.extend(chunk);
        }
        assert_eq!(body, b"hello");
    }
}

/// 關閉是非同步的：等到數量不再高於 `limit`，等不到就回目前的數量。
fn settle(count: impl Fn() -> isize, limit: isize) -> isize {
    const STEP: Duration = Duration::from_millis(50);
    for _ in 0..(GENEROUS.as_millis() / STEP.as_millis()) {
        if count() <= limit {
            break;
        }
        std::thread::sleep(STEP);
    }
    count()
}

#[test]
fn 各個階段中止與連續請求都不外洩() {
    let server = TestServer::start(serve);
    let live_blocks = || LIVE_BLOCKS.load(Ordering::SeqCst);

    // 第一輪讓執行緒池、連線池與各種快取長好。
    block_on(within(GENEROUS * 3, one_round(&server)));
    std::thread::sleep(Duration::from_secs(1));
    let blocks_before = live_blocks();
    let handles_before = handle_count();

    for _ in 0..2 {
        block_on(within(GENEROUS * 3, one_round(&server)));
    }

    let blocks = settle(live_blocks, blocks_before + TOLERANCE);
    let handles = settle(handle_count, handles_before + TOLERANCE);
    println!("blocks {blocks_before} -> {blocks}, handles {handles_before} -> {handles}");
    assert!(blocks <= blocks_before + TOLERANCE, "blocks {blocks_before} -> {blocks}");
    assert!(handles <= handles_before + TOLERANCE, "handles {handles_before} -> {handles}");
}
