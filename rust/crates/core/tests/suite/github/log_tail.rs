use iigy_core::CoreError;
use iigy_core::github::log_tail::{LogTail, MAX_LINE_LENGTH};

const BOM: char = '\u{FEFF}';

const REPLACEMENT: char = '\u{FFFD}';

fn read_chunks<'a>(chunks: impl IntoIterator<Item = &'a [u8]>, max_lines: i32) -> Vec<String> {
    let mut tail = LogTail::new(max_lines).unwrap();
    chunks.into_iter().for_each(|chunk| tail.feed(chunk));
    tail.finish()
}

fn read(text: &str, max_lines: i32) -> Vec<String> {
    read_chunks([text.as_bytes()], max_lines)
}

#[test]
fn 只留最後N行() {
    assert_eq!(["3", "4", "5"], *read("1\n2\n3\n4\n5\n", 3));
}

#[test]
fn 行數不足N行時全部回傳() {
    assert_eq!(["first", "second"], *read("first\nsecond\n", 200));
}

#[test]
fn 沒有結尾換行() {
    assert_eq!(["b", "c"], *read("a\nb\nc", 2));
}

#[test]
fn CRLF混LF() {
    assert_eq!(["a", "b", "c", "d", "", "e"], *read("a\r\nb\nc\r\nd\n\r\ne", 10));
}

#[test]
fn 單獨的CR也算換行() {
    // 同 .NET 的 StreamReader.ReadLine：\r、\n、\r\n 都是行尾。
    assert_eq!(["progress 10%", "progress 90%", "done"], *read("progress 10%\rprogress 90%\rdone\n", 10));
}

#[test]
fn 空行保留() {
    assert_eq!(["", "", "x", ""], *read("\n\nx\n\n", 10));
}

#[test]
fn 空串流回空清單() {
    assert!(read("", 5).is_empty());
    assert!(read_chunks([], 5).is_empty());
}

#[test]
fn 開頭的BOM去掉但內容中的不動() {
    assert_eq!(["first".to_owned(), format!("sec{BOM}ond")], *read(&format!("{BOM}first\nsec{BOM}ond\n"), 10));
}

#[test]
fn 每次只讀一個位元組時CRLF與中文也不會被切壞() {
    // CRLF 與 UTF-8 多位元組字元剛好跨過讀取邊界。
    let text = format!("{BOM}建置失敗\r\n第二行：錯誤 ✗ 😀\r\n最後一行沒有換行");

    let lines = read_chunks(text.as_bytes().chunks(1), 10);

    assert_eq!(["建置失敗", "第二行：錯誤 ✗ 😀", "最後一行沒有換行"], *lines);
}

#[test]
fn 不合法的UTF8換成替代字元而不丟例外() {
    assert_eq!([format!("ok{REPLACEMENT}"), "next".to_owned()], *read_chunks([&b"ok\xFF\nnext"[..]], 10));
}

#[test]
fn 超長的一行只留結尾() {
    let head = "h".repeat(MAX_LINE_LENGTH);
    let tail = "t".repeat(MAX_LINE_LENGTH - 4) + "END!";

    assert_eq!([tail.as_str(), "next"], *read(&format!("{head}{tail}\nnext"), 10));
}

#[test]
fn 剛好等於上限長度的一行完整保留() {
    let line = "x".repeat(MAX_LINE_LENGTH);

    assert_eq!([line.as_str()], *read(&format!("{line}\r\n"), 10));
}

fn generated_line(number: usize) -> String {
    format!("line {number:08} The quick brown fox jumps over the lazy dog.")
}

/// 邊產生邊餵，奇數行用 CRLF、偶數行用 LF，最後一行沒有換行。C# 版另外量存活的記憶體，Rust 沒有對應的 API：
/// 這裡只留結果的比對，記憶體的上限由結構保證（最後 N 行，加上目前這一行最多兩倍 `MAX_LINE_LENGTH`）。
#[test]
fn _50MB串流不整檔載入() {
    const TOTAL_BYTES: usize = 50 * 1024 * 1024;
    const CHUNK_BYTES: usize = 64 * 1024;
    const MAX_LINES: usize = 200;
    let mut tail = LogTail::new(MAX_LINES as i32).unwrap();
    let mut buffer = Vec::new();
    let mut produced = 0;
    let mut number = 0;

    while produced < TOTAL_BYTES {
        number += 1;
        let text = generated_line(number);
        let ending = match () {
            () if produced + text.len() >= TOTAL_BYTES => "",
            () if number % 2 == 1 => "\r\n",
            () => "\n",
        };
        produced += text.len() + ending.len();
        buffer.extend_from_slice(text.as_bytes());
        buffer.extend_from_slice(ending.as_bytes());
        while buffer.len() >= CHUNK_BYTES {
            let rest = buffer.split_off(CHUNK_BYTES);
            tail.feed(&std::mem::replace(&mut buffer, rest));
        }
    }
    tail.feed(&buffer);

    let expected: Vec<String> = (number - MAX_LINES + 1..=number).map(generated_line).collect();
    assert_eq!(expected, tail.finish());
}

#[test]
fn 行數必須大於0() {
    for max_lines in [0, -1] {
        assert!(matches!(LogTail::new(max_lines), Err(CoreError::Argument(_))));
    }
}
