//! Just enough JSON for the control port: one request object per line in,
//! one reply object per line out. No numbers beyond `f64`, no surrogate
//! pairs joined (an escaped one becomes U+FFFD); nesting is capped.

use std::fmt::Write;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

impl Value {
    /// A member of an object.
    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// The value as JSON text.
    pub(crate) fn to_json(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Num(n) => num(out, *n),
            Value::Str(s) => string(out, s),
            Value::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Value::Obj(members) => {
                out.push('{');
                for (i, (k, v)) in members.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    string(out, k);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

/// A number as JSON has them (no NaN or infinities: those are `null`).
fn num(out: &mut String, n: f64) {
    if !n.is_finite() {
        out.push_str("null");
    } else if n.fract() == 0.0 && n.abs() < 1e15 {
        let _ = write!(out, "{}", n as i64);
    } else {
        let _ = write!(out, "{n}");
    }
}

/// `s` as a JSON string: quotes, backslashes (Windows paths) and control
/// characters (log lines) escaped.
pub(crate) fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Shorthands for replies.
pub(crate) fn s(text: impl Into<String>) -> Value {
    Value::Str(text.into())
}
pub(crate) fn n(number: impl Into<f64>) -> Value {
    Value::Num(number.into())
}
pub(crate) fn obj(members: Vec<(&str, Value)>) -> Value {
    Value::Obj(members.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

/// How deep arrays and objects may nest.
const DEPTH: usize = 16;

/// Parses one JSON value, the whole of `text` (white space around it).
pub(crate) fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser { b: text.as_bytes(), at: 0 };
    p.space();
    let v = p.value(0)?;
    p.space();
    if p.at != p.b.len() {
        return Err(format!("unexpected text at byte {}", p.at));
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.b.get(self.at).is_some_and(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, word: &[u8]) -> bool {
        if self.b[self.at..].starts_with(word) {
            self.at += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > DEPTH {
            return Err("nested too deeply".into());
        }
        match self.b.get(self.at) {
            None => Err("unexpected end".into()),
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                self.space();
                if self.eat(b"}") {
                    return Ok(Value::Obj(members));
                }
                loop {
                    self.space();
                    let Value::Str(key) = self.string()? else { unreachable!() };
                    self.space();
                    if !self.eat(b":") {
                        return Err(format!("expected ':' at byte {}", self.at));
                    }
                    self.space();
                    let v = self.value(depth + 1)?;
                    members.push((key, v));
                    self.space();
                    if self.eat(b",") {
                        continue;
                    }
                    if self.eat(b"}") {
                        return Ok(Value::Obj(members));
                    }
                    return Err(format!("expected ',' or '}}' at byte {}", self.at));
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.eat(b"]") {
                    return Ok(Value::Arr(items));
                }
                loop {
                    self.space();
                    items.push(self.value(depth + 1)?);
                    self.space();
                    if self.eat(b",") {
                        continue;
                    }
                    if self.eat(b"]") {
                        return Ok(Value::Arr(items));
                    }
                    return Err(format!("expected ',' or ']' at byte {}", self.at));
                }
            }
            Some(b'"') => self.string(),
            Some(b't') if self.eat(b"true") => Ok(Value::Bool(true)),
            Some(b'f') if self.eat(b"false") => Ok(Value::Bool(false)),
            Some(b'n') if self.eat(b"null") => Ok(Value::Null),
            Some(c) if *c == b'-' || c.is_ascii_digit() => {
                let start = self.at;
                while self.b.get(self.at).is_some_and(|c| matches!(c, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
                    self.at += 1;
                }
                let text = std::str::from_utf8(&self.b[start..self.at]).map_err(|e| e.to_string())?;
                text.parse::<f64>().map(Value::Num).map_err(|_| format!("bad number {text:?}"))
            }
            Some(_) => Err(format!("unexpected character at byte {}", self.at)),
        }
    }

    fn string(&mut self) -> Result<Value, String> {
        if !self.eat(b"\"") {
            return Err(format!("expected a string at byte {}", self.at));
        }
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&c) = self.b.get(self.at) else {
                return Err("unterminated string".into());
            };
            self.at += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.b.get(self.at) else {
                        return Err("unterminated escape".into());
                    };
                    self.at += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hex = self.b.get(self.at..self.at + 4).ok_or("short \\u escape")?;
                            self.at += 4;
                            let code = std::str::from_utf8(hex)
                                .ok()
                                .and_then(|h| u32::from_str_radix(h, 16).ok())
                                .ok_or("bad \\u escape")?;
                            char::from_u32(code).unwrap_or('\u{fffd}')
                        }
                        _ => return Err(format!("bad escape at byte {}", self.at - 1)),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return Err("control character in a string".into()),
                c => out.push(c),
            }
        }
        String::from_utf8(out).map(Value::Str).map_err(|_| "string is not UTF-8".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse() {
        let v = parse(r#" {"id": 7, "cmd":"set_switch", "name":"late_wait_lists", "value":"32", "on": true, "keys":["Enter","A"], "x": null} "#)
            .unwrap();
        assert_eq!(v.get("id").and_then(Value::as_f64), Some(7.0));
        assert_eq!(v.get("cmd").and_then(Value::as_str), Some("set_switch"));
        assert_eq!(v.get("on"), Some(&Value::Bool(true)));
        assert_eq!(v.get("x"), Some(&Value::Null));
        assert_eq!(v.get("keys"), Some(&Value::Arr(vec![s("Enter"), s("A")])));
        assert_eq!(parse("-1.5e2").unwrap(), Value::Num(-150.0));
        assert_eq!(parse(r#""a\"b\\c\nd\u0041""#).unwrap(), s("a\"b\\c\ndA"));
        assert_eq!(parse("{}").unwrap(), Value::Obj(vec![]));
        assert_eq!(parse("[ ]").unwrap(), Value::Arr(vec![]));
    }

    #[test]
    fn bad_requests_are_refused() {
        for bad in ["", "{", "{\"a\" 1}", "{\"a\":1,}", "[1 2]", "tru", "\"open", "{\"a\":1} x", "01x", "\"tab\there\""] {
            assert!(parse(bad).is_err(), "{bad:?} parsed");
        }
        let deep = "[".repeat(40) + &"]".repeat(40);
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn replies_escape_paths_quotes_and_control_characters() {
        let v = obj(vec![
            ("path", s(r"C:\Users\PC\run\shot-1.png")),
            ("line", s("say \"hi\"\tthere\u{1b}[0m\r\n")),
            ("n", n(3)),
            ("f", n(19.75)),
            ("nan", n(f64::NAN)),
            ("ok", Value::Bool(true)),
        ]);
        let text = v.to_json();
        assert_eq!(
            text,
            r#"{"path":"C:\\Users\\PC\\run\\shot-1.png","line":"say \"hi\"\tthere\u001b[0m\r\n","n":3,"f":19.75,"nan":null,"ok":true}"#
        );
        // And back.
        let back = parse(&text).unwrap();
        assert_eq!(back.get("path").and_then(Value::as_str), Some(r"C:\Users\PC\run\shot-1.png"));
        assert_eq!(back.get("line").and_then(Value::as_str), Some("say \"hi\"\tthere\u{1b}[0m\r\n"));
    }
}
