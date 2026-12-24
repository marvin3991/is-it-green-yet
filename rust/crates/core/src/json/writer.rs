//! 寫 JSON（`Utf8JsonWriter`）。兩種寫法各對應 C# 版的一組 `JsonSerializerOptions`。

use std::fmt::Write as _;

use super::escaped::ESCAPED_BMP_RANGES;
use super::time;
use crate::NEW_LINE;
use crate::time::DateTimeOffset;

const INDENT: &str = "  ";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Settings,
    Status,
}

pub struct JsonWriter {
    out: String,
    style: Style,
    depth: usize,
    /// 目前這一層還沒有寫過任何項目。
    first: bool,
}

/// 可以寫成 JSON 的值。
pub trait WriteJson {
    fn write_json(&self, writer: &mut JsonWriter);
}

impl JsonWriter {
    /// settings.json：縮排兩格，中文原樣寫出，時間保留時差。
    pub fn settings(value: &impl WriteJson) -> String {
        Self::write(value, Style::Settings)
    }

    /// 狀態 JSON：一行、純 ASCII（同 System.Text.Json 預設的 encoder，HTML 會用到的符號也跳脫），時間是 UTC、結尾 `Z`。
    pub fn status(value: &impl WriteJson) -> String {
        Self::write(value, Style::Status)
    }

    fn write(value: &impl WriteJson, style: Style) -> String {
        let mut writer = Self { out: String::new(), style, depth: 0, first: true };
        value.write_json(&mut writer);
        writer.out
    }

    /// 寫一個物件；`fields` 用 [`Self::field`] 依序寫欄位。
    pub fn object(&mut self, fields: impl FnOnce(&mut Self)) {
        self.nested('{', '}', fields);
    }

    pub fn field(&mut self, name: &str, value: &(impl WriteJson + ?Sized)) {
        self.separate();
        self.text(name);
        self.out.push(':');
        if self.style == Style::Settings {
            self.out.push(' ');
        }
        value.write_json(self);
    }

    fn array<T: WriteJson>(&mut self, items: &[T]) {
        self.nested('[', ']', |writer| {
            for item in items {
                writer.separate();
                item.write_json(writer);
            }
        });
    }

    fn nested(&mut self, open: char, close: char, content: impl FnOnce(&mut Self)) {
        self.out.push(open);
        self.first = true;
        self.depth += 1;
        content(self);
        self.depth -= 1;
        if !self.first {
            self.new_line();
        }
        self.out.push(close);
        // 外面那一層至少有這一項。
        self.first = false;
    }

    fn separate(&mut self) {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        self.new_line();
    }

    fn new_line(&mut self) {
        if self.style == Style::Settings {
            self.out.push_str(NEW_LINE);
            for _ in 0..self.depth {
                self.out.push_str(INDENT);
            }
        }
    }

    fn text(&mut self, text: &str) {
        self.out.push('"');
        for c in text.chars() {
            match c {
                '\\' => self.out.push_str(r"\\"),
                '"' if self.style == Style::Settings => self.out.push_str("\\\""),
                '\u{8}' => self.out.push_str(r"\b"),
                '\u{C}' => self.out.push_str(r"\f"),
                '\n' => self.out.push_str(r"\n"),
                '\r' => self.out.push_str(r"\r"),
                '\t' => self.out.push_str(r"\t"),
                _ if self.style.escapes(c) => {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        write!(self.out, "\\u{unit:04X}").expect("writing text");
                    }
                }
                _ => self.out.push(c),
            }
        }
        self.out.push('"');
    }
}

impl Style {
    /// 要寫成 `\uXXXX`。
    fn escapes(self, c: char) -> bool {
        match (self, u16::try_from(u32::from(c))) {
            // BMP 以外的字元兩種寫法都跳脫成兩個代理字元。
            (_, Err(_)) => true,
            (Self::Settings, Ok(unit)) => {
                let next = ESCAPED_BMP_RANGES.partition_point(|(first, _)| *first <= unit);
                next > 0 && unit <= ESCAPED_BMP_RANGES[next - 1].1
            }
            (Self::Status, Ok(_)) => !matches!(c, ' '..='~') || matches!(c, '"' | '&' | '\'' | '+' | '<' | '>' | '`'),
        }
    }
}

/// .NET 寫 double 的方式：最短而且讀得回同一個值的數字；10 的次方小於 -4 或不小於 17 時用科學記號，次方至少兩位、一定有正負號。
fn number_text(value: f64) -> String {
    const SCIENTIFIC_BELOW: i32 = -4;
    const SCIENTIFIC_FROM: i32 = 17;
    let scientific = format!("{value:e}");
    let (digits, exponent) = scientific.split_once('e').expect("scientific notation");
    let exponent: i32 = exponent.parse().expect("exponent");
    if (SCIENTIFIC_BELOW..SCIENTIFIC_FROM).contains(&exponent) {
        return value.to_string();
    }
    format!("{digits}E{}{:02}", if exponent < 0 { '-' } else { '+' }, exponent.abs())
}

impl WriteJson for bool {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.out.push_str(if *self { "true" } else { "false" });
    }
}

impl WriteJson for i32 {
    fn write_json(&self, writer: &mut JsonWriter) {
        i64::from(*self).write_json(writer);
    }
}

impl WriteJson for i64 {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.out.push_str(&self.to_string());
    }
}

/// 只能是有限數（JSON 沒有無限大與 NaN）。
impl WriteJson for f64 {
    fn write_json(&self, writer: &mut JsonWriter) {
        assert!(self.is_finite(), "JSON numbers must be finite");
        writer.out.push_str(&number_text(*self));
    }
}

impl WriteJson for str {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.text(self);
    }
}

impl WriteJson for String {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.text(self);
    }
}

impl WriteJson for DateTimeOffset {
    fn write_json(&self, writer: &mut JsonWriter) {
        let text = match writer.style {
            Style::Settings => time::offset_text(*self),
            Style::Status => time::utc_text(*self),
        };
        // 都是 ASCII，C# 版也不經過 encoder（`+` 不跳脫）。
        write!(writer.out, "\"{text}\"").expect("writing text");
    }
}

/// `None` 寫成 `null`，不省略欄位。
impl<T: WriteJson> WriteJson for Option<T> {
    fn write_json(&self, writer: &mut JsonWriter) {
        match self {
            Some(value) => value.write_json(writer),
            None => writer.out.push_str("null"),
        }
    }
}

impl<T: WriteJson> WriteJson for [T] {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.array(self);
    }
}

impl<T: WriteJson> WriteJson for Vec<T> {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.array(self);
    }
}

impl<T: WriteJson + ?Sized> WriteJson for &T {
    fn write_json(&self, writer: &mut JsonWriter) {
        (**self).write_json(writer);
    }
}
