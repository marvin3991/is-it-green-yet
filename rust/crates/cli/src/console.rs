//! 主控台的 stdout 與 stderr，寫不出去時的行為同 .NET 的 `Console`（docs/cli.zh-TW.md）：
//! 管線的另一端先關閉、或一開始就不能寫入時，安靜地不寫，退出碼照樣是判斷的結果；其他錯誤（例如磁碟滿了）才回報。
//!
//! 不用 `println!`：它遇到關閉的管線會 panic。

use std::fs::File;
use std::io::{self, ErrorKind, IsTerminal, Write};
use std::os::windows::io::{AsHandle, BorrowedHandle};

pub fn standard_output() -> Box<dyn Write> {
    open(io::stdout())
}

pub fn standard_error() -> Box<dyn Write> {
    open(io::stderr())
}

fn open(stream: impl Write + IsTerminal + AsHandle + 'static) -> Box<dyn Write> {
    if stream.is_terminal() || can_write(stream.as_handle()) {
        Box::new(IgnoreClosedPipe(stream))
    } else {
        Box::new(io::sink())
    }
}

/// 試寫 0 個位元組：沒有 stdout、只能讀的控制代碼、另一端已經關閉的管線都會失敗。
fn can_write(handle: BorrowedHandle) -> bool {
    handle.try_clone_to_owned().and_then(|copy| File::from(copy).write(&[])).is_ok()
}

/// 寫到一半管線的另一端關閉時當成寫完了。
struct IgnoreClosedPipe<W>(W);

impl<W: Write> Write for IgnoreClosedPipe<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.0.write(bytes) {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(bytes.len()),
            result => result,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.0.flush() {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Failing(ErrorKind);

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(self.0.into())
        }
    }

    #[test]
    fn 管線的另一端關閉時不算錯誤() {
        let mut stream = IgnoreClosedPipe(Failing(ErrorKind::BrokenPipe));

        assert!(stream.write_all(b"text").is_ok());
        assert!(stream.flush().is_ok());
    }

    #[test]
    fn 其他寫入錯誤照樣回報() {
        let mut stream = IgnoreClosedPipe(Failing(ErrorKind::StorageFull));

        assert_eq!(stream.write_all(b"text").expect_err("error").kind(), ErrorKind::StorageFull);
        assert_eq!(stream.flush().expect_err("error").kind(), ErrorKind::StorageFull);
    }

    #[test]
    fn 另一端已經關閉的管線與只能讀的檔案不能寫() {
        let (reader, writer) = io::pipe().expect("pipe");
        assert!(can_write(writer.as_handle()));
        drop(reader);
        assert!(!can_write(writer.as_handle()));

        let read_only = File::open(std::env::current_exe().expect("exe")).expect("exe");
        assert!(!can_write(read_only.as_handle()));
    }
}
