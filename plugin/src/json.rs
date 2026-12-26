//! Reads the one JSON shape Traefik passes: a flat object of strings, booleans and lists of strings.
//!
//! Traefik keeps the module in memory once per route, so its size counts; a general JSON library
//! was most of it. Anything outside that shape (numbers, nested objects) is an error.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Bool(bool),
    Text(String),
    List(Vec<String>),
}

/// The fields of the object, in order. The error says what was expected and where.
pub fn object(text: &str) -> Result<Vec<(String, Value)>, String> {
    let mut r = Reader { text, at: 0 };
    let mut fields: Vec<(String, Value)> = Vec::new();
    r.expect(b'{', "{")?;
    if !r.accept(b'}') {
        loop {
            let name = r.string()?;
            if fields.iter().any(|(n, _)| *n == name) {
                return Err(["duplicate field ", &name].concat());
            }
            r.expect(b':', ":")?;
            fields.push((name, r.value()?));
            if r.accept(b'}') {
                break;
            }
            r.expect(b',', ", or }")?;
        }
    }
    match r.peek() {
        None => Ok(fields),
        Some(_) => Err(r.expected("the end")),
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn expected(&self, what: &str) -> String {
        ["expected ", what, " at byte ", &self.at.to_string()].concat()
    }

    fn byte(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// The next byte that is not white space.
    fn peek(&mut self) -> Option<u8> {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.byte() {
            self.at += 1;
        }
        self.byte()
    }

    fn accept(&mut self, b: u8) -> bool {
        let found = self.peek() == Some(b);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, b: u8, what: &str) -> Result<(), String> {
        if self.accept(b) {
            Ok(())
        } else {
            Err(self.expected(what))
        }
    }

    fn word(&mut self, word: &str, value: Value) -> Option<Value> {
        self.text.get(self.at..)?.starts_with(word).then(|| {
            self.at += word.len();
            value
        })
    }

    fn value(&mut self) -> Result<Value, String> {
        let value = match self.peek() {
            Some(b'"') => return self.string().map(Value::Text),
            Some(b'[') => return self.list().map(Value::List),
            Some(b't') => self.word("true", Value::Bool(true)),
            Some(b'f') => self.word("false", Value::Bool(false)),
            Some(b'n') => self.word("null", Value::Null),
            _ => None,
        };
        value.ok_or_else(|| self.expected("a string, a boolean or a list of strings"))
    }

    fn list(&mut self) -> Result<Vec<String>, String> {
        let mut items = Vec::new();
        self.expect(b'[', "[")?;
        if self.accept(b']') {
            return Ok(items);
        }
        loop {
            items.push(self.string()?);
            if self.accept(b']') {
                return Ok(items);
            }
            self.expect(b',', ", or ]")?;
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"', "a string")?;
        let mut out = String::new();
        loop {
            let start = self.at;
            while self
                .byte()
                .is_some_and(|b| b != b'"' && b != b'\\' && b >= 0x20)
            {
                self.at += 1;
            }
            // Both ends are at ASCII bytes or the end, so always at character borders.
            out.push_str(self.text.get(start..self.at).unwrap_or_default());
            match self.byte() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    out.push(self.escape()?);
                }
                _ => return Err(self.expected("the end of the string")),
            }
        }
    }

    fn escape(&mut self) -> Result<char, String> {
        let c = match self.byte() {
            Some(b @ (b'"' | b'\\' | b'/')) => char::from(b),
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                self.at += 1;
                return self.unicode();
            }
            _ => return Err(self.expected("an escape")),
        };
        self.at += 1;
        Ok(c)
    }

    fn unicode(&mut self) -> Result<char, String> {
        let first = self.hex4()?;
        let code = if (0xd800..0xdc00).contains(&first) {
            if self.word("\\u", Value::Null).is_none() {
                return Err(self.expected("the second half of a character"));
            }
            let second = self.hex4()?;
            if !(0xdc00..0xe000).contains(&second) {
                return Err(self.expected("the second half of a character"));
            }
            0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
        } else {
            first
        };
        char::from_u32(code).ok_or_else(|| self.expected("a character"))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut n = 0;
        for _ in 0..4 {
            let digit = self.byte().and_then(|b| char::from(b).to_digit(16));
            n = n * 16 + digit.ok_or_else(|| self.expected("four hex digits"))?;
            self.at += 1;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What serde_json says, reduced to the shape we accept; `None` = refused.
    fn reference(text: &str) -> Option<Vec<(String, Value)>> {
        let serde_json::Value::Object(map) = serde_json::from_str(text).ok()? else {
            return None;
        };
        map.into_iter()
            .map(|(k, v)| {
                let v = match v {
                    serde_json::Value::Null => Value::Null,
                    serde_json::Value::Bool(b) => Value::Bool(b),
                    serde_json::Value::String(s) => Value::Text(s),
                    serde_json::Value::Array(a) => Value::List(
                        a.into_iter()
                            .map(|i| i.as_str().map(String::from))
                            .collect::<Option<_>>()?,
                    ),
                    _ => return None,
                };
                Some((k, v))
            })
            .collect()
    }

    fn check(text: &str) {
        let ours = object(text).ok().map(|mut f| {
            f.sort_by(|a, b| a.0.cmp(&b.0));
            f
        });
        assert_eq!(ours, reference(text), "{text:?}");
    }

    const SAMPLES: &[&str] = &[
        r#"{}"#,
        r#" { "a" : "b" , "c" : [ "d" , "e" ] , "f" : true , "g" : false , "h" : null } "#,
        r#"{"a":[],"b":""}"#,
        r#"{"a":"\"\\\/\b\f\n\r\t\u0041\u00e9\u20ac\ud83d\ude00 é€😀"}"#,
        r#"{"a":"\u003c\u003e\u0026"}"#,
        r#"{"a":1}"#,
        r#"{"a":{"b":"c"}}"#,
        r#"{"a":["b",1]}"#,
        r#"{"a":"\ud83d"}"#,
        r#"{"a":"\ud83d\u0041"}"#,
        r#"{"a":"\udc00"}"#,
        r#"{"a":"\x"}"#,
        "{\"a\":\"line\nbreak\"}",
        r#"{"a":"b",}"#,
        r#"{"a":["b",]}"#,
        r#"{"a":truex}"#,
        r#"{"a":"b"} x"#,
        r#"["a"]"#,
        "",
        "{",
    ];

    #[test]
    fn agrees_with_serde_json() {
        SAMPLES.iter().for_each(|s| check(s));
    }

    #[test]
    fn agrees_on_every_cut_and_every_changed_byte() {
        for s in SAMPLES {
            for i in (0..s.len()).filter(|i| s.is_char_boundary(*i)) {
                check(&s[..i]);
                if s.is_char_boundary(i + 1) {
                    for c in [
                        "\"", "\\", "{", "}", "[", "]", ",", ":", "u", "0", " ", "\u{1}",
                    ] {
                        check(&[&s[..i], c, &s[i + 1..]].concat());
                    }
                }
            }
        }
    }

    #[test]
    fn refuses_a_field_given_twice() {
        assert!(object(r#"{"a":"1","a":"2"}"#).is_err());
    }
}
