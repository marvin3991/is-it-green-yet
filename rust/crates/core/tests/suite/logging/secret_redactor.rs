use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::http::Method;
use iigy_core::logging::{ApiLog, ApiLogEntry, ErrorLog, SecretRedactor};
use iigy_core::time::TimeSpan;
use iigy_core::uri::Uri;
use iigy_test_support::{FAKE_TOKEN, ManualClock, TAIPEI, TempWorkspace};

use super::now;

/// 不符合任何 token 樣式的假 token，用來確認精確比對本身就會遮掉。
const NON_PATTERN_TOKEN: &str = "tok_TESTTOKEN000000000000000000000000000000";

const SIGNED_URL: &str =
    "https://pipelines.actions.githubusercontent.com/x/y?sig=FAKESIGNATURE&se=2026-10-24T02%3A08%3A33Z";

fn uri(text: &str) -> Uri {
    Uri::parse(text).unwrap_or_else(|| panic!("{text}"))
}

fn describe(text: &str) -> String {
    SecretRedactor::describe_url(&uri(text))
}

/// C# 的 `DescribeUrl(相對網址)`：Rust 的 `Uri` 只有絕對網址，相對的一律先對請求網址解析（`describe_redirect`）。
fn describe_relative(location: &str) -> String {
    SecretRedactor::describe_redirect(&uri("https://api.github.com"), location)
}

fn with_token(token: &str) -> SecretRedactor {
    let redactor = SecretRedactor::new();
    redactor.set_active_token(Some(token));
    redactor
}

#[test]
fn 精確遮掉目前token() {
    let redactor = with_token(NON_PATTERN_TOKEN);

    let result = redactor.redact(&format!("token={NON_PATTERN_TOKEN}，再一次 {NON_PATTERN_TOKEN}"));

    assert_eq!("token=***，再一次 ***", result);
}

#[test]
fn 精確遮掉Fixture的假token() {
    let redactor = with_token(FAKE_TOKEN);

    assert_eq!("使用 *** 失敗", redactor.redact(&format!("使用 {FAKE_TOKEN} 失敗")));
}

#[test]
fn 樣式遮掉gho與github_pat() {
    // 沒有設定目前的 token，只靠樣式比對。
    let redactor = SecretRedactor::new();
    let oauth = "gho_TESTTOKEN000000000000000000000000000000";
    let fine_grained = "github_pat_11TESTTOKEN0000_00000000000000000000000000";

    assert_eq!("a *** b *** c", redactor.redact(&format!("a {oauth} b {fine_grained} c")));
}

#[test]
fn 樣式涵蓋所有gh前綴() {
    let redactor = SecretRedactor::new();

    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        assert_eq!("x *** y", redactor.redact(&format!("x {prefix}TESTTOKEN00000000000000000000 y")), "{prefix}");
    }
}

#[test]
fn 樣式少於20碼不視為token() {
    // 前綴後只有 19 碼，不符合 spec 的 {20,}。
    let text = "ghp_TESTTOKEN0000000000";

    assert_eq!(text, SecretRedactor::new().redact(text));
}

#[test]
fn Authorization後面全遮() {
    let redactor = with_token(FAKE_TOKEN);

    assert_eq!("Authorization: ***", redactor.redact(&format!("Authorization: Bearer {FAKE_TOKEN}")));
    // 不是 token 樣式、也不是目前 token 的內容，一樣全遮。
    assert_eq!("Authorization: ***", redactor.redact("Authorization: Basic dXNlcjpwYXNz"));
}

#[test]
fn Authorization只遮到行尾且不分大小寫() {
    let text = "GET /user\r\nauthorization:Bearer abc def\r\nAccept: application/vnd.github+json\nProxy-Authorization: Basic xyz";

    assert_eq!(
        "GET /user\r\nauthorization: ***\r\nAccept: application/vnd.github+json\nProxy-Authorization: ***",
        SecretRedactor::new().redact(text)
    );
}

/// `HttpRequestMessage.ToString()` 的格式；Rust 沒有這個型別，但 C# 版留下的紀錄與別的程式的訊息長這樣。
fn request_message(url: &str, headers: &str) -> String {
    format!("Method: GET, RequestUri: '{url}', Version: 1.1, Content: <null>, Headers:\r\n{{\r\n{headers}}}")
}

#[test]
fn HttpRequestMessage的文字表示也遮掉Authorization() {
    let redactor = with_token(NON_PATTERN_TOKEN);
    let text =
        request_message("https://api.github.com/user", &format!("  Authorization: Bearer {NON_PATTERN_TOKEN}\r\n"));

    let result = redactor.redact(&text);

    assert!(!result.contains(NON_PATTERN_TOKEN));
    assert!(!result.contains("Bearer"));
    assert!(result.contains("Authorization: ***"));
}

#[test]
fn 簽名網址只留主機路徑() {
    assert_eq!(
        "pipelines.actions.githubusercontent.com/x/y?***",
        describe("https://pipelines.actions.githubusercontent.com/x/y?sig=abc")
    );
}

#[test]
fn 非api網址沒有查詢字串時不加遮罩記號() {
    assert_eq!(
        "pipelines.actions.githubusercontent.com/x/y",
        describe("https://pipelines.actions.githubusercontent.com/x/y")
    );
    assert_eq!("github.com/octo-org/sample-app", describe("https://github.com/octo-org/sample-app#readme"));
}

#[test]
fn 非api網址不帶帳密與連接埠() {
    assert_eq!("logs.example.test/a/b?***", describe("https://logs.example.test:8443/a/b?sig=abc"));
    // Rust 的 Uri 不接受帳密，轉址到這種網址整個遮掉（C# 版是 logs.example.test/a/b?***）。
    assert_eq!("***", describe_relative("https://user:secret@logs.example.test:8443/a/b?sig=abc"));
}

#[test]
fn api網址保留路徑與查詢字串() {
    let result =
        describe("https://api.github.com/repos/octo-org/sample-app/actions/runs?branch=feature%2Fa%231&per_page=30");

    assert_eq!("/repos/octo-org/sample-app/actions/runs?branch=feature%2Fa%231&per_page=30", result);
}

#[test]
fn 主機名只是開頭像api不算api網址() {
    assert_eq!("api.github.com.evil.example/x?***", describe("https://api.github.com.evil.example/x?sig=abc"));
}

#[test]
fn api主機名大小寫不同仍算api網址() {
    assert_eq!("/user?per_page=1", describe("https://API.GitHub.com/user?per_page=1"));
}

#[test]
fn 相對網址原樣回傳() {
    assert_eq!("/repos/octo-org/sample-app?x=1", describe_relative("/repos/octo-org/sample-app?x=1"));
}

#[test]
fn 省略scheme的相對網址指向其他主機時只留主機路徑() {
    // 轉址的 Location 可以是 //host/path 這種寫法。
    assert_eq!(
        "pipelines.actions.githubusercontent.com/x/y?***",
        describe_relative("//pipelines.actions.githubusercontent.com/x/y?sig=abc")
    );
}

#[test]
fn 省略scheme的相對網址指向api時保留路徑與查詢字串() {
    assert_eq!("/user?per_page=1", describe_relative("//api.github.com/user?per_page=1"));
}

#[test]
fn 不以斜線開頭的相對路徑視為api路徑() {
    assert_eq!("/repos/octo-org/sample-app?x=1", describe_relative("repos/octo-org/sample-app?x=1"));
}

#[test]
fn 解析不出主機的相對網址整個遮掉() {
    assert_eq!("***", describe_relative("//"));
    assert_eq!("***", describe_relative("///x?sig=abc"));
}

#[test]
fn http以外的網址整個遮掉() {
    // Windows 上 \\host\x?sig=abc 會被 .NET 解析成這個 file: 網址，問號變成路徑的一部分。
    assert_eq!("***", describe_relative("file://evil.example/x%3Fsig=abc"));
    assert_eq!("***", describe_relative("ftp://evil.example/x?sig=abc"));
    assert_eq!("***", describe_relative(r"\\evil.example\x?sig=abc"));
}

#[test]
fn 文字中的簽名網址遮掉查詢字串但api網址保留() {
    let text = format!(
        "原請求 https://api.github.com/repos/octo-org/sample-app/actions/jobs/1/logs?x=1；下載失敗 {SIGNED_URL}"
    );

    assert_eq!(
        "原請求 https://api.github.com/repos/octo-org/sample-app/actions/jobs/1/logs?x=1；下載失敗 pipelines.actions.githubusercontent.com/x/y?***",
        SecretRedactor::new().redact(&text)
    );
}

#[test]
fn 簽名網址之後同一行的文字一併遮掉但下一欄與下一行保留() {
    let text = format!("轉到 {SIGNED_URL} 之後的說明\t200\r\n下一行 https://api.github.com/user?per_page=1");

    assert_eq!(
        "轉到 pipelines.actions.githubusercontent.com/x/y?***\t200\r\n下一行 https://api.github.com/user?per_page=1",
        SecretRedactor::new().redact(&text)
    );
}

#[test]
fn 文字中的簽名網址查詢字串含空白時仍整段遮掉() {
    // .NET 的 Uri.ToString() 把 %20 還原成空白的樣子。
    let url = "https://results.example.test/a/b?rscd=attachment%3B filename%3Dx&sig=FAKESIGNATURE";

    assert_eq!(
        "RequestUri: 'results.example.test/a/b?***",
        SecretRedactor::new().redact(&format!("RequestUri: '{url}'"))
    );
}

#[test]
fn HttpRequestMessage的文字表示也遮掉簽名網址() {
    let text =
        request_message("https://results.example.test/a/b?rscd=attachment%3B filename%3Dx&sig=FAKESIGNATURE", "");

    let result = SecretRedactor::new().redact(&text);

    assert!(!result.contains("FAKESIGNATURE"));
    assert!(!result.contains("sig="));
    assert!(result.starts_with("Method: GET, RequestUri: 'results.example.test/a/b?***"));
}

#[test]
fn 文字中的簽名網址查詢字串含被還原的字元時仍整段遮掉() {
    // 雙引號、小於、中文、全形空白、不換行空白，.NET 的 Uri.ToString() 都會還原成原字元。
    for unescaped in ["\"", "<", "中", "\u{3000}", "\u{A0}"] {
        let text = format!("下載失敗 https://results.example.test/a/b?x=1{unescaped}2&sig=FAKESIGNATURE");

        assert_eq!("下載失敗 results.example.test/a/b?***", SecretRedactor::new().redact(&text), "{unescaped:?}");
    }
}

#[test]
fn 文字中的網址路徑含空白時簽名仍遮掉() {
    let text = "下載失敗 https://results.example.test/job logs/1.txt?sig=FAKESIGNATURE";

    // 看不出空白後面還是不是網址，從網址斷開的地方起整段遮掉。
    assert_eq!("下載失敗 results.example.test/job?***", SecretRedactor::new().redact(text));
}

#[test]
fn 文字中的網址不留帳密與連接埠() {
    let redactor = SecretRedactor::new();

    assert_eq!(
        "失敗 logs.example.test/a/b?***",
        redactor.redact("失敗 https://user:secretpw@logs.example.test:8443/a/b?sig=FAKESIGNATURE")
    );
    // 沒有查詢字串時只拿掉帳密與連接埠，後面的文字保留。
    assert_eq!(
        "代理 proxy.example.test/ 連線失敗",
        redactor.redact("代理 https://user:secretpw@proxy.example.test:8080/ 連線失敗")
    );
}

#[test]
fn api主機帶帳密時當成外部網址遮掉() {
    assert_eq!(
        "請求 api.github.com/user?***",
        SecretRedactor::new().redact("請求 https://user:secretpw@api.github.com/user?per_page=1")
    );
}

#[test]
fn api網址查詢字串裡夾帶的外部網址仍遮掉() {
    assert_eq!(
        "https://api.github.com/x?u=evil.example/y?***",
        SecretRedactor::new().redact("https://api.github.com/x?u=https://evil.example/y?sig=FAKESIGNATURE")
    );
}

#[test]
fn api網址的查詢字串含空白也保留() {
    let text = "原請求 https://api.github.com/search/issues?q=repo%3Aocto-org%2Fsample-app is%3Aopen&per_page=1";

    assert_eq!(text, SecretRedactor::new().redact(text));
}

#[test]
fn 沒有查詢字串也沒有帳密的外部網址保留原樣() {
    let text = "開啟 https://github.com/octo-org/sample-app#readme 失敗；http://localhost:8080/a 不是 https";

    assert_eq!(text, SecretRedactor::new().redact(text));
}

#[test]
fn 無法解析的網址後面有問號時整段遮掉() {
    assert_eq!("網址 ***", SecretRedactor::new().redact("網址 https://?sig=FAKESIGNATURE 結尾"));
}

#[test]
fn 一行很多網址也能在合理時間內遮完() {
    const COUNT: usize = 20_000;
    let redactor = SecretRedactor::new();
    let urls = "https://user:secretpw@logs.example.test/a ".repeat(COUNT);

    let without_query = redactor.redact(&urls);
    let with_query = redactor.redact(&(urls + SIGNED_URL));

    assert!(!without_query.contains("secretpw"));
    assert!(without_query.starts_with("logs.example.test/a logs.example.test/a "));
    assert_eq!("logs.example.test/a?***", with_query);
}

#[test]
fn 遮罩重複套用結果不變() {
    let redactor = with_token(FAKE_TOKEN);
    let once = redactor.redact(&format!("Authorization: Bearer {FAKE_TOKEN}\n{SIGNED_URL} {FAKE_TOKEN}"));

    assert_eq!(once, redactor.redact(&once));
}

#[test]
fn 沒有token時只用樣式比對且不丟例外() {
    for token in [None, Some(""), Some("   ")] {
        let redactor = SecretRedactor::new();
        redactor.set_active_token(token);

        assert_eq!("一般文字 *** 結尾", redactor.redact(&format!("一般文字 {FAKE_TOKEN} 結尾")));
        assert_eq!("一般文字", redactor.redact("一般文字"));
    }
}

#[test]
fn token前後的空白不影響精確比對() {
    let redactor = with_token(&format!("  {NON_PATTERN_TOKEN}\n"));

    assert_eq!("x *** y", redactor.redact(&format!("x {NON_PATTERN_TOKEN} y")));
}

#[test]
fn 換token後遮新的token() {
    let redactor = with_token(FAKE_TOKEN);
    redactor.set_active_token(Some(NON_PATTERN_TOKEN));

    assert_eq!("x ***", redactor.redact(&format!("x {NON_PATTERN_TOKEN}")));
}

#[test]
fn 空字串回傳空字串() {
    assert_eq!("", with_token(FAKE_TOKEN).redact(""));
}

#[test]
fn 很長的文字也能在合理時間內遮完() {
    const LENGTH: usize = 200_000;
    let redactor = with_token(FAKE_TOKEN);
    // 沒有空白、沒有查詢字串的超長網址與超長英數字串，避免樣式比對退化成平方時間。
    let text = format!("https://{} {} {FAKE_TOKEN}", "a".repeat(LENGTH), "b".repeat(LENGTH));

    let result = redactor.redact(&text);

    assert!(result.ends_with(" ***"));
    assert!(!result.contains(FAKE_TOKEN));
}

#[test]
fn 走過所有路徑後兩個log都找不到token() {
    for token in [FAKE_TOKEN, NON_PATTERN_TOKEN] {
        走過所有路徑(token);
    }
}

fn 走過所有路徑(token: &str) {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::with_offset(now(), TAIPEI);
    let redactor = Arc::new(with_token(token));
    let api_log = ApiLog::new(workspace.paths().logs_directory(), redactor.clone(), clock.clone());
    let error_log = ErrorLog::new(workspace.root(), redactor, clock);
    let runs = "https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30";
    let job_log = "https://api.github.com/repos/octo-org/sample-app/actions/jobs/7/logs";
    let write =
        |url: &str, status: i32, remaining: Option<i32>, redirect_to: Option<&str>, retry_after: Option<i32>| {
            api_log.write(&ApiLogEntry {
                method: Method::Get,
                url: uri(url),
                status_code: status,
                resource: remaining.map(|_| "core".to_owned()),
                remaining,
                limit: remaining.map(|_| 5000),
                elapsed: TimeSpan::from_millis(150),
                redirect_to: redirect_to.map(str::to_owned),
                retry_after_seconds: retry_after,
            });
        };

    // 成功與 304
    write(runs, 200, Some(4999), None, None);
    write(runs, 304, Some(4999), None, None);
    // 401：呼叫端可能把送出的標頭寫進訊息
    write("https://api.github.com/user", 401, None, None, None);
    error_log.write_message("認證失敗", &format!("401 Unauthorized，Authorization: Bearer {token}"));
    // 403（次級限流，帶 retry-after）
    write(runs, 403, Some(4000), None, Some(60));
    error_log.write_message(
        "權限不足",
        &format!("403 Forbidden；X-Accepted-GitHub-Permissions: actions=read；目前 token {token}"),
    );
    // 轉址到簽名網址，再下載（成功與過期兩種）
    write(job_log, 302, Some(3999), Some(SIGNED_URL), None);
    write(SIGNED_URL, 200, None, None, None);
    write(SIGNED_URL, 403, None, None, None);
    // 轉址目標是省略 scheme 的相對網址
    write(job_log, 302, Some(3998), Some("//pipelines.actions.githubusercontent.com/x/y?sig=FAKESIGNATURE"), None);
    // 簽名下載主機自己再回相對轉址
    write(SIGNED_URL, 302, None, Some("/z/w?sig=FAKESIGNATURE"), None);
    // 全域暫停的註記
    api_log.note(&format!("paused until 2026-10-24T10:08:33+08:00（{token}）"));
    // 錯誤：訊息與包著的錯誤都可能帶 token 或簽名網址
    error_log.write(
        "下載 job log",
        &CoreError::InvalidOperation(format!("內部錯誤，token {token}"))
            .context(format!("Response status code does not indicate success: 403 ({SIGNED_URL})")),
    );
    error_log.write_message("轉址", &format!("轉到 {SIGNED_URL}，token={token}"));
    // 網址裡的 %20 被還原成空白，還帶著帳密
    error_log.write_message(
        "轉址",
        "HTTPS 轉 HTTP，不跟隨：https://user:secretpw@results.example.test:8443/a/b?rscd=attachment%3B filename%3Dx&sig=FAKESIGNATURE",
    );

    let api_log_text = std::fs::read_to_string(workspace.paths().logs_directory().join("api.log")).unwrap();
    let error_log_text = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap();
    assert_eq!(10, api_log_text.lines().count());
    assert!(api_log_text.contains("pipelines.actions.githubusercontent.com/x/y?***"));
    assert!(error_log_text.contains("下載 job log"));
    assert!(error_log_text.contains("InvalidOperationException: 內部錯誤，token ***"));
    for content in [api_log_text, error_log_text] {
        for secret in [token, "FAKESIGNATURE", "sig=", "Bearer", "secretpw"] {
            assert!(!content.contains(secret), "{secret}");
        }
    }
}

#[test]
fn 除錯輸出不含token() {
    assert!(!format!("{:?}", with_token(FAKE_TOKEN)).contains(FAKE_TOKEN));
}
