//! 視窗位置的相交判斷與置中和 C# 版逐行比對。數值以文字存放，讀回來要一個位元都不差。

use iigy_presenter::window_placement::{
    DipRect, PixelRect, Screens, center_on_primary_work_area, intersects_any_work_area,
};
use serde_json::Value;

use crate::shell_support::{assert_no_differences, golden_lines};

fn number(value: &Value) -> f64 {
    match value.as_str().unwrap() {
        "NaN" => f64::NAN,
        "Infinity" => f64::INFINITY,
        text => text.parse().unwrap(),
    }
}

fn numbers<const N: usize>(value: &Value) -> [f64; N] {
    let values: Vec<f64> = value.as_array().unwrap().iter().map(number).collect();
    values.try_into().unwrap()
}

fn screens(value: &Value) -> Screens {
    let all: Vec<PixelRect> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|area| {
            let edge = |index: usize| i32::try_from(area[index].as_i64().unwrap()).unwrap();
            PixelRect { left: edge(0), top: edge(1), right: edge(2), bottom: edge(3) }
        })
        .collect();
    Screens { primary: all[0], all }
}

#[test]
fn 相交與置中相同() {
    let mut differences = Vec::new();
    let mut visible = 0;
    for line in golden_lines("window_placement") {
        let screens = screens(&line["screens"]);
        let scale = number(&line["scale"]);
        if line["size"].is_null() {
            let [left, top, width, height] = numbers(&line["bounds"]);
            let actual = intersects_any_work_area(DipRect { left, top, width, height }, &screens, scale);
            visible += usize::from(actual);
            if line["visible"] != actual {
                differences.push(format!("{line}"));
            }
            continue;
        }

        let [width, height] = numbers(&line["size"]);
        let actual = center_on_primary_work_area(width, height, &screens, scale);
        if [actual.left, actual.top, actual.width, actual.height] != numbers::<4>(&line["centered"]) {
            differences.push(format!("{line} / Rust {actual:?}"));
        }
    }
    assert!(visible > 100, "只有 {visible} 筆看得到");
    assert_no_differences(&differences);
}
