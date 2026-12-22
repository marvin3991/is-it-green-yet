use std::fmt::Debug;

use iigy_core::engine::WriteResult;
use iigy_core::localization::AppLanguage;
use iigy_core::localization::write_text::{self, ConfirmTarget};
use serde_json::{Value, json};

use super::{assert_same, lines};
use crate::localization::{ACTION_BLOCKS, NOT_SENT_REASONS, WRITE_ACTIONS, WRITE_OUTCOMES, WRITE_REJECT_REASONS};

#[test]
fn 寫入操作的文字和csharp版相同() {
    let differences: Vec<String> = lines("write_text")
        .iter()
        .filter_map(|line| {
            let actual = texts(line);
            let fields = actual.as_object().expect("object");
            fields.iter().any(|(key, value)| *value != line[key]).then(|| format!("{actual} != {line}"))
        })
        .collect();

    assert_same("write_text", &differences);
}

/// 這一行要比的欄位，用 Rust 版算出來的值。
fn texts(line: &Value) -> Value {
    let language = named([AppLanguage::TraditionalChinese, AppLanguage::English], &line["lang"]).expect("lang");
    if line["sending"].is_string() {
        return json!({ "sending": write_text::sending(language), "cancelling": write_text::cancelling(language) });
    }
    if let Some(block) = named(ACTION_BLOCKS, &line["block"]) {
        return json!({ "text": write_text::block(block, language) });
    }
    if let Some(action) = named(WRITE_ACTIONS, &line["menu"]) {
        return json!({ "text": write_text::menu_label(action, language) });
    }
    if let Some(action) = named(WRITE_ACTIONS, &line["confirm"]) {
        let target = ConfirmTarget {
            repo_full_name: "octo-org/{1}".to_owned(),
            workflow: "CI 中文".to_owned(),
            run_number: 42,
            attempt: 2,
            branch: text(&line["branch"]),
        };
        let shown = write_text::confirm(action, &target, language);
        return json!({
            "texts": [shown.title, shown.target, shown.body, shown.confirm_label, shown.cancel_label],
            "danger": shown.danger,
        });
    }
    let result = WriteResult {
        status_code: i32::try_from(line["status"].as_i64().expect("status")).expect("status"),
        rejected: named(WRITE_REJECT_REASONS, &line["rejected"]),
        not_sent: named(NOT_SENT_REASONS, &line["notSent"]),
        block: named(ACTION_BLOCKS, &line["reason"]),
        server_message: text(&line["message"]),
        accepted_permissions: text(&line["permissions"]),
        ..WriteResult::new(
            named(WRITE_ACTIONS, &line["action"]).expect("action"),
            named(WRITE_OUTCOMES, &line["outcome"]).expect("outcome"),
        )
    };
    let shown = write_text::result(&result, language);
    json!({ "asDialog": shown.as_ref().map(|shown| shown.as_dialog), "text": shown.map(|shown| shown.text) })
}

/// 列舉值的名稱兩邊相同，用 `Debug` 的輸出找。
fn named<T: Debug, const N: usize>(values: [T; N], name: &Value) -> Option<T> {
    let name = name.as_str()?;
    Some(values.into_iter().find(|value| format!("{value:?}") == name).unwrap_or_else(|| panic!("{name}")))
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}
