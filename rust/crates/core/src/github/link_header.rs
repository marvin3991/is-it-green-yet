//! 只取 Link 標頭的 rel="next"，不自己組 page（LinkHeader.cs；spec §4.1）。

use crate::is_blank;

const NEXT_RELATION: &str = "next";

/// 依 RFC 8288 的格式 `<網址>; rel="next", <網址>; rel="last"` 找出 next 的網址。
/// 網址本身可能含逗號（例如 `affiliation=owner,organization_member`），所以不能直接用逗號切開，
/// 而是逐一讀出角括號裡的網址與它後面的參數。格式錯誤的項目略過；找不到回 `None`。
pub fn next(link_header_value: Option<&str>) -> Option<String> {
    let mut rest = link_header_value.filter(|text| !is_blank(text))?;
    loop {
        let (_, after_open) = rest.split_once('<')?;
        let (url, parameters) = after_open.split_once('>')?;
        let url = url.trim();
        let (is_next, after) = read_parameters(parameters);
        if is_next && !url.is_empty() {
            return Some(url.to_owned());
        }
        rest = after;
    }
}

/// 讀出一個 link-value 的參數，直到頂層的逗號或字串結尾；回傳 rel 參數是否含 next（rel 可以是空白分隔的多個值），
/// 以及逗號之後的文字。引號內的逗號、分號不算分隔。
fn read_parameters(mut text: &str) -> (bool, &str) {
    let mut is_next = false;
    // 參數之間以分號分隔；遇到逗號就是下一個 link-value。
    while let Some(separator) = text.find([';', ',']) {
        let after = &text[separator + 1..];
        if text.as_bytes()[separator] == b',' {
            return (is_next, after);
        }

        let (name, value, rest) = read_parameter(after);
        if name.eq_ignore_ascii_case("rel") && contains_next(value) {
            is_next = true;
        }
        text = rest;
    }
    (is_next, "")
}

/// 讀出 `name=value` 或 `name="value"`；剩下的文字從下一個分號或逗號開始（不吃掉它）。
fn read_parameter(text: &str) -> (&str, &str, &str) {
    let name_end = text.find(['=', ';', ',']).unwrap_or(text.len());
    let (name, rest) = text.split_at(name_end);
    let Some(value) = rest.strip_prefix('=') else {
        // 沒有值的參數（例如單獨的 next），不是 rel。
        return (name.trim(), "", rest);
    };

    let value = value.trim_start();
    if let Some(quoted) = value.strip_prefix('"') {
        // 引號沒有關上：剩下的都當成值。
        let (value, rest) = quoted.split_once('"').unwrap_or((quoted, ""));
        return (name.trim(), value, rest);
    }

    let (value, rest) = value.split_at(value.find([';', ',']).unwrap_or(value.len()));
    (name.trim(), value.trim(), rest)
}

fn contains_next(relations: &str) -> bool {
    relations.split(' ').any(|relation| relation.trim().eq_ignore_ascii_case(NEXT_RELATION))
}
