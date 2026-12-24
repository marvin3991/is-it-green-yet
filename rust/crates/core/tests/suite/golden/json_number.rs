use iigy_core::json::JsonWriter;

use super::{assert_same, lines};

#[test]
fn 小數的寫法和csharp版相同() {
    let mut differences = Vec::new();
    for line in lines("json_number") {
        let bits = u64::from_str_radix(line["bits"].as_str().expect("bits"), 16).expect("bits");
        let expected = line["text"].as_str().expect("text");
        for actual in [JsonWriter::settings(&f64::from_bits(bits)), JsonWriter::status(&f64::from_bits(bits))] {
            if actual != expected {
                differences.push(format!("{bits:016X}: {actual} != {expected}"));
            }
        }
    }

    assert_same("json_number", &differences);
}
