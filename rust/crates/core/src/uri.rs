//! 網址。只支援這個程式會遇到的 http／https 絕對網址，看不懂的一律拒絕。
//!
//! 刻意比 `System.Uri` 嚴格：主機只接受 ASCII 的英數字、`-`、`.`，不接受帳號密碼、反斜線與百分號。
//! 這裡的主機判斷是「token 只送給 api.github.com」與「api.log 要不要遮掉查詢字串」的依據，
//! 解析器之間的差異（例如 `https://api.github.com\@evil.example`）會變成外洩，拒絕最安全。

use std::fmt;

/// 已經正規化的絕對網址：協定與主機是小寫，路徑至少是 `/`，路徑與查詢字串裡的非 ASCII 字元與空白已經百分號編碼。
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Uri {
    https: bool,
    host: String,
    /// 沒有寫、或寫了協定的預設連接埠時是 `None`。
    port: Option<u16>,
    path: String,
    /// 含開頭的 `?`；沒有時是空字串。
    query: String,
}

const HTTPS_PORT: u16 = 443;
const HTTP_PORT: u16 = 80;

/// 網域名稱的長度上限（RFC 1035）。
const MAX_HOST_LENGTH: usize = 253;

impl Uri {
    /// 解析絕對網址；`#` 之後的片段不保留（這個程式不需要）。
    pub fn parse(text: &str) -> Option<Self> {
        let (scheme, rest) = text.split_once("://")?;
        let https = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return None;
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                (host, Some(port.parse::<u16>().ok()?))
            }
            Some(_) => return None,
            None => (authority, None),
        };
        let valid_host = !host.is_empty()
            && host.len() <= MAX_HOST_LENGTH
            && host.split('.').all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
            && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
        if !valid_host {
            return None;
        }
        let default_port = if https { HTTPS_PORT } else { HTTP_PORT };
        let (path, query) = split_tail(tail)?;
        Some(Self {
            https,
            host: host.to_ascii_lowercase(),
            port: port.filter(|p| *p != default_port),
            path: remove_dots(&path),
            query,
        })
    }

    /// 以這個網址為基準解析 `Location`：絕對網址、`//主機/路徑`、`/路徑` 或相對路徑。
    pub fn join(&self, reference: &str) -> Option<Self> {
        if let Some(scheme_end) = reference.find(':')
            && reference[..scheme_end].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            && !reference[..scheme_end].is_empty()
        {
            return Self::parse(reference);
        }
        if reference.starts_with("//") {
            return Self::parse(&format!("{}:{reference}", self.scheme()));
        }
        let (path, query) = if reference.is_empty() || reference.starts_with('#') {
            (self.path.clone(), self.query.clone())
        } else if reference.starts_with('?') {
            (self.path.clone(), split_tail(reference)?.1)
        } else if reference.starts_with('/') {
            split_tail(reference)?
        } else {
            let folder = &self.path[..=self.path.rfind('/')?];
            split_tail(&format!("{folder}{reference}"))?
        };
        Some(Self { path: remove_dots(&path), query, ..self.clone() })
    }

    pub const fn scheme(&self) -> &'static str {
        if self.https { "https" } else { "http" }
    }

    pub const fn is_https(&self) -> bool {
        self.https
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub const fn is_default_port(&self) -> bool {
        self.port.is_none()
    }

    pub const fn port(&self) -> u16 {
        match self.port {
            Some(port) => port,
            None if self.https => HTTPS_PORT,
            None => HTTP_PORT,
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// 含開頭的 `?`；沒有時是空字串。
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn path_and_query(&self) -> String {
        format!("{}{}", self.path, self.query)
    }
}

impl fmt::Display for Uri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}", self.scheme(), self.host)?;
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        write!(f, "{}{}", self.path, self.query)
    }
}

/// 查詢字串可能帶簽名，除錯輸出只印到路徑。
impl fmt::Debug for Uri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}{}{}", self.scheme(), self.host, self.path, if self.query.is_empty() { "" } else { "?***" })
    }
}

/// 拆成路徑與查詢字串並編碼；含控制字元或反斜線時拒絕。
fn split_tail(tail: &str) -> Option<(String, String)> {
    let tail = tail.split('#').next().unwrap_or_default();
    if tail.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }
    let (path, query) = match tail.find('?') {
        Some(at) => tail.split_at(at),
        None => (tail, ""),
    };
    Some((if path.is_empty() { "/".to_owned() } else { encode_unsafe(path) }, encode_unsafe(query)))
}

/// 只編碼網址裡不能直接出現的字元，已經編碼的 `%XX` 不動。
fn encode_unsafe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_graphic() && !matches!(byte, b'"' | b'<' | b'>' | b'^' | b'`' | b'{' | b'|' | b'}') {
            out.push(byte as char);
        } else {
            push_percent(&mut out, byte);
        }
    }
    out
}

/// 去掉路徑裡的 `.` 與 `..`（RFC 3986 §5.2.4）。
fn remove_dots(path: &str) -> String {
    if !path.split('/').any(|segment| segment == "." || segment == "..") {
        return path.to_owned();
    }
    let mut kept: Vec<&str> = Vec::new();
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    for (index, segment) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        match *segment {
            "." if last => kept.push(""),
            "." => {}
            ".." => {
                kept.pop();
                if last {
                    kept.push("");
                }
            }
            other => kept.push(other),
        }
    }
    format!("/{}", kept.join("/"))
}

/// `Uri.EscapeDataString`：RFC 3986 的非保留字元以外都編碼。
pub fn escape_data_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            push_percent(&mut out, byte);
        }
    }
    out
}

fn push_percent(out: &mut String, byte: u8) {
    use fmt::Write as _;
    write!(out, "%{byte:02X}").expect("writing to a String");
}
