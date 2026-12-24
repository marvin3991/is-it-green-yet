//! Windows 認證管理員。目標名稱是這個測試專用的，不讀也不寫 App 用的那一筆；存的都是假的內容，測完刪掉。

mod support;

use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use iigy_core::CoreError;
use iigy_core::auth::CredentialStore;
use iigy_test_support::FAKE_TOKEN;
use iigy_win::WindowsCredentialStore;
use support::unique_suffix;
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW, CredWriteW,
};

/// blob 的上限，wincred.h 的 CRED_MAX_CREDENTIAL_BLOB_SIZE。
const MAX_BLOB_BYTES: usize = 2560;

/// 別的執行緒同時新增或刪除其他筆時，剛寫完的偶爾讀到寫之前的樣子，過一下就好了（2026-12-24 同時跑八條執行緒、
/// 各一百次，有 3 次；300 毫秒後再讀都是對的）。App 一次只動一筆，所以測試也一個一個來。
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// 測試專用的目標，丟掉時刪除。
struct Target(String, #[expect(dead_code, reason = "丟掉時才放開")] MutexGuard<'static, ()>);

impl Target {
    fn new() -> Self {
        // 前一個測試失敗了也照樣做下一個。
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        Self(format!("IsItGreenYet{}", unique_suffix()), alone)
    }

    /// 直接用系統的函式寫，不經過要測的程式。
    fn write_raw(&self, blob: &mut [u8]) {
        let mut name = wide(&self.0);
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..CREDENTIALW::default()
        };
        // SAFETY: 名稱以 0 結尾，blob 的長度就是傳進去的長度，兩者都活到呼叫結束。
        assert_ne!(unsafe { CredWriteW(&credential, 0) }, 0);
    }

    /// 直接用系統的函式讀：blob、保存範圍、有沒有使用者名稱。
    fn read_raw(&self) -> (Vec<u8>, u32, bool) {
        let mut credential = ptr::null_mut();
        // SAFETY: 名稱以 0 結尾；`credential` 指向有效的區域變數。
        assert_ne!(unsafe { CredReadW(wide(&self.0).as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) }, 0);
        // SAFETY: 成功時指向有效的 CREDENTIALW 與它的 blob；複製出來之後才釋放。
        unsafe {
            let found = &*credential;
            let blob = std::slice::from_raw_parts(found.CredentialBlob, found.CredentialBlobSize as usize).to_vec();
            let result = (blob, found.Persist, !found.UserName.is_null());
            CredFree(credential.cast());
            result
        }
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = WindowsCredentialStore.delete(&self.0);
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[test]
fn 沒有這一筆時是none() {
    let target = Target::new();
    assert_eq!(WindowsCredentialStore.read(&target.0).unwrap(), None);
}

#[test]
fn 寫入後讀得回來並可以覆寫() {
    let target = Target::new();
    for secret in [FAKE_TOKEN, "短", "a", "含 空白 與\r\n換行 😀"] {
        WindowsCredentialStore.write(&target.0, secret).unwrap();
        assert_eq!(WindowsCredentialStore.read(&target.0).unwrap().as_deref(), Some(secret));
    }
}

#[test]
fn 存的格式和dotnet版一樣() {
    // UTF-16LE、沒有結尾的 0、只存在這台電腦、不寫使用者名稱。
    let target = Target::new();
    WindowsCredentialStore.write(&target.0, "a測").unwrap();
    assert_eq!(target.read_raw(), (vec![0x61, 0x00, 0x2C, 0x6E], CRED_PERSIST_LOCAL_MACHINE, false));
}

#[test]
fn 空的與不合法的內容照dotnet的方式解讀() {
    let target = Target::new();
    for (blob, expected) in [
        (vec![], ""),
        // 不成對的 surrogate。
        (vec![0x61, 0x00, 0x00, 0xD8, 0x62, 0x00], "a\u{FFFD}b"),
        // 奇數個 byte（例如別的程式用 UTF-8 存）。
        (vec![0x61, 0x00, 0x62], "a\u{FFFD}"),
        // 結尾的 0 是內容的一部分。
        (vec![0x61, 0x00, 0x00, 0x00], "a\0"),
    ] {
        target.write_raw(&mut blob.clone());
        assert_eq!(WindowsCredentialStore.read(&target.0).unwrap().as_deref(), Some(expected), "{blob:?}");
    }
}

#[test]
fn 刪除可以重複() {
    let target = Target::new();
    WindowsCredentialStore.write(&target.0, FAKE_TOKEN).unwrap();
    for _ in 0..2 {
        WindowsCredentialStore.delete(&target.0).unwrap();
        assert_eq!(WindowsCredentialStore.read(&target.0).unwrap(), None);
    }
}

#[test]
fn 長度剛好在上限可以存而超過時不寫也不帶出內容() {
    let target = Target::new();
    let longest = "x".repeat(MAX_BLOB_BYTES / 2);
    WindowsCredentialStore.write(&target.0, &longest).unwrap();
    assert_eq!(WindowsCredentialStore.read(&target.0).unwrap().as_deref(), Some(longest.as_str()));

    let secret = format!("{longest}y");
    let error = WindowsCredentialStore.write(&target.0, &secret).unwrap_err();
    assert!(matches!(&error, CoreError::Argument(_)));
    assert_eq!(error.to_string(), "要存的內容編碼後有 2562 bytes，超過 Windows 認證管理員的上限 2560 bytes。");
    assert_eq!(WindowsCredentialStore.read(&target.0).unwrap().as_deref(), Some(longest.as_str()));
}

#[test]
fn 空的內容與空白的目標名稱被拒絕() {
    let target = Target::new();
    assert!(matches!(WindowsCredentialStore.write(&target.0, ""), Err(CoreError::Argument(_))));
    for blank in ["", "  "] {
        assert!(matches!(WindowsCredentialStore.read(blank), Err(CoreError::Argument(_))));
        assert!(matches!(WindowsCredentialStore.write(blank, FAKE_TOKEN), Err(CoreError::Argument(_))));
        assert!(matches!(WindowsCredentialStore.delete(blank), Err(CoreError::Argument(_))));
    }
}

#[test]
fn 其他失敗帶系統的錯誤碼與說明() {
    // 太長的目標名稱（CRED_MAX_GENERIC_TARGET_NAME_LENGTH 是 32767）。
    let error = WindowsCredentialStore.read(&"x".repeat(40_000)).unwrap_err();
    let CoreError::Os { code, message } = &error else { panic!("{error:?}") };
    assert_ne!(*code, 0);
    assert!(!message.is_empty() && !message.ends_with(['\r', '\n', ' ']), "{message:?}");
}
