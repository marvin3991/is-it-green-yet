//! .NET 的 `StringComparison.OrdinalIgnoreCase`：逐字換成大寫再比，不看語言，也不做一個字變成好幾個字的轉換。

/// `text.Contains(search, StringComparison.OrdinalIgnoreCase)`。
pub fn contains(text: &str, search: &str) -> bool {
    to_upper(text).contains(&to_upper(search))
}

/// 同一段文字的大寫；兩段文字不分大小寫相等，就是這個結果相等。
pub fn to_upper(text: &str) -> String {
    text.chars().map(char_to_upper).collect()
}

fn char_to_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}
