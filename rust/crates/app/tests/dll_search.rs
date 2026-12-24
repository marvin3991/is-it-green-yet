//! exe 旁邊放著和系統同名的 DLL 時不載入它（build.rs 的連結設定）。

use std::process::Command;

use iigy_app::startup;
use iigy_test_support::TempWorkspace;
use iigy_win::process_info;

/// App 匯入、Windows 又沒有列在 KnownDLLs 的：沒有設定的話，會先載入 exe 旁邊的那一個。
const IMPORTED: [&str; 7] =
    ["dwmapi.dll", "dwrite.dll", "iphlpapi.dll", "uiautomationcore.dll", "uxtheme.dll", "winhttp.dll", "wtsapi32.dll"];

/// 不是 App 匯入的，是 `wtsapi32.dll` 匯入的；那裡不管這個 exe 的設定，所以 `wtsapi32.dll` 延後載入。
const IMPORTED_BY_SYSTEM: [&str; 1] = ["sspicli.dll"];

#[test]
fn 匯入的dll不從exe的資料夾找() {
    // 用到整個 App，這個執行檔匯入的 DLL 才會和正式的一樣。
    let _ = std::hint::black_box(startup::main as fn());
    // 沒有設定時子行程啟動不了，這裡先關掉系統的「映像不正確」對話框（子行程會繼承）。
    process_info::suppress_critical_error_dialogs();
    let executable = std::env::current_exe().unwrap();
    let bytes = std::fs::read(&executable).unwrap();
    let workspace = TempWorkspace::new();
    let copy = workspace.file("copy.exe");
    std::fs::copy(&executable, &copy).unwrap();

    for name in IMPORTED {
        let imported = bytes.windows(name.len()).any(|part| part.eq_ignore_ascii_case(name.as_bytes()));
        assert!(imported, "這個執行檔沒有用到 {name}，測不到");
    }
    for name in IMPORTED.into_iter().chain(IMPORTED_BY_SYSTEM) {
        std::fs::write(workspace.file(name), "不是 DLL").unwrap();

        let output = Command::new(&copy).arg("--list").output().unwrap();

        assert!(output.status.success(), "載入了旁邊的 {name}：{}", output.status);
        std::fs::remove_file(workspace.file(name)).unwrap();
    }
}
