//! 從下載的內容留下最後 N 行，不把整份 log 載入記憶體（LogTail.cs；job log 可能有數十 MB）。

use std::collections::VecDeque;

use crate::{CoreError, Result};

/// 設計選擇（spec 沒有規定）：一行最多保留的字元數（UTF-16，同 C# 版）。沒有換行的超長內容只留這一行的結尾，
/// 否則整份沒有換行的 log 會變成一行、全部留在記憶體裡。
pub const MAX_LINE_LENGTH: usize = 16 * 1024;

const BYTE_ORDER_MARK: char = '\u{FEFF}';

const REPLACEMENT: &str = "\u{FFFD}";

/// 一段一段餵入內容，維護「目前這一行」與最後 N 行。
///
/// 行尾同 .NET 的 `StreamReader.ReadLine`：`\r\n`、`\n`、單獨的 `\r` 都算；最後一行沒有換行也算一行；開頭的 BOM 去掉。
/// 不合法的 UTF-8 換成替代字元。
pub struct LogTail {
    max_lines: usize,
    lines: VecDeque<String>,
    /// 目前這一行，UTF-16。
    current: Vec<u16>,
    /// 上一段結尾還沒湊成字元的位元組（最多 3 個）。
    pending: Vec<u8>,
    at_start: bool,
    after_carriage_return: bool,
}

impl LogTail {
    /// `max_lines` 必須大於 0。
    pub fn new(max_lines: i32) -> Result<Self> {
        let max_lines = usize::try_from(max_lines).ok().filter(|count| *count > 0);
        Ok(Self {
            max_lines: max_lines.ok_or_else(|| CoreError::Argument("log 的行數必須大於 0。".to_owned()))?,
            lines: VecDeque::new(),
            current: Vec::new(),
            pending: Vec::new(),
            at_start: true,
            after_carriage_return: false,
        })
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if self.pending.is_empty() {
            self.decode(bytes);
        } else {
            let mut joined = std::mem::take(&mut self.pending);
            joined.extend_from_slice(bytes);
            self.decode(&joined);
        }
    }

    /// 內容讀完了；回傳最後 N 行。
    pub fn finish(mut self) -> Vec<String> {
        // 結尾還沒湊成字元的位元組（截斷的 UTF-8）換成替代字元。
        if !self.pending.is_empty() {
            self.push_text(REPLACEMENT);
        }

        // 最後一行沒有換行也算一行；以換行結尾時不多出一個空行。
        if !self.current.is_empty() {
            self.end_line();
        }

        self.lines.into()
    }

    fn decode(&mut self, mut bytes: &[u8]) {
        loop {
            let error = match std::str::from_utf8(bytes) {
                Ok(text) => return self.push_text(text),
                Err(error) => error,
            };
            let (valid, rest) = bytes.split_at(error.valid_up_to());
            self.push_text(std::str::from_utf8(valid).expect("validated above"));
            let Some(invalid) = error.error_len() else {
                self.pending = rest.to_vec();
                return;
            };
            self.push_text(REPLACEMENT);
            bytes = &rest[invalid..];
        }
    }

    fn push_text(&mut self, mut text: &str) {
        if self.at_start && !text.is_empty() {
            self.at_start = false;
            text = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
        }

        while !text.is_empty() {
            // \r\n 可能被切在兩段之間：上一段以 \r 結尾時，這一段開頭的 \n 不算新的一行。
            if std::mem::take(&mut self.after_carriage_return)
                && let Some(rest) = text.strip_prefix('\n')
            {
                text = rest;
                continue;
            }

            let Some(line_break) = text.find(['\r', '\n']) else {
                self.append(text);
                return;
            };

            self.append(&text[..line_break]);
            self.end_line();
            self.after_carriage_return = text.as_bytes()[line_break] == b'\r';
            text = &text[line_break + 1..];
        }
    }

    fn append(&mut self, text: &str) {
        self.current.extend(text.encode_utf16());

        // 超過上限兩倍才裁掉前面，攤提下來每個字元只搬一次。
        if self.current.len() > 2 * MAX_LINE_LENGTH {
            self.current.drain(..self.current.len() - MAX_LINE_LENGTH);
        }
    }

    fn end_line(&mut self) {
        let start = self.current.len().saturating_sub(MAX_LINE_LENGTH);
        // 剛好裁在代理對中間時，留下的那一半換成替代字元。
        self.lines.push_back(String::from_utf16_lossy(&self.current[start..]));
        self.current.clear();
        if self.lines.len() > self.max_lines {
            self.lines.pop_front();
        }
    }
}
