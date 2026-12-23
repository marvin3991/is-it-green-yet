//! 判斷 UI 執行緒的錯誤是不是無法復原（UiFailureClassifier.cs）：發生之後所有視窗動作都會再失敗，程式不能繼續跑。
//!
//! C# 版的規則大多在比對 WPF 內部的型別與方法名稱，這裡沒有 WPF。逐條的去處：
//!
//! | C# 的規則 | 這裡 |
//! |---|---|
//! | `OutOfMemoryException`，不論從哪裡丟出 | [`is_unrecoverable`]：作業系統回報記憶體不足。程式自己配置失敗時 Rust 直接中止行程，攔不到，也就沒有東西可以判斷 |
//! | 畫面引擎失效（`DUCE.Channel`、`NotifyPartitionIsZombie`） | 沒有對應。只有 UI 層知道自己的畫面引擎還能不能用；判定不能用時呼叫 `UnhandledErrorReporter::report_unrecoverable` |
//! | 拆開 `TargetInvocationException` | 沒有這種包裝。`CoreError::Context` 對應的是一般例外的 `InnerException`，C# 版不看，這裡也不看 |

use std::io::ErrorKind;

use iigy_core::CoreError;

/// 作業系統回報記憶體不足的錯誤碼。
const OUT_OF_MEMORY_CODES: [i32; 5] = [
    // Win32 的 `ERROR_NOT_ENOUGH_MEMORY`、`ERROR_OUTOFMEMORY`。
    8,
    14,
    // `ERROR_NO_SYSTEM_RESOURCES`：核心的資源用完，建不了視窗與點陣圖。
    1450,
    // `ERROR_COMMITMENT_LIMIT`：認可的記憶體到了上限（分頁檔用完）。
    1455,
    // HRESULT 的 `E_OUTOFMEMORY`；.NET 也把它轉成 `OutOfMemoryException`。
    0x8007_000E_u32.cast_signed(),
];

/// 記憶體不足不論從哪裡來都算，這是設計選擇：寧可多判也不漏判。UI 執行緒上配置失敗多半代表記憶體已經用完，視窗也可能只建立了一半。
pub fn is_unrecoverable(error: &CoreError) -> bool {
    match error {
        CoreError::Os { code, .. } => OUT_OF_MEMORY_CODES.contains(code),
        CoreError::Io(error) => {
            error.kind() == ErrorKind::OutOfMemory
                || error.raw_os_error().is_some_and(|code| OUT_OF_MEMORY_CODES.contains(&code))
        }
        _ => false,
    }
}
