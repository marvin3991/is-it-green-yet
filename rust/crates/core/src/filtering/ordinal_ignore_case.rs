//! .NET 的 `StringComparison.OrdinalIgnoreCase`：逐字換成大寫再比，不看語言，也不做一個字變成好幾個字的轉換。

/// `text.Contains(search, StringComparison.OrdinalIgnoreCase)`。
pub fn contains(text: &str, search: &str) -> bool {
    to_upper(text).contains(&to_upper(search))
}

/// 同一段文字的大寫；兩段文字不分大小寫相等，就是這個結果相等。
pub fn to_upper(text: &str) -> String {
    text.chars().map(char_to_upper).collect()
}

/// 沒有單字大寫的（例如 ß）不變。
fn char_to_upper(c: char) -> char {
    match c {
        // .NET 不把這兩個字當成 I 與 S。
        'ı' | 'ſ' => c,
        // 帶下標 iota 的希臘字母：Unicode 的完整大寫是兩個字，單字的對應是標題字（ᾀ → ᾈ），編號只差第 3 個位元。
        '\u{1F80}'..='\u{1FAF}' => char::from_u32(u32::from(c) | 0b1000).unwrap_or(c),
        'ᾳ' => 'ᾼ',
        'ῃ' => 'ῌ',
        'ῳ' => 'ῼ',
        _ => {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(single), None) => single,
                _ => c,
            }
        }
    }
}
