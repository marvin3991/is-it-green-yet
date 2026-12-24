//! 寫進任何 log 之前的遮罩（SecretRedactor.cs；spec §13.4）。
//!
//! 樣式比對是手寫的掃描，規則和 C# 版的正規表示式相同；樣式全是 ASCII，所以用位元組比對、切割不會切到字元中間。

use std::fmt;

use parking_lot::RwLock;

use crate::uri::Uri;
use crate::{is_blank, tuning};

const MASK: &str = "***";

/// spec §13.4 規則 2 的 `{20,}`：前綴後面至少這麼多個字元才算 token。
const MIN_TOKEN_BODY: usize = 20;

/// 前綴 `gh?_` 中間那個字母：OAuth gho_、classic ghp_、使用者對伺服器 ghu_、伺服器對伺服器 ghs_、更新用 ghr_。
const TOKEN_KINDS: &[u8] = b"opusr";

const FINE_GRAINED_PREFIX: &[u8] = b"github_pat_";

const AUTHORIZATION: &str = "authorization";

const SCHEME_SEPARATOR: &str = "://";

/// .NET 的 `Uri.ToString()`（C# 版的字串內插、`HttpRequestMessage.ToString()` 都用它）會把 %20、%22、%3C、中文、全形空白
/// 還原成原字元，網址裡可能夾著空白與引號，看不出在哪裡結束；換行與 Tab 則一定維持 %0D、%0A、%09，
/// 所以網址最多延伸到這三個字元之前。
const SEGMENT_BREAKS: [char; 3] = ['\r', '\n', '\t'];

/// 目前 token 原值、token 樣式、Authorization 內容，以及非 api.github.com 網址的查詢字串（log 下載的簽名）。
#[derive(Default)]
pub struct SecretRedactor {
    /// 背景迴圈與 UI 執行緒都會寫 log，換 token 時要讓其他執行緒立刻看到。
    active_token: RwLock<Option<String>>,
}

impl SecretRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_active_token(&self, token: Option<&str>) {
        *self.active_token.write() = token.filter(|text| !is_blank(text)).map(|text| text.trim().to_owned());
    }

    pub fn redact(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }

        // 規則 1：目前使用中的 token 原值（精確比對，不當成樣式）。
        let result = match self.active_token.read().as_deref() {
            Some(token) => text.replace(token, MASK),
            None => text.to_owned(),
        };

        // 規則 2、3，最後是自由文字裡的簽名網址。
        mask_urls(&mask_authorization(&mask_token_patterns(&result)))
    }

    /// api.github.com → 路徑與查詢字串；其他主機 → `host/path?***`（沒有查詢字串時不加 `?***`）。
    pub fn describe_url(url: &Uri) -> String {
        if is_api_host(url) { url.path_and_query() } else { host_and_path(url, !url.query().is_empty()) }
    }

    /// 轉址的新位置（spec §14.4）。相對的 Location 依 HTTP 規則（RFC 9110 §10.2.2）對請求網址解析，
    /// 才知道新位置在哪個主機：簽名下載主機回的 `/path?sig=…` 仍是簽名主機，不是 api.github.com。
    /// 解析不出主機、或不是 http(s) 就無從判斷哪一段是簽名，整個遮掉。
    pub fn describe_redirect(request: &Uri, location: &str) -> String {
        request.join(location).map_or_else(|| MASK.to_owned(), |target| Self::describe_url(&target))
    }
}

/// 不印出 token。
impl fmt::Debug for SecretRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretRedactor")
    }
}

/// spec §13.4 規則 2：`gh[opusr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}`。
fn mask_token_patterns(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = text[search..].find('g') {
        let start = search + found;
        match token_length(&text.as_bytes()[start..]) {
            Some(length) => {
                out.push_str(&text[copied..start]);
                out.push_str(MASK);
                copied = start + length;
                search = copied;
            }
            None => search = start + 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// `text` 開頭是 token 時的長度。
fn token_length(text: &[u8]) -> Option<usize> {
    let (prefix, underscore_allowed) = match text {
        [b'g', b'h', kind, b'_', ..] if TOKEN_KINDS.contains(kind) => (4, false),
        _ if text.starts_with(FINE_GRAINED_PREFIX) => (FINE_GRAINED_PREFIX.len(), true),
        _ => return None,
    };
    let body = text[prefix..]
        .iter()
        .take_while(|byte| byte.is_ascii_alphanumeric() || (underscore_allowed && **byte == b'_'))
        .count();
    (body >= MIN_TOKEN_BODY).then_some(prefix + body)
}

/// spec §13.4 規則 3：`Authorization:` 後面到行尾一律遮掉。標頭名稱不分大小寫，所以比對也不分。
fn mask_authorization(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    while let Some(found) = text[copied..].find(':') {
        let value = copied + found + 1;
        out.push_str(&text[copied..value]);
        copied = value;
        // 名稱要整個在這一段裡：前一個冒號之前的文字已經處理過，名稱本身沒有冒號。
        let is_authorization = found >= AUTHORIZATION.len()
            && text.as_bytes()[value - 1 - AUTHORIZATION.len()..value - 1]
                .eq_ignore_ascii_case(AUTHORIZATION.as_bytes());
        if is_authorization {
            out.push(' ');
            out.push_str(MASK);
            copied = text[value..].find(['\r', '\n']).map_or(text.len(), |end| value + end);
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// 逐段（以換行與 Tab 分段）處理自由文字裡的網址。
fn mask_urls(text: &str) -> String {
    if !text.contains(SCHEME_SEPARATOR) {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len());
    for segment in text.split_inclusive(SEGMENT_BREAKS) {
        let content = segment.trim_end_matches(SEGMENT_BREAKS);
        append_masked_segment(&mut out, content);
        out.push_str(&segment[content.len()..]);
    }
    out
}

/// spec §13.4「非 api.github.com 的 URL 一律寫成 host/path?***」：網址後面同一段裡只要還有問號，
/// 就當成查詢字串從那裡開始，連同後面的文字一起換成 ***。寧可多遮，也不要因為空白或引號漏掉簽名。
fn append_masked_segment(out: &mut String, text: &str) {
    // 一段只找一次最後一個問號，一行有很多網址時也不會變成平方時間。
    let last_question_mark = text.rfind('?');
    let mut position = 0;

    while let Some((start, end)) = find_url(text, position) {
        out.push_str(&text[position..start]);
        position = end;

        let url = &text[start..end];
        let query_follows = last_question_mark.is_some_and(|at| at >= end);
        match describe_text_url(url, query_follows) {
            Some(described) => {
                out.push_str(&described);
                if query_follows {
                    // 查詢字串到這一段結尾都遮掉了，後面的網址也一起被蓋過。
                    return;
                }
            }
            None => out.push_str(url),
        }
    }

    out.push_str(&text[position..]);
}

/// 自由文字（例如錯誤訊息）裡從 `from` 起的下一個網址開頭：scheme 加上可見 ASCII（!-~）的主機與路徑，
/// 到問號、井號、引號或角括號為止。
fn find_url(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut search = from;
    loop {
        let separator = search + text[search..].find(SCHEME_SEPARATOR)?;
        let rest = separator + SCHEME_SEPARATOR.len();
        let scheme = ["https", "http"].into_iter().find(|scheme| {
            separator >= from + scheme.len()
                && bytes[separator - scheme.len()..separator].eq_ignore_ascii_case(scheme.as_bytes())
        });
        if let Some(scheme) = scheme {
            let length = bytes[rest..].iter().take_while(|byte| is_url_byte(**byte)).count();
            return Some((separator - scheme.len(), rest + length));
        }
        search = rest;
    }
}

fn is_url_byte(byte: u8) -> bool {
    byte.is_ascii_graphic() && !matches!(byte, b'?' | b'#' | b'\'' | b'"' | b'<' | b'>')
}

/// 要換上的文字；`None` 代表原樣保留。
fn describe_text_url(url: &str, query_follows: bool) -> Option<String> {
    let Some((uri, has_user_info)) = parse_text_url(url) else {
        // 解析不出主機：後面有查詢字串、或看起來帶帳密，就整個遮掉。
        return (query_follows || url.contains('@')).then(|| MASK.to_owned());
    };

    // api.github.com 的查詢字串是分頁與篩選參數，要保留；帶帳密的就當成外部網址處理。
    if is_api_host(&uri) && !has_user_info {
        return None;
    }

    // 沒有查詢字串、也沒有帳密的外部網址原樣保留，scheme 與連接埠有助於判讀（例如 HTTPS 轉 HTTP）。
    (query_follows || has_user_info).then(|| host_and_path(&uri, query_follows))
}

/// `Uri` 不接受帳密，自由文字裡的要先拿掉；第二個值是「有沒有帳密」。
fn parse_text_url(url: &str) -> Option<(Uri, bool)> {
    let (scheme, rest) = url.split_once(SCHEME_SEPARATOR)?;
    // 主機在第一個斜線結束；反斜線留給 Uri 拒絕，不能讓它後面的 @ 看起來像帳密。
    let authority = &rest[..rest.find(['/', '\\']).unwrap_or(rest.len())];
    match authority.split_once('@') {
        Some((user_info, _)) => {
            let without = format!("{scheme}{SCHEME_SEPARATOR}{}", &rest[user_info.len() + 1..]);
            Some((Uri::parse(&without)?, !user_info.is_empty()))
        }
        None => Some((Uri::parse(url)?, false)),
    }
}

fn is_api_host(url: &Uri) -> bool {
    url.host() == tuning::API_HOST
}

/// 只留主機與路徑：連接埠、片段都不寫，查詢字串（簽名）換成 ***。
fn host_and_path(url: &Uri, has_query: bool) -> String {
    let described = format!("{}{}", url.host(), url.path());
    if has_query { format!("{described}?{MASK}") } else { described }
}
