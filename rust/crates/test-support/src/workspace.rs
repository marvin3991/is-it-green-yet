//! 每個測試自己的暫存資料夾，以及共用的假資料。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use iigy_core::app_paths::AppPaths;
use iigy_core::localization::AppLanguage;

/// 測試用的假 token，格式像 classic PAT，供遮罩測試使用（同 C# 測試的 `Fixture.FakeToken`）。
pub const FAKE_TOKEN: &str = "ghp_TESTTOKEN000000000000000000000000000000";

static NEXT: AtomicU32 = AtomicU32::new(0);

/// 用完就刪掉的暫存資料夾。
pub struct TempWorkspace {
    paths: AppPaths,
}

impl TempWorkspace {
    pub fn new() -> Self {
        let root = loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("iigy-tests-{}-{number}", std::process::id()));
            // 行程編號會重複使用：以前被強制結束的測試留下的資料夾裡有它的資料庫與記錄，不可以接著用。
            if !root.exists() {
                break root;
            }
        };
        let paths = AppPaths::new(root);
        paths.ensure_created(AppLanguage::TraditionalChinese).expect("temporary folder");
        Self { paths }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn root(&self) -> &Path {
        self.paths.root_directory()
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }
}

impl Default for TempWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        // SQLite 的連線池會抓住檔案握柄，不釋放就刪不掉。
        iigy_core::data::clear_all_pools();
        // 防毒軟體可能還開著檔案；刪不掉就留給系統的暫存清理。
        let _ = std::fs::remove_dir_all(self.root());
    }
}

/// C# 測試的 `Fixtures` 資料夾裡的檔案，兩個版本共用同一份。
pub fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/IsItGreenYet.Core.Tests/Fixtures").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}
