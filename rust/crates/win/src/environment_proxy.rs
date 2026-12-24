//! 環境變數指定的代理伺服器：`HTTPS_PROXY`、`ALL_PROXY` 與 `NO_PROXY`。
//!
//! .NET 的 `HttpClient` 有這些變數時就不看 Windows 的代理設定，`gh` 也一樣；WinHTTP 完全不看。只靠它們上網的人，
//! 從 C# 版換過來就連不上。規則照 .NET（2026-12-24 用同樣的值實測）；這個程式只連 https，所以不看 `HTTP_PROXY`。

const HTTP_SCHEME: &str = "http://";
const DEFAULT_PORT: u16 = 80;

/// 寫成 `WinHttpOpen` 要的樣子。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EnvironmentProxy {
    pub server: String,
    /// 不經過代理的主機；沒有時是 `None`。
    pub bypass: Option<String>,
}

/// `read` 讀環境變數。`HTTPS_PROXY` 不能用時看 `ALL_PROXY`。兩個都沒有設定，或寫法是這裡做不到的（帶帳號密碼、SOCKS、
/// 和代理之間用 TLS、IPv6 位址）時是 `None`，由呼叫端用 Windows 的設定。
pub(crate) fn find(read: impl Fn(&str) -> Option<String>) -> Option<EnvironmentProxy> {
    let server = ["HTTPS_PROXY", "ALL_PROXY"].into_iter().filter_map(&read).find_map(|value| parse_server(&value))?;
    // 只有 https 走它：同 .NET，兩種協定各看各的變數。
    Some(EnvironmentProxy {
        server: format!("https={server}"),
        bypass: read("NO_PROXY").and_then(|list| bypass(&list)),
    })
}

/// `[http://]主機[:埠號]`，後面有路徑也可以。
fn parse_server(value: &str) -> Option<String> {
    let scheme = value.get(..HTTP_SCHEME.len()).filter(|start| start.eq_ignore_ascii_case(HTTP_SCHEME));
    let address = &value[scheme.map_or(0, str::len)..];
    if address.contains('@') {
        // 帶帳號密碼。要先擋掉：數字開頭的密碼看起來像埠號。
        return None;
    }
    let (host, port) = match address.rsplit_once(':') {
        // 埠號只看開頭的數字，同 .NET：`set HTTPS_PROXY=… && …` 會在後面多一個空白。
        Some((host, rest)) => (host, rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?),
        None => (address.split('/').next()?, DEFAULT_PORT),
    };
    is_host(host).then(|| format!("{host}:{port}"))
}

/// 逗號分隔。`.example.com` 是這個網域與底下的每一個，其他要整個相同；`*` 沒有特別的意思，不能原樣交給 WinHTTP。
fn bypass(list: &str) -> Option<String> {
    let hosts: Vec<String> = list
        .split(',')
        .map(str::trim)
        .filter_map(|entry| match entry.strip_prefix('.') {
            Some(domain) => is_host(domain).then(|| format!("{domain};*.{domain}")),
            None => is_host(entry).then(|| entry.to_owned()),
        })
        .collect();
    (!hosts.is_empty()).then(|| hosts.join(";"))
}

/// 名稱會放進 WinHTTP 用分號、空白與等號分隔的清單，所以只收網域名稱與 IPv4 用得到的字元。
fn is_host(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(variables: &[(&str, &str)]) -> Option<(String, Option<String>)> {
        let read =
            |name: &str| variables.iter().find(|(known, _)| *known == name).map(|(_, value)| (*value).to_owned());
        find(read).map(|proxy| (proxy.server, proxy.bypass))
    }

    #[test]
    fn 代理的寫法() {
        for (value, expected) in [
            ("proxy.test:3128", Some("https=proxy.test:3128")),
            ("http://proxy.test:3128", Some("https=proxy.test:3128")),
            ("HTTP://10.0.0.1/", Some("https=10.0.0.1:80")),
            ("proxy", Some("https=proxy:80")),
            ("proxy.test:3128 ", Some("https=proxy.test:3128")),
            ("http://proxy.test:3128/path", Some("https=proxy.test:3128")),
            ("http://proxy/path", Some("https=proxy:80")),
            ("http://user:secret@proxy.test:3128", None),
            ("http://user:3128@proxy.test", None),
            ("socks5://proxy.test:1080", None),
            ("https://proxy.test", None),
            ("http://proxy.test:port", None),
            ("http://proxy.test:99999", None),
            ("http://proxy.test:+80", None),
            ("http://[::1]:3128", None),
            ("http://", None),
            ("a;http=evil", None),
            ("中文", None),
        ] {
            let expected = expected.map(|server| (server.to_owned(), None));
            assert_eq!(found(&[("HTTPS_PROXY", value)]), expected, "{value}");
        }
    }

    #[test]
    fn 先看https的_沒有或不能用才看all_不看http的() {
        let server = |variables: &[(&str, &str)]| found(variables).map(|(server, _)| server);
        assert_eq!(server(&[("HTTPS_PROXY", "a"), ("ALL_PROXY", "b")]).as_deref(), Some("https=a:80"));
        assert_eq!(server(&[("HTTPS_PROXY", ""), ("ALL_PROXY", "b")]).as_deref(), Some("https=b:80"));
        assert_eq!(server(&[("HTTPS_PROXY", "http://a:port"), ("ALL_PROXY", "b")]).as_deref(), Some("https=b:80"));
        assert_eq!(server(&[("HTTP_PROXY", "a")]), None);
        assert_eq!(server(&[]), None);
    }

    #[test]
    fn 不經過代理的主機() {
        for (list, expected) in [
            ("a.test, B.test ,", Some("a.test;B.test")),
            (".corp.test", Some("corp.test;*.corp.test")),
            ("*", None),
            ("*.corp.test,a.test:443,x;y,a", Some("a")),
            ("", None),
        ] {
            let (_, bypass) = found(&[("HTTPS_PROXY", "p"), ("NO_PROXY", list)]).unwrap();
            assert_eq!(bypass.as_deref(), expected, "{list}");
        }
    }
}
