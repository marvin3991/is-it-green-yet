//! 回應標頭裡的數字。規則同 .NET 的 `int.TryParse`：看不懂或超出範圍就當成沒有。

/// `NumberStyles.Integer`：前後可以有空白，可以有正負號。
pub fn parse_integer<T: std::str::FromStr>(text: &str) -> Option<T> {
    without_trailing_nulls(text).trim_matches(is_number_white_space).parse().ok()
}

/// `NumberStyles.None`：只能是數字。
pub fn parse_digits(text: &str) -> Option<i32> {
    let digits = without_trailing_nulls(text);
    if digits.bytes().all(|byte| byte.is_ascii_digit()) { digits.parse().ok() } else { None }
}

/// .NET 不理會數字後面的 NUL。
fn without_trailing_nulls(text: &str) -> &str {
    text.trim_end_matches('\0')
}

/// .NET 剖析數字時只把這幾個 ASCII 字元當成空白，範圍比 `char.IsWhiteSpace` 小。
fn is_number_white_space(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r')
}
