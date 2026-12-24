//! 提示視窗和 C# 版逐步比對：同一串操作之後的內容、倒數、事件與 error.log 都要相同。

use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::engine::EngineCommand;
use iigy_core::notifications::{ToastContent, ToastLine, ToastTone};
use iigy_core::time::TimeSpan;
use iigy_core::uri::Uri;
use iigy_presenter::toast::{ToastEffect, ToastWindow, header_icon_frame, toast_position};
use iigy_presenter::window_placement::PixelRect;
use iigy_test_support::ManualClock;
use serde_json::{Value, json};

use crate::fake_host::FakeHost;
use crate::shell_support::{LogReader, assert_no_differences, golden_lines, start};

fn tone(value: &Value) -> ToastTone {
    match value.as_str().unwrap() {
        "Failure" => ToastTone::Failure,
        "Success" => ToastTone::Success,
        "Neutral" => ToastTone::Neutral,
        other => panic!("{other}"),
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn uri(value: &Value) -> Option<Uri> {
    value.as_str().map(|text| Uri::parse(text).unwrap())
}

fn content(value: &Value) -> ToastContent {
    let line = |line: &Value| ToastLine { text: text(&line["text"]), url: uri(&line["url"]), tone: ToastTone::Neutral };
    ToastContent {
        title: text(&value["title"]),
        lines: value["lines"].as_array().unwrap().iter().map(line).collect(),
        more_text: value["more"].as_str().map(str::to_owned),
        tone: tone(&value["tone"]),
        duration: TimeSpan::from_ticks(value["ticks"].as_i64().unwrap()),
        open_url: uri(&value["open"]),
    }
}

struct Script {
    toast: ToastWindow,
    clock: Arc<ManualClock>,
    host: FakeHost,
    log: LogReader,
    events: Vec<String>,
    launch_fails: bool,
}

impl Script {
    fn new() -> Self {
        let clock = ManualClock::new(start());
        Self {
            toast: ToastWindow::new(clock.clone()),
            host: FakeHost::new(&clock),
            clock,
            log: LogReader::default(),
            events: Vec::new(),
            launch_fails: false,
        }
    }

    /// App 做完回傳的動作，再看提示是不是關掉了。
    fn follow(&mut self, effect: Option<ToastEffect>) {
        match effect {
            Some(ToastEffect::OpenMainWindow) => self.events.push("main".to_owned()),
            Some(ToastEffect::OpenLink(url)) => {
                self.events.push(format!("open:{url}"));
                let result = if self.launch_fails {
                    Err(CoreError::Os { code: 1155, message: "沒有關聯".to_owned() })
                } else {
                    Ok(())
                };
                self.toast.finish_open_link(&self.host, result);
            }
            None => {}
        }
        for command in self.host.take_posted() {
            assert_eq!(command, EngineCommand::ToastDismissed);
            self.events.push("dismissed".to_owned());
        }
    }

    fn apply(&mut self, contents: &[ToastContent], step: &Value) {
        let value = step["value"].as_i64().unwrap();
        self.launch_fails = step["fails"].as_bool().unwrap();
        let visible = self.toast.is_visible();
        let mut effect = None;
        match step["op"].as_str().unwrap() {
            "present" => self.toast.present(contents[value as usize].clone()),
            "advance" => {
                self.clock.advance(TimeSpan::from_millis(value));
                self.toast.tick(&self.host);
            }
            "wm_close" => self.toast.close_clicked(&self.host),
            "shutdown" => self.toast.shut_down(),
            // 隱藏的視窗收不到滑鼠事件。
            _ if !visible => {}
            "enter" => self.toast.pointer_entered(),
            "leave" => self.toast.pointer_left(),
            "press" => self.toast.frame_pressed(),
            "release" => effect = self.toast.frame_released(&self.host),
            "click" => {
                self.toast.frame_pressed();
                effect = self.toast.frame_released(&self.host);
            }
            "line" => effect = self.toast.line_clicked(&self.host, value as usize),
            "close" => self.toast.close_clicked(&self.host),
            other => panic!("{other}"),
        }
        self.follow(effect);
    }

    fn state(&mut self) -> Value {
        let view = self.toast.view();
        let view = view.as_ref();
        json!({
            "title": view.map(|view| &view.title),
            "more": view.and_then(|view| view.more_text.as_ref()),
            "lines": view.map(|view| view.lines.len()),
            "tone": view.map(|view| format!("{:?}", view.tone)),
            "due": self.toast.next_tick().map(TimeSpan::ticks),
            "events": std::mem::take(&mut self.events),
            "log": self.log.new_entries(&self.host.error_log_text()),
        })
    }
}

#[test]
fn 一連串操作之後的狀態相同() {
    let lines = golden_lines("toast_scripts");
    let contents: Vec<ToastContent> = lines[0]["contents"].as_array().unwrap().iter().map(content).collect();
    let mut differences = Vec::new();
    for (index, line) in lines[1..].iter().enumerate() {
        let mut script = Script::new();
        for (at, step) in line["steps"].as_array().unwrap().iter().enumerate() {
            script.apply(&contents, step);
            let actual = script.state();
            let wrong: Vec<String> = actual
                .as_object()
                .unwrap()
                .iter()
                .filter(|(key, value)| step[key.as_str()] != **value)
                .map(|(key, value)| format!("{key}: C# {} / Rust {value}", step[key.as_str()]))
                .collect();
            if !wrong.is_empty() {
                differences.push(format!(
                    "第 {index} 段第 {at} 步 {} {}：{}",
                    step["op"],
                    step["value"],
                    wrong.join("；")
                ));
                // 之後的步驟都會跟著不同。
                break;
            }
        }
    }
    assert_no_differences(&differences);
}

#[test]
fn 位置與標頭圖示相同() {
    let mut differences = Vec::new();
    for line in golden_lines("toast_placement") {
        let int = |value: &Value| i32::try_from(value.as_i64().unwrap()).unwrap();
        let (expected, actual) = if line["work"].is_null() {
            let frames: Vec<u32> =
                line["frames"].as_array().unwrap().iter().map(|width| int(width).cast_unsigned()).collect();
            // 標頭圖示是 16 個邏輯單位（Size.Icon）。
            let index = header_icon_frame(&frames, 16.0 * line["scale"].as_f64().unwrap());
            (line["index"].clone(), json!(index))
        } else {
            let work: Vec<i32> = line["work"].as_array().unwrap().iter().map(int).collect();
            let work = PixelRect { left: work[0], top: work[1], right: work[2], bottom: work[3] };
            let (x, y) = toast_position(work, int(&line["width"]), int(&line["height"]), 1.0);
            (json!([line["x"], line["y"]]), json!([x, y]))
        };
        if expected != actual {
            differences.push(format!("{line} / Rust {actual}"));
        }
    }
    assert_no_differences(&differences);
}
