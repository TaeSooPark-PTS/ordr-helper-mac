use std::collections::HashMap;

/// Minimal zero-crate JSON value. Integers that fit in `i64` are `Num`; any other number
/// (fractions, exponents, out-of-range integers) is `Float`.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Num(i64),
    Float(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(HashMap<String, JsonVal>),
}

pub fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Parses a complete JSON document. Returns `None` on any syntax error or trailing garbage.
pub fn parse_json(input: &str) -> Option<JsonVal> {
    parse_json_report(input).ok()
}

/// Parses a complete JSON document and, on failure, returns a human-readable error with the
/// line/column where parsing stopped (used to show `addon_rules.json` mistakes to the user).
pub fn parse_json_report(input: &str) -> Result<JsonVal, String> {
    // Tolerate a UTF-8 BOM that some editors prepend.
    let body = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut p = JsonParser {
        bytes: body.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let val = p.parse_val();
    match val {
        Some(v) => {
            p.skip_ws();
            if p.pos == p.bytes.len() {
                Ok(v)
            } else {
                Err(format!("{} 이후에 불필요한 내용이 있습니다", p.location()))
            }
        }
        None => Err(format!("{} 근처에서 JSON 문법 오류", p.location())),
    }
}

const MAX_DEPTH: usize = 64;

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn location(&self) -> String {
        let upto = &self.bytes[..self.pos.min(self.bytes.len())];
        let line = upto.iter().filter(|&&b| b == b'\n').count() + 1;
        let line_start = upto.iter().rposition(|&b| b == b'\n').map(|i| i + 1).unwrap_or(0);
        let col = String::from_utf8_lossy(&upto[line_start..]).chars().count() + 1;
        format!("{}행 {}열", line, col)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_val(&mut self) -> Option<JsonVal> {
        match self.peek()? {
            b'"' => self.parse_str().map(JsonVal::Str),
            b'[' => self.nested(|p| p.parse_arr().map(JsonVal::Arr)),
            b'{' => self.nested(|p| p.parse_obj().map(JsonVal::Obj)),
            b't' => self.literal(b"true", JsonVal::Bool(true)),
            b'f' => self.literal(b"false", JsonVal::Bool(false)),
            b'n' => self.literal(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => None,
        }
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn literal(&mut self, word: &[u8], val: JsonVal) -> Option<JsonVal> {
        if self.bytes[self.pos..].starts_with(word) {
            self.pos += word.len();
            Some(val)
        } else {
            None
        }
    }

    fn parse_hex4(&mut self) -> Option<u32> {
        let hex = self.bytes.get(self.pos..self.pos + 4)?;
        let s = std::str::from_utf8(hex).ok()?;
        if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.pos += 4;
        u32::from_str_radix(s, 16).ok()
    }

    fn parse_str(&mut self) -> Option<String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc_b = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc_b {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hi = self.parse_hex4()?;
                        if (0xD800..0xDC00).contains(&hi) {
                            // High surrogate: combine with a following \uDC00..\uDFFF if present.
                            if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                let save = self.pos;
                                self.pos += 2;
                                match self.parse_hex4() {
                                    Some(lo) if (0xDC00..0xE000).contains(&lo) => {
                                        let code = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                                    }
                                    _ => {
                                        self.pos = save;
                                        out.push('\u{fffd}');
                                    }
                                }
                            } else {
                                out.push('\u{fffd}');
                            }
                        } else {
                            out.push(char::from_u32(hi).unwrap_or('\u{fffd}'));
                        }
                    }
                    _ => return None,
                }
            } else {
                let start = self.pos;
                while self.pos < self.bytes.len() {
                    let b = self.bytes[self.pos];
                    if b == b'"' || b == b'\\' || b < 0x20 {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    return None;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
                out.push_str(s);
            }
        }
        None
    }

    fn eat_digits(&mut self) -> usize {
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        self.pos - start
    }

    fn parse_num(&mut self) -> Option<JsonVal> {
        self.skip_ws();
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        if self.eat_digits() == 0 {
            return None;
        }
        let mut is_int = true;
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            if self.eat_digits() == 0 {
                return None;
            }
            is_int = false;
        }
        if matches!(self.bytes.get(self.pos), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if self.eat_digits() == 0 {
                return None;
            }
            is_int = false;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        if is_int {
            if let Ok(n) = s.parse::<i64>() {
                return Some(JsonVal::Num(n));
            }
        }
        s.parse::<f64>().ok().map(JsonVal::Float)
    }

    fn parse_arr(&mut self) -> Option<Vec<JsonVal>> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'[') {
            return None;
        }
        self.pos += 1;
        let mut out = Vec::new();
        if self.peek()? == b']' {
            self.pos += 1;
            return Some(out);
        }
        loop {
            out.push(self.parse_val()?);
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(out);
                }
                _ => return None,
            }
        }
    }

    fn parse_obj(&mut self) -> Option<HashMap<String, JsonVal>> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'{') {
            return None;
        }
        self.pos += 1;
        let mut out = HashMap::new();
        if self.peek()? == b'}' {
            self.pos += 1;
            return Some(out);
        }
        loop {
            let key = self.parse_str()?;
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let val = self.parse_val()?;
            out.insert(key, val);
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(out);
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_ints_floats_and_bad_forms() {
        assert!(matches!(parse_json("42"), Some(JsonVal::Num(42))));
        assert!(matches!(parse_json("-7"), Some(JsonVal::Num(-7))));
        assert!(matches!(parse_json("1.5"), Some(JsonVal::Float(f)) if f == 1.5));
        assert!(matches!(parse_json("2e3"), Some(JsonVal::Float(f)) if f == 2000.0));
        assert!(matches!(parse_json("99999999999999999999"), Some(JsonVal::Float(_))));
        assert!(parse_json("-").is_none());
        assert!(parse_json("1.").is_none());
        assert!(parse_json("1e").is_none());
    }

    #[test]
    fn strings_escapes_and_surrogates() {
        let Some(JsonVal::Str(s)) = parse_json(r#""a\u00e9\ud83d\ude00\n""#) else {
            panic!("string parse failed");
        };
        assert_eq!(s, "aé😀\n");
        let Some(JsonVal::Str(lone)) = parse_json(r#""\ud83d!""#) else {
            panic!("lone surrogate parse failed");
        };
        assert_eq!(lone, "\u{fffd}!");
        assert!(parse_json(r#""\q""#).is_none());
        assert!(parse_json(r#""\u12""#).is_none());
        let Some(JsonVal::Str(ko)) = parse_json("\"레베카\"") else {
            panic!("utf8 parse failed");
        };
        assert_eq!(ko, "레베카");
    }

    #[test]
    fn trailing_garbage_trailing_comma_and_bom() {
        assert!(parse_json("{} x").is_none());
        assert!(parse_json("[1,]").is_none());
        assert!(parse_json("{\"a\":1,}").is_none());
        assert!(parse_json("\u{feff}{\"a\": [1, 2]}").is_some());
        assert!(parse_json(" [ ] ").is_some());
        let err = parse_json_report("{\n  \"a\": 1,\n  \"b\": }").unwrap_err();
        assert!(err.contains("3행"), "{}", err);
    }

    #[test]
    fn deep_nesting_is_rejected_not_overflowed() {
        let deep = "[".repeat(10_000) + &"]".repeat(10_000);
        assert!(parse_json(&deep).is_none());
    }
}
