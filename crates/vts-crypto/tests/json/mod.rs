//! Just enough JSON to read the test vectors in this repository. Panics on
//! anything unexpected.

use std::collections::HashMap;

#[derive(Debug)]
pub(crate) enum Value {
    Object(HashMap<String, Value>),
    List(Vec<Value>),
    /// Strings, and numbers and words as they are written.
    Text(String),
}

impl Value {
    pub(crate) fn get(&self, key: &str) -> &Value {
        match self {
            Value::Object(o) => o.get(key).unwrap_or_else(|| panic!("no {key}")),
            _ => panic!("not an object"),
        }
    }

    pub(crate) fn list(&self) -> &[Value] {
        match self {
            Value::List(l) => l,
            _ => panic!("not a list"),
        }
    }

    pub(crate) fn text(&self) -> &str {
        match self {
            Value::Text(s) => s,
            _ => panic!("not a string or number"),
        }
    }

    pub(crate) fn hex(&self) -> Vec<u8> {
        let s = self.text();
        assert!(s.len() % 2 == 0);
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex digits"))
            .collect()
    }
}

pub(crate) fn parse(text: &str) -> Value {
    let mut p = Parser(text);
    let v = p.value();
    p.space();
    assert!(p.0.is_empty(), "something after the end");
    v
}

struct Parser<'a>(&'a str);

impl Parser<'_> {
    fn space(&mut self) {
        self.0 = self.0.trim_start();
    }

    /// Skip `c` if it is next.
    fn eat(&mut self, c: char) -> bool {
        self.space();
        let rest = self.0.strip_prefix(c);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    fn value(&mut self) -> Value {
        if self.eat('{') {
            let mut o = HashMap::new();
            while !self.eat('}') {
                assert!(o.is_empty() || self.eat(','));
                assert!(self.eat('"'));
                let key = self.string();
                assert!(self.eat(':'));
                let value = self.value();
                assert!(o.insert(key, value).is_none(), "a key twice");
            }
            Value::Object(o)
        } else if self.eat('[') {
            let mut l = Vec::new();
            while !self.eat(']') {
                assert!(l.is_empty() || self.eat(','));
                l.push(self.value());
            }
            Value::List(l)
        } else if self.eat('"') {
            Value::Text(self.string())
        } else {
            let end = self
                .0
                .find(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c))
                .unwrap_or(self.0.len());
            assert!(end > 0, "not a value");
            let (word, rest) = self.0.split_at(end);
            self.0 = rest;
            Value::Text(word.into())
        }
    }

    /// The rest of a string after its opening quote. Escaped characters are
    /// kept as they are written: no value we use has any.
    fn string(&mut self) -> String {
        let mut escaped = false;
        let end = self
            .0
            .find(|c| {
                let end = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                end
            })
            .expect("a closing quote");
        let s = self.0[..end].to_string();
        self.0 = &self.0[end + 1..];
        s
    }
}
