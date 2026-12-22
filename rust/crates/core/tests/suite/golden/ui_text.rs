use iigy_core::localization::{AppLanguage, database_rebuilt, format, plural};

use super::{assert_same, lines};

#[test]
fn 填入參數_單複數與預設語言和csharp版相同() {
    let mut differences = Vec::new();
    for line in lines("ui_text") {
        let text = |key: &str| line[key].as_str().expect(key);
        let same = if let Some(args) = line["args"].as_array() {
            let args: Vec<&str> = args.iter().map(|arg| arg.as_str().expect("arg")).collect();
            format(text("format"), &args) == text("text")
        } else if let Some(count) = line["count"].as_i64() {
            plural(count, "{0} one {1}", "{0} other {1}", &["m"]) == text("text")
        } else if line["rebuilt"].is_boolean() {
            let backup = line["backup"].as_str();
            database_rebuilt(backup, AppLanguage::TraditionalChinese) == text("chinese")
                && database_rebuilt(backup, AppLanguage::English) == text("english")
        } else {
            let is_chinese =
                AppLanguage::from_display_culture(Some(text("culture"))) == AppLanguage::TraditionalChinese;
            line["chinese"] == is_chinese
        };
        if !same {
            differences.push(line.to_string());
        }
    }

    assert_same("ui_text", &differences);
}
