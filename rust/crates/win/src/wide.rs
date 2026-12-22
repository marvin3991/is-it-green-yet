//! Win32 的 UTF-16 字串。

/// 以 0 結尾的 UTF-16，給 Win32 的 `PCWSTR` 參數用。
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 緩衝區裡第一個 0 之前的文字；沒有 0 時是整段。
pub fn until_nul(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}
