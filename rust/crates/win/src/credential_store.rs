//! Windows 認證管理員（Credential Manager）的 [`CredentialStore`] 實作（WindowsCredentialStore.cs；spec §13.3）。
//! 一般認證（CRED_TYPE_GENERIC）、只存在這台電腦（CRED_PERSIST_LOCAL_MACHINE，不漫遊）。
//!
//! [`CredentialStore::read`] 找不到（ERROR_NOT_FOUND）回 `None`，其他失敗回 `CoreError::Os`；
//! Core 的 `PatTokenProvider` 依這個約定把錯誤轉成給使用者看的文字。
//! 這裡的錯誤訊息只有 Windows 的錯誤說明或長度，絕不帶 secret 的內容（spec §13.4）。

use std::ptr;

use iigy_core::auth::CredentialStore;
use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
    CredReadW, CredWriteW,
};

use crate::os_error;
use crate::wide::wide;

/// CredReadW／CredWriteW／CredDeleteW 的 Flags 參數保留未用，必須是 0。
const NO_FLAGS: u32 = 0;

/// UTF-16 的一個單位有幾個 byte。
const UNIT_BYTES: usize = 2;

/// 目標名稱由呼叫端傳入，正式的是 `tuning::CREDENTIAL_TARGET`。
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsCredentialStore;

impl CredentialStore for WindowsCredentialStore {
    fn read(&self, target: &str) -> Result<Option<String>> {
        let target = target_name(target)?;
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` 以 0 結尾；`credential` 指向有效的區域變數。
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, NO_FLAGS, &mut credential) } == 0 {
            let error = os_error::last_code();
            // 尚未設定（spec §13.3）。
            return if error == ERROR_NOT_FOUND { Ok(None) } else { Err(os_error::from_code(error)) };
        }

        // CredReadW 配置的緩衝區一律釋放（spec §13.3）。
        let credential = Credential(credential);
        Ok(Some(decode(credential.blob())))
    }

    /// secret 是空的、或編碼後超過 2,560 bytes 時回 `CoreError::Argument`。
    fn write(&self, target: &str, secret: &str) -> Result<()> {
        let mut target = target_name(target)?;
        if secret.is_empty() {
            return Err(CoreError::Argument("要存的內容不能是空的。".to_owned()));
        }

        let mut blob = Cleared(encode(secret));
        // 寫入前檢查長度（spec §13.3）；訊息只寫長度，不寫內容。
        if blob.0.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err(CoreError::Argument(format!(
                "要存的內容編碼後有 {} bytes，超過 Windows 認證管理員的上限 {CRED_MAX_CREDENTIAL_BLOB_SIZE} bytes。",
                blob.0.len()
            )));
        }

        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: blob.0.len() as u32,
            CredentialBlob: blob.0.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..CREDENTIALW::default()
        };
        // SAFETY: 名稱以 0 結尾，blob 的長度就是傳進去的長度，兩者都活到呼叫結束；其他指標是 null，表示沒有。
        if unsafe { CredWriteW(&credential, NO_FLAGS) } == 0 { Err(os_error::last()) } else { Ok(()) }
    }

    /// 本來就不存在（ERROR_NOT_FOUND）也算成功，「清除 PAT」可以重複按。
    fn delete(&self, target: &str) -> Result<()> {
        let target = target_name(target)?;
        // SAFETY: `target` 以 0 結尾。
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, NO_FLAGS) } != 0 {
            return Ok(());
        }
        match os_error::last_code() {
            ERROR_NOT_FOUND => Ok(()),
            error => Err(os_error::from_code(error)),
        }
    }
}

fn target_name(target: &str) -> Result<Vec<u16>> {
    if target.trim().is_empty() {
        return Err(CoreError::Argument("目標名稱不能是空的。".to_owned()));
    }
    Ok(wide(target))
}

/// blob 用 UTF-16LE、沒有結尾的 0：和 Windows「認證管理員」與 cmdkey 存一般認證密碼的方式一致，C# 版也是。
fn encode(secret: &str) -> Vec<u8> {
    // 先配置好：中途加長會把明文留在被釋放的舊緩衝區裡。
    let mut bytes = Vec::with_capacity(secret.len() * UNIT_BYTES);
    bytes.extend(secret.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

/// 不成對的 surrogate 與多出來的一個 byte 換成 U+FFFD，同 .NET 的 `Encoding.Unicode`。
fn decode(blob: &[u8]) -> String {
    let (units, rest) = blob.as_chunks::<UNIT_BYTES>();
    let mut text: String = char::decode_utf16(units.iter().map(|unit| u16::from_le_bytes(*unit)))
        .map(|decoded| decoded.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !rest.is_empty() {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

/// CredReadW 給的緩衝區，丟掉時釋放。
struct Credential(*mut CREDENTIALW);

impl Credential {
    fn blob(&self) -> &[u8] {
        // SAFETY: CredReadW 成功後這裡指向一個有效的 CREDENTIALW，直到 CredFree。
        let credential = unsafe { &*self.0 };
        if credential.CredentialBlobSize == 0 || credential.CredentialBlob.is_null() {
            return &[];
        }
        // SAFETY: blob 有 `CredentialBlobSize` 個 byte，和 CREDENTIALW 在同一塊緩衝區裡，活得和 `self` 一樣久。
        unsafe { std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize) }
    }
}

impl Drop for Credential {
    fn drop(&mut self) {
        // SAFETY: 指標來自 CredReadW，只釋放這一次。
        unsafe { CredFree(self.0.cast()) };
    }
}

/// secret 的明文副本，用完立刻清掉。
struct Cleared(Vec<u8>);

impl Drop for Cleared {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: `byte` 是有效的可寫位址。用 volatile 寫，編譯器才不會因為之後沒人讀就省掉。
            unsafe { ptr::write_volatile(byte, 0) };
        }
    }
}
