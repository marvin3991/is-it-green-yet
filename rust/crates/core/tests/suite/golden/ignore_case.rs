//! 搜尋不分大小寫時，整個 Unicode 哪些字算相同。

use std::collections::BTreeMap;

use iigy_core::filtering::ordinal_ignore_case::{contains, to_upper};
use serde_json::Value;

use super::logic_samples::{flag, int, list};

/// Rust 的 Unicode 版本（17）比產生資料時 .NET 用的新，這些是新增的大小寫對應：ƛ、ɤ、喬治亞文 Ᲊ、拉丁擴展-D 與 Beria Erfe 文字。
const NEWER_THAN_DOTNET: [std::ops::RangeInclusive<u32>; 7] = [
    0x019B..=0x019B,
    0x0264..=0x0264,
    0x1C89..=0x1C8A,
    0xA7CC..=0xA7CF,
    0xA7D2..=0xA7D5,
    0xA7DA..=0xA7DB,
    0x16EA0..=0x16EB8,
];

#[test]
fn 不分大小寫相同的字一樣() {
    let expected: Vec<Vec<u32>> = super::lines("ignore_case")
        .iter()
        .map(|line| {
            assert!(flag(&line["found"]), "{line}");
            list(&line["group"]).iter().map(|code: &Value| int(code) as u32).collect()
        })
        .collect();

    let mut groups: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for c in '\0'..=char::MAX {
        groups.entry(to_upper(&c.to_string())).or_default().push(c.into());
    }
    let mut actual: Vec<Vec<u32>> = groups.into_values().filter(|group| group.len() > 1).collect();
    actual.sort();

    let show = |group: &Vec<u32>| {
        let chars: String = group.iter().filter_map(|code| char::from_u32(*code)).collect();
        format!("{group:X?} {chars}")
    };
    let missing = expected.iter().filter(|group| !actual.contains(group)).map(|group| format!("C# {}", show(group)));
    let is_newer = |group: &Vec<u32>| NEWER_THAN_DOTNET.iter().any(|range| range.contains(&group[0]));
    let extra = actual.iter().filter(|group| !expected.contains(group) && !is_newer(group));
    let extra = extra.map(|group| format!("Rust {}", show(group)));
    super::assert_same("ignore_case", &missing.chain(extra).collect::<Vec<_>>());
    assert!(contains("abcＫxyz", "Cｋ"));
    assert!(!contains("abc", "abcd"));
}
