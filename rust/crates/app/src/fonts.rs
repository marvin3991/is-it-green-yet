//! 字型：Consolas，它沒有的字用微軟正黑體 UI；行高與基線都照 WPF。
//!
//! # 為什麼要換掉字型的行高
//!
//! WPF 的行高與基線一律取第一個字型（Consolas），而且把字型的行距全部放在字的上面。Slint 用的排版引擎把行距分成上下各半，
//! 混到中文時又改用比較高的那個字型：同一排按鈕裡，英文會高 1～2 個像素、中文低 1 個像素，每一行的高度也不一樣。
//!
//! 所以把這兩個字型的 `hhea` 表換成同一組數值（見 [`Metrics`]），再登記成同名的字型，`.slint` 檔就可以直接用一般的 `Text`。
//! 字的形狀不變；檔案也不變，只改記憶體裡的那一頁（`iigy_win::patched_file`）。字型檔找不到或看不懂時用系統原本的，只是沒那麼齊。

use std::path::PathBuf;
use std::sync::Arc;

use iigy_core::Result;
use iigy_win::patched_file::{Patch, PatchedFile};
use slint::fontique_012::fontique::{Blob, Collection, FallbackKey, FontInfoOverride, Script, SourceKind};

/// `.slint` 檔寫的字型（ui/theme.slint 的 `Look.font-family`）。
const PRIMARY: &str = "Consolas";

/// 14 px、會換行的內文用的名稱（`Look.paragraph-family`）：同樣的字，行高不同。
const PARAGRAPH: &str = "Consolas Paragraph";

/// 中文與全形標點用的字型。`.slint` 檔只能寫一個名稱，Consolas 沒有的字才輪到這個。
const FALLBACK: &str = "Microsoft JhengHei UI";

/// 微軟正黑體也沒有的字，依序再找：符號（✓、⚠、⬆、➡、𝕏）與罕用的漢字（𠮷）。WPF 內建的後備清單裡有它們；
/// 這裡不列的話，Slint 畫成一塊空白，連方框都沒有。
const REST: [&str; 2] = ["Segoe UI Symbol", "MingLiU-ExtB"];

/// 用後備字型的文字：漢字、注音，以及共用的標點（全形逗號、引號等）。ISO 15924 的代碼。
const FALLBACK_SCRIPTS: [[u8; 4]; 3] = [*b"Hani", *b"Bopo", *b"Zyyy"];

/// 選好 Slint 的平台之後呼叫一次。
pub fn install() {
    let mut fonts = slint::fontique_012::shared_collection();
    // 失敗就用系統原本的，見上面。要在換掉 Consolas 之前：之後就問不到檔案在哪裡了。
    let _ = align(&mut fonts, PRIMARY, &WPF_PARAGRAPH, Some(PARAGRAPH));
    for family in [PRIMARY, FALLBACK] {
        let _ = align(&mut fonts, family, &WPF, None);
    }
    let fallbacks: Vec<_> = [FALLBACK].iter().chain(&REST).filter_map(|family| fonts.family_id(family)).collect();
    if !fallbacks.is_empty() {
        for script in FALLBACK_SCRIPTS {
            fonts.set_fallbacks(FallbackKey::new(Script::from_bytes(script), None), fallbacks.iter().copied());
        }
    }
}

/// 把這個字型的每個檔案（一般、粗體）換過行高再登記一次。沒有新的名稱時蓋過系統的那一個。
fn align(fonts: &mut Collection, family: &str, metrics: &Metrics, name: Option<&str>) -> Result<()> {
    let Some(info) = fonts.family_by_name(family) else { return Ok(()) };
    let mut paths: Vec<PathBuf> = Vec::new();
    for font in info.fonts() {
        if let SourceKind::Path(path) = font.source().kind()
            && !paths.iter().any(|known| **known == **path)
        {
            paths.push(path.to_path_buf());
        }
    }
    let files: Vec<PatchedFile> = paths
        .iter()
        .map(|path| PatchedFile::open(path, |file| metric_patches(file, metrics)))
        .collect::<Result<_>>()?;
    for file in files {
        let named = FontInfoOverride { family_name: name, ..FontInfoOverride::default() };
        fonts.register_fonts(Blob::new(Arc::new(file)), Some(named));
    }
    Ok(())
}

/// `hhea` 表裡的行高，單位是每 em 的 2048 分之一。
struct Metrics {
    ascender: i32,
    descender: i32,
    line_gap: i32,
}

/// Consolas 的基線在 (上緣 1521 + 行距 350)、行高是 (1521 + 527 + 350)，單位 1/2048 em：全部算進上緣，行距是 0。
const WPF: Metrics = Metrics { ascender: 1521 + 350, descender: -527, line_gap: 0 };
const WPF_UNITS_PER_EM: i32 = 2048;

/// 14 px 時每一行 17 px，基線在第 13 px：2048 × 13 ÷ 14 往上取整、2048 × 4 ÷ 14 往下取整。合計不能超過 17：
/// Slint 把整段的高度往上取整，多一點點就會多 1 px。
const WPF_PARAGRAPH: Metrics = Metrics { ascender: 1902, descender: -584, line_gap: 0 };

/// 檔案裡每個字型的 `hhea` 要換的地方；不是認得的格式時是空的。
fn metric_patches(file: &[u8], metrics: &Metrics) -> Vec<Patch> {
    font_offsets(file).into_iter().filter_map(|font| metric_patch(file, font, metrics)).collect()
}

/// 一個檔案裡可以有好幾個字型（`.ttc`）。
fn font_offsets(file: &[u8]) -> Vec<usize> {
    /// 標頭：`ttcf`、版本、數量，接著是每個字型的位置。
    const COUNT_AT: usize = 8;
    const OFFSETS_AT: usize = 12;
    if file.get(..4) != Some(b"ttcf") {
        return vec![0];
    }
    let count = read_u32(file, COUNT_AT).unwrap_or_default();
    (0..count).filter_map(|index| read_u32(file, OFFSETS_AT + 4 * index)).collect()
}

fn metric_patch(file: &[u8], font: usize, metrics: &Metrics) -> Option<Patch> {
    /// `head.unitsPerEm` 與 `hhea.ascender`（接著是 descender、lineGap）在各自的表裡的位置。
    const UNITS_PER_EM_AT: usize = 18;
    const ASCENDER_AT: usize = 4;
    let head = table(file, font, b"head")?;
    let units = i32::from(read_u16(file, head + UNITS_PER_EM_AT)?);
    let offset = table(file, font, b"hhea")? + ASCENDER_AT;
    let scaled = |value: i32| i16::try_from(value * units / WPF_UNITS_PER_EM).ok();
    let values = [scaled(metrics.ascender)?, scaled(metrics.descender)?, scaled(metrics.line_gap)?];
    Some(Patch { offset, bytes: values.iter().flat_map(|value| value.to_be_bytes()).collect() })
}

/// 一個表在檔案裡的位置。
fn table(file: &[u8], font: usize, tag: &[u8; 4]) -> Option<usize> {
    /// 目錄：版本、表的數量，接著每個表 16 個位元組（名稱、檢查碼、位置、長度）。
    const COUNT_AT: usize = 4;
    const RECORDS_AT: usize = 12;
    const RECORD: usize = 16;
    const OFFSET_AT: usize = 8;
    let count = usize::from(read_u16(file, font + COUNT_AT)?);
    let mut records = (0..count).map(|index| font + RECORDS_AT + RECORD * index);
    let record = records.find(|record| file.get(*record..*record + tag.len()) == Some(tag))?;
    read_u32(file, record + OFFSET_AT)
}

fn read_u16(file: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*file.get(at..)?.first_chunk()?))
}

fn read_u32(file: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_be_bytes(*file.get(at..)?.first_chunk()?)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 兩個字型共用一個檔案，各有自己的 `hhea`；第二個的單位是 1000。
    fn collection() -> Vec<u8> {
        let mut file = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
        let fonts = [20u32, 100];
        file.extend(fonts.iter().flat_map(|offset| offset.to_be_bytes()));
        file.resize(400, 0);
        for (font, head, hhea, units) in [(20usize, 200u32, 260u32, 2048u16), (100, 300, 360, 1000)] {
            file[font + 4..font + 6].copy_from_slice(&2u16.to_be_bytes());
            for (index, (tag, offset)) in [(b"head", head), (b"hhea", hhea)].into_iter().enumerate() {
                let record = font + 12 + 16 * index;
                file[record..record + 4].copy_from_slice(tag);
                file[record + 8..record + 12].copy_from_slice(&offset.to_be_bytes());
            }
            let units_at = head as usize + 18;
            file[units_at..units_at + 2].copy_from_slice(&units.to_be_bytes());
        }
        file
    }

    #[test]
    fn 每個字型的行高都換掉_照自己的單位() {
        let bytes = |values: [i16; 3]| values.iter().flat_map(|value| value.to_be_bytes()).collect();
        assert_eq!(
            metric_patches(&collection(), &WPF),
            [Patch { offset: 264, bytes: bytes([1871, -527, 0]) }, Patch { offset: 364, bytes: bytes([913, -257, 0]) },]
        );
    }

    #[test]
    fn 看不懂的檔案不改() {
        let file = collection();
        // 任何地方截斷都不能 panic。
        for length in 0..file.len() {
            let _ = metric_patches(&file[..length], &WPF);
        }
        assert_eq!(metric_patches(b"", &WPF), []);
        assert_eq!(metric_patches(b"not a font at all", &WPF), []);
    }
}
