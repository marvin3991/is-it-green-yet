use iigy_core::localization::{self, AppLanguage};

use super::{assert_same, lines};

#[test]
fn 兩種語言的字串表和csharp版相同() {
    let lines = lines("text_table");
    let mut differences = Vec::new();
    for (language, key) in [(AppLanguage::TraditionalChinese, "chinese"), (AppLanguage::English, "english")] {
        let entries = localization::of(language).entries();
        assert_eq!(entries.len(), lines.len());
        for ((name, text), line) in entries.iter().zip(&lines) {
            if line["name"] != *name || line[key] != *text {
                differences.push(format!("{name}: {text:?} != {line}"));
            }
        }
    }

    assert_same("text_table", &differences);
}
