//! TextTableTests.cs：兩種語言的字串表沒有空值、格式字串的參數一致、英文沒有漏翻。
//!
//! 沒有移植：`不認得的語言用繁體中文的字串表`（列舉不會有別的值）、`UI執行緒的文化對應語言`（給 WPF 內建文字用的）。
//! `字串表的每一項都是字串而且兩種語言的項目完全一致` 由編譯器保證（兩張表是同一個型別），這裡只檢查名稱沒有重複。

use std::collections::BTreeSet;

use iigy_core::localization::{self, AppLanguage, TextTable, format, of, plural};

use super::{LANGUAGES, is_cjk};

/// 單數與複數一組的名稱結尾（`localization::plural`）。
const ONE_SUFFIX: &str = "One";
const OTHER_SUFFIX: &str = "Other";

/// 時間自訂格式的項目（不是 `localization::format` 的格式字串）。
const DATE_FORMATS: [&str; 2] = ["TimeThisYearFormat", "TimeOlderFormat"];

/// 英文表裡可以有中文的項目：語言選項一律用自己的語言顯示，標題附上另一種語言，切錯語言時也找得到。
const ENGLISH_MAY_CONTAIN_CHINESE: [&str; 2] = ["SettingsLanguage", "SettingsLanguageTraditionalChinese"];

/// 格式字串裡 `{0}`、`{1}` 的編號。
fn placeholders(text: &str) -> BTreeSet<usize> {
    let parts = text.split('{').skip(1);
    parts.map(|part| part.split('}').next().expect("closed").parse().expect("numbered placeholder")).collect()
}

#[test]
fn 字串表的每一項都是字串而且兩種語言的項目完全一致() {
    let names = |language| of(language).entries().map(|(name, _)| name);

    let chinese = names(AppLanguage::TraditionalChinese);

    assert_eq!(chinese, names(AppLanguage::English));
    assert_eq!(BTreeSet::from(chinese).len(), chinese.len());
}

#[test]
fn 沒有空值() {
    for language in LANGUAGES {
        for (name, text) in of(language).entries() {
            assert!(!text.trim().is_empty(), "{language:?} {name}");
        }
    }
}

#[test]
fn 兩種語言的格式字串參數相同() {
    let english = of(AppLanguage::English).entries();
    for ((name, chinese), (_, english)) in of(AppLanguage::TraditionalChinese).entries().iter().zip(english) {
        assert_eq!(placeholders(chinese), placeholders(english), "{name}");
    }
}

#[test]
fn 格式字串都填得進參數() {
    for language in LANGUAGES {
        for (name, text) in of(language).entries() {
            if DATE_FORMATS.contains(&name) {
                continue;
            }

            // 參數個數取最大的編號 + 1，填入會用到的樣本值；格式不合法或參數不夠時 panic。
            let count = placeholders(text).last().map_or(0, |last| last + 1);
            let args: Vec<String> = (0..count).map(|index| format!("arg{index}")).collect();
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let formatted = localization::format(text, &args);
            assert!(args.iter().all(|arg| formatted.contains(arg)), "{language:?} {name}: {formatted}");
        }
    }
}

/// C# 版把格式交給 .NET 檢查；這裡檢查只用到 `display` 認得的格式代碼。
#[test]
fn 日期格式是合法的自訂格式() {
    const KNOWN: [&str; 7] = ["yyyy", "MMM", "M", "d", "HH", "mm", ""];
    for language in LANGUAGES {
        for format in [of(language).time_this_year_format, of(language).time_older_format] {
            assert!(format.split([' ', '/', ':', ',']).all(|part| KNOWN.contains(&part)), "{format}");
        }
    }
}

#[test]
fn 單數與複數成對出現() {
    let names: BTreeSet<&str> = of(AppLanguage::English).entries().iter().map(|(name, _)| *name).collect();

    for name in &names {
        for (suffix, pair) in [(ONE_SUFFIX, OTHER_SUFFIX), (OTHER_SUFFIX, ONE_SUFFIX)] {
            if let Some(stem) = name.strip_suffix(suffix) {
                assert!(names.contains(format!("{stem}{pair}").as_str()), "{name}");
            }
        }
    }
}

#[test]
fn 英文表沒有漏翻的中文() {
    for (name, text) in of(AppLanguage::English).entries() {
        assert!(ENGLISH_MAY_CONTAIN_CHINESE.contains(&name) || !text.contains(is_cjk), "{name}: {text}");
    }
}

#[test]
fn 語言選項用自己的語言顯示() {
    for language in LANGUAGES {
        assert_eq!(of(language).settings_language_english, "English");
        assert_eq!(of(language).settings_language_traditional_chinese, "繁體中文");
    }
}

#[test]
fn 繁體中文是原本的文字() {
    // 抽幾項 spec 原文（§7.1、§7.4、§10.2、§10.11），確認搬進字串表時沒有改寫。
    let text = of(AppLanguage::TraditionalChinese);

    assert_eq!(text.run_timed_out, "失敗（逾時）");
    assert_eq!(text.tray_counts, "{0} 進行中 · {1} 失敗 · {2}");
    assert_eq!(text.banner_unauthorized, "尚未登入 GitHub。請在終端機執行 gh auth login，或到設定貼上 PAT。");
    assert_eq!(text.empty_filtered_out, "目前的篩選條件沒有符合的執行。");
}

#[test]
fn 無法復原的錯誤通知_說明程式會關閉並指出error_log() {
    // App 的畫面引擎失效或記憶體不足時結束程式，收尾之後用系統訊息框顯示一次。
    // 不寫成單一原因：畫面引擎也可能因為記憶體以外的原因失效。
    assert_eq!(
        of(AppLanguage::TraditionalChinese).error_unrecoverable_with_log,
        "IsItGreenYet 發生無法復原的錯誤（畫面引擎失效或記憶體不足），程式將會關閉。\n\n詳細內容已記錄到：\n{0}\n\n請稍後重新開啟 IsItGreenYet。"
    );
    assert_eq!(
        of(AppLanguage::English).error_unrecoverable_with_log,
        "IsItGreenYet hit an error it can't recover from (the rendering engine failed or memory ran out), so it will close.\n\nDetails were saved to:\n{0}\n\nPlease start IsItGreenYet again later."
    );
}

#[test]
fn 設定頁引用的選單名稱和run選單一致() {
    // 設定頁「…『這筆完成時通知我』的 run 完成時通知」引用 run 選單的項目名稱，畫面上要找得到同一個名稱。
    let (chinese, english) = (of(AppLanguage::TraditionalChinese), of(AppLanguage::English));

    assert!(chinese.settings_notify_watched.contains(&format!("「{}」", chinese.menu_watch)));
    assert!(english.settings_notify_watched.contains(&format!("\"{}\"", english.menu_watch)));
}

#[test]
fn 寫入設定的說明引用的選單名稱和run選單一致() {
    // 設定頁「寫入操作」的說明（第二階段 spec §9.5）引用 run 選單的寫入項目，畫面上要找得到同一個名稱。
    let items: [fn(&TextTable) -> &'static str; 4] = [
        |text| text.menu_rerun_failed_jobs,
        |text| text.menu_rerun_all,
        |text| text.menu_cancel_run,
        |text| text.menu_force_cancel,
    ];
    let (chinese, english) = (of(AppLanguage::TraditionalChinese), of(AppLanguage::English));

    for item in items {
        assert!(chinese.settings_allow_write_actions_hint.contains(&format!("「{}」", item(chinese))));
        assert!(english.settings_allow_write_actions_hint.contains(&format!("\"{}\"", item(english))));
    }
}

#[test]
fn PAT與寫入設定的說明寫出GitHub的權限名稱() {
    // 第二階段 spec §9.5：fine-grained PAT 要另外開的權限，照 GitHub 畫面上的名稱寫（不翻譯）。
    const PERMISSION: &str = "Actions: Read and write";
    for language in LANGUAGES {
        assert!(of(language).settings_pat_hint_default.contains(PERMISSION));
        assert!(of(language).settings_allow_write_actions_hint.contains(PERMISSION));
    }
}

#[test]
fn 英文的數量與分項寫法() {
    let text = of(AppLanguage::English);

    // 只有 1 個 repo 時也通（審查回報：原本是「0 of 1 repos done」）。
    assert_eq!(format(text.empty_loading_progress, &["0", "1"]), "Loading repos (0 of 1 done)");

    // 多個問題各自成句，項目裡沒有分號。
    let notes = [
        text.problem_pull_requests_unavailable,
        &format(text.problem_insufficient_permission_needs, &["actions=read"]),
    ]
    .join(text.problem_separator);
    assert_eq!(
        notes,
        "Missing the Pull requests permission, or not accessible. Insufficient permissions (requires actions=read)"
    );
    assert_eq!(
        format(text.repos_not_forcible, &[text.skip_no_workflows]),
        "Can't be force included: No workflows, or Actions is disabled (can't tell which)"
    );
}

#[test]
fn 單數複數依數量選格式() {
    let text = of(AppLanguage::English);
    let runs = |count| plural(count, text.summary_runs_one, text.summary_runs_other, &[]);

    assert_eq!(runs(1), "1 run");
    assert_eq!(runs(0), "0 runs");
    assert_eq!(runs(2), "2 runs");
    assert_eq!(
        plural(1, text.action_visible_repos_one, text.action_visible_repos_other, &["3"]),
        "1 repo visible (3 private)"
    );
}

#[test]
fn 數字用InvariantCulture不加千分位() {
    let text = of(AppLanguage::English);

    assert_eq!(format(text.summary_api_remaining, &["4870", "5000"]), "API 4870/5000 left");
    assert_eq!(plural(12345, text.summary_runs_one, text.summary_runs_other, &[]), "12345 runs");
}

#[test]
fn 第一次執行的預設語言依Windows顯示語言() {
    for (culture, expected) in [
        ("zh-TW", AppLanguage::TraditionalChinese),
        ("zh-CN", AppLanguage::TraditionalChinese),
        ("zh-HK", AppLanguage::TraditionalChinese),
        ("zh-Hans", AppLanguage::TraditionalChinese),
        ("zh-Hant", AppLanguage::TraditionalChinese),
        ("zh", AppLanguage::TraditionalChinese),
        ("en-US", AppLanguage::English),
        ("en-GB", AppLanguage::English),
        ("ja-JP", AppLanguage::English),
        ("ko-KR", AppLanguage::English),
        ("", AppLanguage::English),
    ] {
        assert_eq!(AppLanguage::from_display_culture(Some(culture)), expected, "{culture}");
    }
}

#[test]
fn 沒有顯示語言時用英文() {
    assert_eq!(AppLanguage::from_display_culture(None), AppLanguage::English);
}
