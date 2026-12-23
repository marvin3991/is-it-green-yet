//! 唯讀地把檔案對應進記憶體，只換掉其中幾個位元組；檔案本身不變。
//!
//! 給系統字型用：換掉行高的數值，其他二十幾 MB 仍然和別的程式共用同一份，不算在這個行程的記憶體裡。
//! 整個檔案都用「寫入時複製」開啟的話，Windows 會先把全部大小算成這個行程要用的，所以只有要改的那幾頁換成寫入時複製
//! （2026-12-24 實測：20.9 MB 的字型檔，整份是 +20.9 MB，只換一頁是 +4 KB）。

use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;

use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, PAGE_WRITECOPY,
    UnmapViewOfFile, VirtualProtect,
};

use crate::os_error;

/// 從 `offset` 開始換成 `bytes`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub offset: usize,
    pub bytes: Vec<u8>,
}

/// 換過內容的檔案；丟掉時收回。
#[derive(Debug)]
pub struct PatchedFile {
    view: *const u8,
    length: usize,
}

// SAFETY: 建好之後只讀；位址在丟掉之前都有效，和哪個執行緒無關。
unsafe impl Send for PatchedFile {}
// SAFETY: 同上。
unsafe impl Sync for PatchedFile {}

impl PatchedFile {
    /// `patches` 拿到原本的內容，回傳要換掉的地方；超出檔案範圍時是錯誤。
    pub fn open(path: &Path, patches: impl FnOnce(&[u8]) -> Vec<Patch>) -> Result<Self> {
        let file = File::open(path)?;
        let length = usize::try_from(file.metadata()?.len()).map_err(|error| CoreError::Data(error.to_string()))?;
        // SAFETY: 檔案開著；大小是 0 表示整個檔案，沒有名稱與安全性。
        let mapping =
            unsafe { CreateFileMappingW(file.as_raw_handle(), ptr::null(), PAGE_READONLY, 0, 0, ptr::null()) };
        if mapping.is_null() {
            return Err(os_error::last());
        }
        // SAFETY: 剛剛建立的對應；從頭到尾。對應開著的期間視圖自己會留著它，所以控制代碼可以先關。
        let view = unsafe {
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            CloseHandle(mapping);
            view
        };
        if view.Value.is_null() {
            return Err(os_error::last());
        }
        let file = Self { view: view.Value.cast(), length };
        for patch in patches(file.as_ref()) {
            file.write(&patch)?;
        }
        Ok(file)
    }

    fn write(&self, patch: &Patch) -> Result<()> {
        let end = patch.offset.checked_add(patch.bytes.len()).filter(|end| *end <= self.length);
        if end.is_none() {
            return Err(CoreError::Argument("要換掉的地方超出檔案的範圍。".to_owned()));
        }
        if patch.bytes.is_empty() {
            return Ok(());
        }
        // SAFETY: 範圍檢查過了，都在視圖裡。換保護方式會套用到整頁；`self` 還沒交出去，沒有別人在讀。
        unsafe {
            let target = self.view.add(patch.offset).cast_mut();
            let mut previous = 0;
            if VirtualProtect(target.cast(), patch.bytes.len(), PAGE_WRITECOPY, &mut previous) == 0 {
                return Err(os_error::last());
            }
            ptr::copy_nonoverlapping(patch.bytes.as_ptr(), target, patch.bytes.len());
        }
        Ok(())
    }
}

impl AsRef<[u8]> for PatchedFile {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: 視圖從 `view` 開始有 `length` 個位元組，丟掉之前都在。別的程式開著系統字型時也不能改它的大小。
        unsafe { std::slice::from_raw_parts(self.view, self.length) }
    }
}

impl Drop for PatchedFile {
    fn drop(&mut self) {
        // SAFETY: 由 `MapViewOfFile` 取得，只收回這一次。
        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view.cast_mut().cast() }) };
    }
}

#[cfg(test)]
mod tests {
    use iigy_test_support::TempWorkspace;

    use super::*;

    #[test]
    fn 只換指定的地方_檔案不變() {
        let workspace = TempWorkspace::new();
        let path = workspace.file("font.bin");
        // 超過一頁，換的地方跨過頁的邊界。
        let original: Vec<u8> = (0..10_000u32).map(|value| value as u8).collect();
        std::fs::write(&path, &original).unwrap();

        let patches = [Patch { offset: 4094, bytes: vec![0xAA; 4] }, Patch { offset: 9_999, bytes: vec![0xBB] }];
        let mut expected = original.clone();
        expected[4094..4098].fill(0xAA);
        expected[9_999] = 0xBB;
        let file = PatchedFile::open(&path, |content| {
            assert_eq!(content, original);
            patches.to_vec()
        })
        .unwrap();
        assert!(file.as_ref() == expected);
        drop(file);
        assert!(std::fs::read(&path).unwrap() == original);
    }

    #[test]
    fn 超出範圍或沒有檔案是錯誤() {
        let workspace = TempWorkspace::new();
        let path = workspace.file("font.bin");
        std::fs::write(&path, [1, 2, 3]).unwrap();
        for offset in [2, 3, usize::MAX] {
            let patches = |_: &[u8]| vec![Patch { offset, bytes: vec![0; 2] }];
            assert!(PatchedFile::open(&path, patches).is_err(), "{offset}");
        }
        assert!(PatchedFile::open(&workspace.file("missing"), |_| Vec::new()).is_err());
    }
}
