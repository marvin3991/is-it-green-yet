//! 只檢查要交給系統的內容，不真的開啟。

use super::*;
use crate::wide::until_nul;

fn url(text: &str) -> Uri {
    Uri::parse(text).unwrap_or_else(|| panic!("{text}"))
}

#[test]
fn 網址原樣傳給系統() {
    for text in [
        "https://github.com/a/b/actions/runs/1",
        "https://github.com/a/b/tree/feat/%E4%B8%AD%E6%96%87%20%231",
        "https://github.com/a/b?q=a&b=%22c%22|calc.exe",
    ] {
        let parsed = url(text);
        let target = url_target(&parsed).unwrap();
        assert_eq!(target.last(), Some(&0));
        assert_eq!(until_nul(&target), parsed.to_string());
        assert_eq!(target.iter().filter(|unit| **unit == 0).count(), 1);
    }
}

#[test]
fn 不是https的網址不開() {
    assert!(matches!(url_target(&url("http://github.com/a")), Err(CoreError::Argument(_))));
}

#[test]
fn 資料夾一定以分隔符號結尾() {
    let folder = std::env::temp_dir();
    let without = folder.to_str().unwrap().trim_end_matches(MAIN_SEPARATOR).to_owned();
    let with = format!("{without}{MAIN_SEPARATOR}");
    for text in [&without, &with] {
        let target = folder_target(Path::new(text)).unwrap();
        assert_eq!(target.last(), Some(&0));
        assert_eq!(until_nul(&target), with);
    }
}

#[test]
fn 不是資料夾的不開() {
    let program = std::env::current_exe().unwrap();
    for path in [Path::new("."), Path::new(r"C:\no such folder.exe"), Path::new("calc.exe"), program.as_path()] {
        assert!(matches!(folder_target(path), Err(CoreError::Argument(_))), "{}", path.display());
    }
}

#[test]
fn 請求只有對象沒有動作與參數() {
    let target = wide("https://github.com/");
    let request = request(&target);
    assert_eq!(request.cbSize as usize, size_of::<SHELLEXECUTEINFOW>());
    assert!(ptr::eq(request.lpFile, target.as_ptr()));
    assert!(request.lpVerb.is_null() && request.lpParameters.is_null() && request.lpDirectory.is_null());
    assert_eq!(request.fMask, SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI);
    assert_eq!(request.nShow, SW_SHOWNORMAL);
}
