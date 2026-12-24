//! exe 旁邊的 DLL 載不載入得到。換了之後整個行程都受影響、也換不回來，所以自己一個執行檔，而且在複製出來的那一份裡檢查。

use std::process::Command;
use std::ptr;

use iigy_test_support::TempWorkspace;
use iigy_win::process_info;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

/// 有這個環境變數時是複製出來的那一份。
const COPY: &str = "IIGY_TEST_DLL_SEARCH";

/// 系統裡沒有這個名稱，只有放在 exe 旁邊的那一份。
const PLANTED: &str = "iigy-planted.dll";

fn load(name: &str) -> HMODULE {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: 名稱以 0 結尾；載入的是系統 DLL 的複製品。
    unsafe { LoadLibraryW(name.as_ptr()) }
}

#[test]
fn 之後載入的dll不從exe的資料夾找() {
    if std::env::var_os(COPY).is_some() {
        let planted = load(PLANTED);
        assert_ne!(planted, ptr::null_mut(), "放在旁邊的 DLL 平常載入得到，下面的檢查才有意義");
        // SAFETY: 剛剛成功載入，只放掉這一次。
        unsafe { FreeLibrary(planted) };

        process_info::load_system_libraries_only().unwrap();

        assert_eq!(load(PLANTED), ptr::null_mut());
        assert_ne!(load("version.dll"), ptr::null_mut(), "系統的照樣找得到");
        return;
    }

    let workspace = TempWorkspace::new();
    let copy = workspace.file("copy.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
    let system = std::env::var_os("SystemRoot").unwrap();
    let version = std::path::Path::new(&system).join("System32").join("version.dll");
    std::fs::copy(version, workspace.file(PLANTED)).unwrap();

    let output = Command::new(copy).env(COPY, "1").output().unwrap();

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
}
