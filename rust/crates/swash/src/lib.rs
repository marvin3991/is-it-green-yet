//! 原版 swash，另外一律打開字型提示（hinting）。
//!
//! Slint 的軟體繪圖器用 swash 畫字，但沒有開提示，也沒有開關：14 px 的中文筆畫會落在兩個像素中間，變細、變淡。
//! 同一行標題裡夠亮的像素，WPF 是 18.1%，不開提示 7.4%，開了 17.8%。
//!
//! 做法是 `[patch.crates-io]` 換掉整個 swash（根目錄的 `Cargo.toml`），其他都原樣轉出去。
//! 沒換到的話 cargo 只會警告，所以 `iigy-app` 有一個測試看畫出來的字夠不夠亮。
//! Slint 自己有開關之後就刪掉這個 crate。

#![no_std]

pub use original::*;

#[cfg(feature = "scale")]
pub mod scale {
    pub use original::scale::*;

    use original::FontRef;

    /// 同原版的 [`original::scale::ScaleContext`]，只是建出來的縮放器都開著提示。
    #[derive(Default)]
    pub struct ScaleContext(original::scale::ScaleContext);

    impl ScaleContext {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn with_max_entries(max_entries: usize) -> Self {
            Self(original::scale::ScaleContext::with_max_entries(max_entries))
        }

        pub fn builder<'a>(&'a mut self, font: impl Into<FontRef<'a>>) -> ScalerBuilder<'a> {
            self.0.builder(font).hint(true)
        }

        pub fn builder_with_id<'a>(&'a mut self, font: impl Into<FontRef<'a>>, id: [u64; 2]) -> ScalerBuilder<'a> {
            self.0.builder_with_id(font, id).hint(true)
        }
    }
}
