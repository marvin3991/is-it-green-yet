//! 把 gh 的輸出或認證管理員讀到的文字，整理成可以放進 Authorization 標頭的 token（TokenProviders.cs 的 TokenText）。

/// 去掉前後空白（含 gh 輸出結尾的換行，spec §13.1）後的 token；
/// 是空的，或中間夾著空白、換行、控制字元、非 ASCII 字元時是 `None`（RFC 9110 §5.5 的可見字元 VCHAR，%x21–7E）。
/// 這種值不能放進標頭，不如當成沒有可用的 token。
pub fn normalize(raw: Option<&str>) -> Option<&str> {
    let token = raw?.trim();
    (!token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic())).then_some(token)
}
