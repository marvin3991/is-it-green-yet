//! 依序讀的 JSON 解析器（`Utf8JsonReader`）：呼叫端照自己的型別一個值一個值地讀，不先建成樹。

use std::borrow::Cow;

use crate::{CoreError, Result};

/// 物件與陣列最多幾層（System.Text.Json 的預設）。
const MAX_DEPTH: usize = 64;

/// 註解裡不能有這兩個換行字元（同 System.Text.Json），它們會讓「註解到哪裡結束」看起來和實際不同。
const UNICODE_LINE_BREAKS: [char; 2] = ['\u{2028}', '\u{2029}'];

pub struct JsonReader<'a> {
    text: &'a str,
    /// 下一個要讀的位元組。
    at: usize,
    depth: usize,
    /// 接受註解與結尾逗號。
    lenient: bool,
}

impl<'a> JsonReader<'a> {
    /// 只接受合法的 JSON。
    pub fn strict(text: &'a str) -> Self {
        Self { text, at: 0, depth: 0, lenient: false }
    }

    /// 另外接受註解與結尾逗號，給手動編輯過的設定檔用。
    pub fn lenient(text: &'a str) -> Self {
        Self { lenient: true, ..Self::strict(text) }
    }

    /// 讀一個物件。每個欄位呼叫一次 `field`，它必須讀掉這個欄位的值；重複的鍵會呼叫好幾次，後面的蓋掉前面的就是「最後一個算數」。
    pub fn object(&mut self, mut field: impl FnMut(&mut Self, &str) -> Result<()>) -> Result<()> {
        self.items(b'{', b'}', |reader| {
            let raw = reader.raw_text()?;
            let name = reader.unescape(raw)?;
            reader.colon()?;
            field(reader, &name)
        })
    }

    /// 讀一個陣列。每個元素呼叫一次 `item`，它必須讀掉這個元素。
    pub fn array(&mut self, item: impl FnMut(&mut Self) -> Result<()>) -> Result<()> {
        self.items(b'[', b']', item)
    }

    /// 是 `null` 時回 `None`，否則用 `read` 讀。
    pub fn nullable<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        if self.peek()? == Some(b'n') {
            self.literal("null")?;
            return Ok(None);
        }
        read(self).map(Some)
    }

    pub fn bool(&mut self) -> Result<bool> {
        if self.peek()? == Some(b't') {
            self.literal("true")?;
            return Ok(true);
        }
        self.literal("false")?;
        Ok(false)
    }

    /// 只接受整數的寫法：`3.0`、`3e1` 都不行。
    pub fn i32(&mut self) -> Result<i32> {
        self.number()?.parse().map_err(|_| self.error())
    }

    pub fn i64(&mut self) -> Result<i64> {
        self.number()?.parse().map_err(|_| self.error())
    }

    /// 太大的值是無限大，同 .NET。
    pub fn f64(&mut self) -> Result<f64> {
        self.number()?.parse().map_err(|_| self.error())
    }

    pub fn string(&mut self) -> Result<String> {
        let raw = self.raw_text()?;
        self.unescape(raw).map(Cow::into_owned)
    }

    /// 下一個值是不是字串。
    pub fn is_string(&mut self) -> Result<bool> {
        Ok(self.peek()? == Some(b'"'))
    }

    /// 跳過下一個值，不管是什麼。語法照樣檢查，字串的內容不解碼。
    pub fn skip(&mut self) -> Result<()> {
        match self.peek()? {
            Some(b'{') => self.items(b'{', b'}', |reader| {
                reader.raw_text()?;
                reader.colon()?;
                reader.skip()
            }),
            Some(b'[') => self.items(b'[', b']', Self::skip),
            Some(b'"') => self.raw_text().map(drop),
            Some(b'n') => self.literal("null"),
            Some(b't' | b'f') => self.bool().map(drop),
            _ => self.number().map(drop),
        }
    }

    /// 後面不可以再有別的內容。
    pub fn end(&mut self) -> Result<()> {
        if self.peek()?.is_some() { Err(self.error()) } else { Ok(()) }
    }

    /// 目前位置的錯誤。訊息是英文：命令列的 stderr 只能有 ASCII。
    pub fn error(&self) -> CoreError {
        let before = &self.text.as_bytes()[..self.at];
        let line = before.iter().filter(|byte| **byte == b'\n').count();
        let column = before.iter().rev().take_while(|byte| **byte != b'\n').count();
        CoreError::Json(format!("The JSON value is not valid. LineNumber: {line} | BytePositionInLine: {column}."))
    }

    fn items(&mut self, open: u8, close: u8, mut item: impl FnMut(&mut Self) -> Result<()>) -> Result<()> {
        self.expect(open)?;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error());
        }
        let mut first = true;
        // 開頭就結束是空的；逗號之後才結束是結尾逗號。
        while !((first || self.lenient) && self.take(close)?) {
            first = false;
            item(self)?;
            if self.take(close)? {
                break;
            }
            self.expect(b',')?;
        }
        self.depth -= 1;
        Ok(())
    }

    /// 跳過空白（與註解）之後的位元組，不讀掉。
    fn peek(&mut self) -> Result<Option<u8>> {
        loop {
            let next = self.skip_blank();
            if next != Some(b'/') || !self.lenient {
                return Ok(next);
            }
            self.comment()?;
        }
    }

    /// 只跳過空白，回傳下一個位元組。
    fn skip_blank(&mut self) -> Option<u8> {
        let rest = &self.text[self.at..];
        self.at += rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
        self.text.as_bytes().get(self.at).copied()
    }

    /// 鍵與冒號之間只能有空白，不能有註解（同 System.Text.Json）。
    fn colon(&mut self) -> Result<()> {
        if self.skip_blank() != Some(b':') {
            return Err(self.error());
        }
        self.at += 1;
        Ok(())
    }

    fn comment(&mut self) -> Result<()> {
        let rest = &self.text[self.at..];
        let length = if rest.starts_with("//") {
            let length = rest.find(['\r', '\n']).unwrap_or(rest.len());
            if rest[..length].contains(UNICODE_LINE_BREAKS) {
                return Err(self.error());
            }
            length
        } else {
            const OPEN: &str = "/*";
            const CLOSE: &str = "*/";
            let body = rest.strip_prefix(OPEN).ok_or_else(|| self.error())?;
            OPEN.len() + body.find(CLOSE).ok_or_else(|| self.error())? + CLOSE.len()
        };
        self.at += length;
        Ok(())
    }

    /// 下一個位元組是 `byte` 時讀掉它。
    fn take(&mut self, byte: u8) -> Result<bool> {
        let found = self.peek()? == Some(byte);
        self.at += usize::from(found);
        Ok(found)
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.take(byte)? { Ok(()) } else { Err(self.error()) }
    }

    fn literal(&mut self, word: &str) -> Result<()> {
        self.peek()?;
        if !self.text[self.at..].starts_with(word) {
            return Err(self.error());
        }
        self.at += word.len();
        Ok(())
    }

    /// 數字的原文，照 JSON 的文法。
    fn number(&mut self) -> Result<&'a str> {
        self.peek()?;
        let start = self.at;
        self.at += usize::from(self.next_is(b"-"));
        let leading_zero = self.next_is(b"0");
        if self.digits()? > 1 && leading_zero {
            return Err(self.error());
        }
        if self.next_is(b".") {
            self.at += 1;
            self.digits()?;
        }
        if self.next_is(b"eE") {
            self.at += 1;
            self.at += usize::from(self.next_is(b"+-"));
            self.digits()?;
        }
        Ok(&self.text[start..self.at])
    }

    /// 至少一個數字，回傳有幾個。
    fn digits(&mut self) -> Result<usize> {
        let count = self.text.as_bytes()[self.at..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        if count == 0 {
            return Err(self.error());
        }
        self.at += count;
        Ok(count)
    }

    fn next_is(&self, any_of: &[u8]) -> bool {
        self.text.as_bytes().get(self.at).is_some_and(|byte| any_of.contains(byte))
    }

    /// 引號裡的原文；跳脫的寫法已經檢查過，還沒有解碼。
    fn raw_text(&mut self) -> Result<&'a str> {
        /// `\n` 這類兩個字元的跳脫，以及 `\uXXXX`。
        const SHORT_ESCAPE: usize = 2;
        const UNICODE_ESCAPE: usize = 6;

        self.expect(b'"')?;
        let start = self.at;
        loop {
            let rest = &self.text.as_bytes()[self.at..];
            self.at += match rest {
                [b'"', ..] => break,
                [b'\\', b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't', ..] => SHORT_ESCAPE,
                [b'\\', b'u', hex @ ..]
                    if hex.len() >= HEX_DIGITS && hex[..HEX_DIGITS].iter().all(u8::is_ascii_hexdigit) =>
                {
                    UNICODE_ESCAPE
                }
                [b' '..=b'[' | b']'..=u8::MAX, ..] => 1,
                // 沒有結束、控制字元，或不認得的跳脫。
                _ => return Err(self.error()),
            };
        }
        let raw = &self.text[start..self.at];
        self.at += 1;
        Ok(raw)
    }

    /// 解開 [`Self::raw_text`] 的跳脫；單獨的代理字元沒有對應的字元，算錯誤。
    fn unescape<'t>(&self, raw: &'t str) -> Result<Cow<'t, str>> {
        let mut parts = raw.split('\\');
        let head = parts.next().unwrap_or_default();
        if head.len() == raw.len() {
            return Ok(Cow::Borrowed(raw));
        }
        let mut units: Vec<u16> = head.encode_utf16().collect();
        while let Some(part) = parts.next() {
            let (unit, rest) = match part.as_bytes().first() {
                Some(b'u') => {
                    let (hex, rest) = part[1..].split_at(HEX_DIGITS);
                    (u16::from_str_radix(hex, 16).map_err(|_| self.error())?, rest)
                }
                Some(b'b') => (0x08, &part[1..]),
                Some(b'f') => (0x0C, &part[1..]),
                Some(b'n') => (u16::from(b'\n'), &part[1..]),
                Some(b'r') => (u16::from(b'\r'), &part[1..]),
                Some(b't') => (u16::from(b'\t'), &part[1..]),
                Some(byte) => (u16::from(*byte), &part[1..]),
                // `\\`：分隔字元本身，後面那一段是一般文字。
                None => (u16::from(b'\\'), parts.next().unwrap_or_default()),
            };
            units.push(unit);
            units.extend(rest.encode_utf16());
        }
        String::from_utf16(&units).map(Cow::Owned).map_err(|_| self.error())
    }
}

/// `\u` 後面的十六進位位數。
const HEX_DIGITS: usize = 4;
