//! SemVer 2.0.0 的版本號（Updates/SemVersion.cs；<https://semver.org/>），用來比較 release 的 tag 和目前版本。

use std::cmp::Ordering;
use std::fmt;

const TAG_PREFIX: char = 'v';
const BUILD_SEPARATOR: char = '+';
const PRERELEASE_SEPARATOR: char = '-';
const IDENTIFIER_SEPARATOR: char = '.';

/// 版本號的數字存成字串、比較時先比位數再比內容，再長的數字也不會溢位。
/// build metadata 不參與比較與相等，也不留在 `Display` 的結果。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SemVersion {
    major: String,
    minor: String,
    patch: String,
    /// prerelease 的識別子；正式版是空的。
    prerelease: Vec<String>,
}

impl SemVersion {
    /// 照 SemVer 嚴格解析：不去空白、不接受 `v` 前綴，數字只認 ASCII（擋全形數字）。
    pub fn try_parse(text: &str) -> Option<Self> {
        // 只有 build metadata 裡可以有 `+` 以後的 `-`，所以先切 `+` 再切 `-`。
        let (version, build) = split_optional(text, BUILD_SEPARATOR);
        let (core, prerelease) = split_optional(version, PRERELEASE_SEPARATOR);
        if !build.is_none_or(|build| build.split(IDENTIFIER_SEPARATOR).all(is_identifier))
            || !prerelease.is_none_or(|pre| pre.split(IDENTIFIER_SEPARATOR).all(is_prerelease_identifier))
        {
            return None;
        }

        let numbers: Vec<&str> = core.split(IDENTIFIER_SEPARATOR).collect();
        let [major, minor, patch] = numbers[..] else {
            return None;
        };
        [major, minor, patch].into_iter().all(is_number).then(|| Self {
            major: major.to_owned(),
            minor: minor.to_owned(),
            patch: patch.to_owned(),
            prerelease: prerelease
                .map(|pre| pre.split(IDENTIFIER_SEPARATOR).map(str::to_owned).collect())
                .unwrap_or_default(),
        })
    }

    /// release 的 tag：只去掉一個小寫 `v` 前綴。
    pub fn try_parse_tag(tag: &str) -> Option<Self> {
        Self::try_parse(tag.strip_prefix(TAG_PREFIX).unwrap_or(tag))
    }

    /// 目前版本（C# 的 InformationalVersion 寫法）：切掉第一個 `+` 之後的部分（建置時接上的 commit）再解析。
    pub fn try_parse_current(version: &str) -> Option<Self> {
        Self::try_parse(split_optional(version, BUILD_SEPARATOR).0)
    }
}

/// major.minor.patch[-pre]，不含 `v` 與 build metadata。
impl fmt::Display for SemVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            write!(f, "-{}", self.prerelease.join("."))?;
        }
        Ok(())
    }
}

/// SemVer 第 11 條的順序。
impl Ord for SemVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_numbers(&self.major, &other.major)
            .then_with(|| compare_numbers(&self.minor, &other.minor))
            .then_with(|| compare_numbers(&self.patch, &other.patch))
            .then_with(|| compare_prerelease(&self.prerelease, &other.prerelease))
    }
}

impl PartialOrd for SemVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn split_optional(text: &str, separator: char) -> (&str, Option<&str>) {
    match text.split_once(separator) {
        Some((before, after)) => (before, Some(after)),
        None => (text, None),
    }
}

/// 英數字與 `-`，至少一個字。
fn is_identifier(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// 純數字的識別子不可以有前導零。
fn is_prerelease_identifier(text: &str) -> bool {
    is_identifier(text) && (!is_numeric(text) || is_number(text))
}

fn is_numeric(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// `0`，或不是 0 開頭的數字。
fn is_number(text: &str) -> bool {
    !text.is_empty() && is_numeric(text) && (text == "0" || !text.starts_with('0'))
}

/// 數字沒有前導零（解析時保證），位數多的就大，位數相同時逐字比。
fn compare_numbers(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

fn compare_prerelease(left: &[String], right: &[String]) -> Ordering {
    // 正式版大於 prerelease，所以這裡是空的那一邊大。
    if left.is_empty() || right.is_empty() {
        return right.len().cmp(&left.len());
    }

    // 前面都相同時，欄位少的較小。
    left.iter()
        .zip(right)
        .map(|(left, right)| compare_identifiers(left, right))
        .find(|result| result.is_ne())
        .unwrap_or_else(|| left.len().cmp(&right.len()))
}

fn compare_identifiers(left: &str, right: &str) -> Ordering {
    match (is_numeric(left), is_numeric(right)) {
        (true, true) => compare_numbers(left, right),
        // 數字小於英數。
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}
