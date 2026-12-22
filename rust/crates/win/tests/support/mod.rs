//! 整合測試共用的輔助。每個測試檔是自己的程式，不一定全部用到。
#![allow(dead_code)]

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use iigy_core::http::{Headers, HttpRequest, Method};
use iigy_core::uri::Uri;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// 這次執行獨一無二的名稱，不會碰到使用者正在跑的 App，也不會和同時跑的測試撞名。
pub fn unique_suffix() -> String {
    format!(".test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// 測試用的執行環境：單一執行緒，和引擎一樣。
pub fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().enable_time().build().expect("runtime").block_on(work)
}

/// 防止測試卡住的上限，遠大於實際需要的時間。
pub const GENEROUS: Duration = Duration::from_secs(20);

pub async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(limit, work).await.expect("finishes in time")
}

/// 同時處理幾個連線：測試最多同時用兩個，其餘給還沒收完尾的。
const WORKERS: usize = 6;

/// 只聽 127.0.0.1 的伺服器，每個連線交給測試的程式處理。執行緒數固定，不替每個連線開一條：
/// 這台機器的防毒軟體讓未簽章的程式每開一條執行緒要等 0.5 秒左右（2026-12-23 實測）。
pub struct TestServer {
    address: SocketAddr,
    stopping: Arc<AtomicBool>,
}

struct Worker {
    listener: TcpListener,
    stopping: Arc<AtomicBool>,
    serve: Arc<dyn Fn(Connection) + Send + Sync>,
}

impl TestServer {
    pub fn start(serve: impl Fn(Connection) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("local port");
        let address = listener.local_addr().expect("address");
        let stopping = Arc::new(AtomicBool::new(false));
        Worker { listener, stopping: stopping.clone(), serve: Arc::new(serve) }.spawn(WORKERS);
        Self { address, stopping }
    }

    pub fn url(&self, path: &str) -> Uri {
        Uri::parse(&format!("http://{}{path}", self.address)).expect("valid url")
    }

    /// 同一個連接埠，但用 https。
    pub fn https_url(&self, path: &str) -> Uri {
        Uri::parse(&format!("https://{}{path}", self.address)).expect("valid url")
    }
}

impl Worker {
    /// 由每一條執行緒開下一條，開始之後才慢慢長齊，不讓測試等。
    fn spawn(self, count: usize) {
        thread::spawn(move || {
            if count > 1 {
                let listener = self.listener.try_clone().expect("socket");
                Self { listener, stopping: self.stopping.clone(), serve: self.serve.clone() }.spawn(count - 1);
            }
            self.run();
        });
    }

    fn run(self) {
        while let Ok((stream, _)) = self.listener.accept() {
            if self.stopping.load(Ordering::SeqCst) {
                // 輪流叫醒下一條。
                if let Ok(address) = self.listener.local_addr() {
                    drop(self);
                    let _ = TcpStream::connect(address);
                }
                return;
            }
            (self.serve)(Connection { stream });
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        // 讓 accept 醒來看到旗標。
        let _ = TcpStream::connect(self.address);
    }
}

pub struct Connection {
    stream: TcpStream,
}

impl Connection {
    /// 下一個請求的標頭（含結尾的空行）；連線關閉時是 `None`。這裡的請求都沒有內容。
    pub fn read_request(&mut self) -> Option<String> {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            match self.stream.read(&mut byte) {
                Ok(0) => return None,
                Ok(_) => head.push(byte[0]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        Some(String::from_utf8(head).expect("ascii"))
    }

    /// 對方已經關掉連線時寫不出去，回 `false`。
    pub fn write(&mut self, bytes: impl AsRef<[u8]>) -> bool {
        self.stream.write_all(bytes.as_ref()).and_then(|()| self.stream.flush()).is_ok()
    }

    /// 等對方關掉連線。
    pub fn wait_closed(&mut self) {
        let mut rest = [0u8; 256];
        while matches!(self.stream.read(&mut rest), Ok(read) if read > 0) {}
    }

    pub fn finish(self) {
        let _ = self.stream.shutdown(Shutdown::Write);
    }

    /// 送出 RST，不是正常關閉：還有沒讀的資料時關閉 socket，Windows 會送 RST。
    pub fn reset(self) {
        use std::os::windows::io::AsRawSocket;
        reset_on_close(self.stream.as_raw_socket());
    }
}

/// `SO_LINGER` 設成 0 秒：關閉時直接送 RST。標準函式庫沒有這個選項。
fn reset_on_close(socket: std::os::windows::io::RawSocket) {
    #[repr(C)]
    struct Linger {
        on_off: u16,
        seconds: u16,
    }
    const SOL_SOCKET: i32 = 0xFFFF;
    const SO_LINGER: i32 = 0x0080;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn setsockopt(socket: usize, level: i32, name: i32, value: *const Linger, length: i32) -> i32;
    }
    let linger = Linger { on_off: 1, seconds: 0 };
    // SAFETY: socket 有效；這個選項的值是 LINGER 結構，長度就是它的大小。
    let result =
        unsafe { setsockopt(socket as usize, SOL_SOCKET, SO_LINGER, &raw const linger, size_of::<Linger>() as i32) };
    assert_eq!(result, 0);
}

pub fn get(url: Uri) -> HttpRequest {
    HttpRequest { method: Method::Get, url, headers: Headers::new() }
}

pub fn post(url: Uri) -> HttpRequest {
    HttpRequest { method: Method::Post, url, headers: Headers::new() }
}
