//! Updates/SemVersionTests.cs。

use std::collections::HashSet;

use iigy_core::updates::SemVersion;

/// 20 位數，超過 i64 的最大值（19 位數）。
const TWENTY_DIGITS: &str = "12345678901234567890";

/// 19 位數，等於 i64 的最大值。
const NINETEEN_DIGITS: &str = "9223372036854775807";

fn parse(text: &str) -> SemVersion {
    SemVersion::try_parse(text).unwrap_or_else(|| panic!("{text}"))
}

fn text(version: Option<SemVersion>) -> Option<String> {
    version.map(|version| version.to_string())
}

fn assert_less(lower: &str, higher: &str) {
    assert!(parse(lower) < parse(higher), "{lower} 應該小於 {higher}");
    assert!(parse(higher) > parse(lower), "{higher} 應該大於 {lower}");
}

#[test]
fn 合法版本可解析() {
    let huge = format!("{TWENTY_DIGITS}.0.0");
    for (input, expected) in [
        ("0.0.0", "0.0.0"),
        ("1.2.3", "1.2.3"),
        ("1.0.0-0a", "1.0.0-0a"),
        ("1.0.0--", "1.0.0--"),
        ("1.0.0-0", "1.0.0-0"),
        ("1.0.0-rc.1", "1.0.0-rc.1"),
        ("1.0.0-rc.1+a.b", "1.0.0-rc.1"),
        ("1.0.0+20261104", "1.0.0"),
        ("1.0.0+01", "1.0.0"),
        (&huge, &huge),
    ] {
        assert_eq!(expected, parse(input).to_string());
    }
}

#[test]
fn 不合法版本解析失敗() {
    for input in [
        "",
        "v",
        "latest",
        "v1.2.3",
        "V1.2.3",
        "vv1.2.3",
        "0.2.0.0",
        "01.2.3",
        "1.02.3",
        "1.2.03",
        "1.2.3-01",
        "1.2",
        "1.2.3.4",
        "1.2.3-",
        "1.2.3-a..b",
        "1.2.3+",
        "1.2.3+a..b",
        " 1.2.3",
        "1.2.3 ",
        "1.2.3\n",
        "１.2.3",
        "1.2.3-１",
        "1１.2.3",
        "1.1２.3",
        "1.2.1３",
        "1.2.3-1１",
        "1.2.3-１a",
        "1.2.3-a１",
        "1.2.3+１",
        "1.2.3-a.01",
    ] {
        assert_eq!(None, SemVersion::try_parse(input), "{input:?}");
    }
}

#[test]
fn tag只去掉一個小寫v() {
    let tag = |tag| text(SemVersion::try_parse_tag(tag));

    assert_eq!(Some("1.2.3"), tag("v1.2.3").as_deref());
    assert_eq!(Some("1.2.3-beta.1"), tag("v1.2.3-beta.1+abc").as_deref());
    assert_eq!(Some("1.2.3"), tag("1.2.3").as_deref());

    for invalid in ["vv1.2.3", "V1.2.3", "v", "latest", ""] {
        assert_eq!(None, tag(invalid), "{invalid}");
    }
}

#[test]
fn 目前版本切掉加號後解析() {
    let current = |version| text(SemVersion::try_parse_current(version));

    assert_eq!(Some(parse("0.2.0")), SemVersion::try_parse_current("0.2.0+abc"));
    assert_eq!(Some("0.3.0-beta.1"), current("0.3.0-beta.1+abc").as_deref());
    assert_eq!(Some("0.2.0"), current("0.2.0").as_deref());

    for invalid in ["0.2.0.0", "", "+abc"] {
        assert_eq!(None, current(invalid), "{invalid}");
    }
}

#[test]
fn 目前版本加號之後不是合法的build也切掉() {
    for version in ["0.2.0+abc+def", "0.2.0+a_b", "0.2.0+"] {
        assert_eq!(Some("0.2.0"), text(SemVersion::try_parse_current(version)).as_deref(), "{version}");
    }
}

#[test]
fn SemVer第11條的順序範例全部成立() {
    let chain = [
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-alpha.beta",
        "1.0.0-beta",
        "1.0.0-beta.2",
        "1.0.0-beta.11",
        "1.0.0-rc.1",
        "1.0.0",
        "2.0.0",
        "2.1.0",
        "2.1.1",
    ];

    for (index, lower) in chain.iter().enumerate() {
        for higher in &chain[index + 1..] {
            assert_less(lower, higher);
        }
    }
}

#[test]
fn 一點十大於一點九() {
    assert_less("1.9.0", "1.10.0");
}

#[test]
fn 數字識別子按數值比() {
    assert_less("1.0.0-rc.9", "1.0.0-rc.10");
}

#[test]
fn 數字識別子小於英數識別子() {
    assert_less("1.0.0-1", "1.0.0-a");
    assert_less("1.0.0-999", "1.0.0--");
}

#[test]
fn 英數識別子照ASCII比() {
    assert_less("1.0.0-Z", "1.0.0-a");
    assert_less("1.0.0-rc10", "1.0.0-rc9");
}

#[test]
fn 欄位少的prerelease較小() {
    assert_less("1.0.0-a", "1.0.0-a.1");
}

#[test]
fn 正式版大於同號prerelease() {
    assert_less("1.0.0-rc.1", "1.0.0");
    assert_less("1.0.0-zzz", "1.0.0");
}

#[test]
fn 超過long範圍也能比較() {
    for template in ["{}.0.0", "0.{}.0", "0.0.{}", "1.0.0-{}"] {
        assert_less(&template.replace("{}", NINETEEN_DIGITS), &template.replace("{}", TWENTY_DIGITS));
    }
    assert_less(&format!("{TWENTY_DIGITS}.0.0"), "12345678901234567891.0.0");
}

#[test]
fn build不影響比較與相等() {
    let left = parse("1.0.0+a");
    let right = parse("1.0.0+b");

    assert!(left.cmp(&right).is_eq());
    assert_eq!(left, right);
    assert_eq!("1.0.0", left.to_string());
    // 雜湊也相同：放進同一個集合只剩一個。
    assert_eq!(1, HashSet::from([left, right]).len());
}

#[test]
fn prerelease不同就不相等() {
    assert_ne!(parse("1.0.0-a"), parse("1.0.0-b"));
    assert_ne!(parse("1.0.0-a"), parse("1.0.0"));
}
