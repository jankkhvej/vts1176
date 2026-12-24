//! Values of JSON and TOML files, and readers for both.
//!
//! The JSON is what Cargo prints. Of TOML there is what manifests, lock files and our own files
//! use; dates, numbers with a point and other bases are errors, not surprises.

use std::collections::BTreeMap;
use std::iter::Peekable;
use std::str::Chars;

use crate::{Failed, Result};

/// A value in a JSON or TOML file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// Nothing. TOML does not have it.
    Null,
    /// True or false.
    Bool(bool),
    /// As it is written.
    Number(String),
    /// A text, without its quotes and escapes.
    Text(String),
    /// Values in their order.
    List(Vec<Value>),
    /// Values with names.
    Table(Table),
}

/// The entries of a table.
pub type Table = BTreeMap<String, Value>;

impl Value {
    /// An entry of a table; `Null` if there is none.
    pub fn get(&self, key: &str) -> &Value {
        let entry = match self {
            Value::Table(table) => table.get(key),
            _ => None,
        };
        entry.unwrap_or(&Value::Null)
    }

    /// The text; `None` if it is something else.
    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The entries of a list; none if it is something else.
    pub fn list(&self) -> &[Value] {
        match self {
            Value::List(list) => list,
            _ => &[],
        }
    }

    /// The text of an entry that must be there.
    pub fn need(&self, key: &str) -> Result<&str> {
        let text = self.get(key).text();
        text.ok_or_else(|| Failed(format!("no text for `{key}`")))
    }

    /// As JSON without spaces.
    pub fn to_json(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(value) => value.to_string(),
            Value::Number(number) => number.clone(),
            Value::Text(text) => quoted(text),
            Value::List(list) => {
                let list: Vec<_> = list.iter().map(Value::to_json).collect();
                format!("[{}]", list.join(","))
            }
            Value::Table(table) => {
                let entry = |(key, value): (&String, &Value)| {
                    format!("{}:{}", quoted(key), value.to_json())
                };
                let entries: Vec<_> = table.iter().map(entry).collect();
                format!("{{{}}}", entries.join(","))
            }
        }
    }
}

fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_ascii_control() => out += &format!("\\u{:04x}", u32::from(c)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Read a JSON file.
pub fn json(text: &str) -> Result<Value> {
    let mut reader = Reader::new(text, false);
    let value = reader.json(0);
    reader.space("\n\r\t ");
    match value {
        Some(value) if reader.rest.peek().is_none() => Ok(value),
        _ => Err(reader.failed("JSON")),
    }
}

/// Read a TOML file.
pub fn toml(text: &str) -> Result<Table> {
    let text = text.replace("\r\n", "\n");
    let mut reader = Reader::new(&text, true);
    let table = reader.toml();
    table.ok_or_else(|| reader.failed("TOML"))
}

/// How deep lists and tables may lie in each other.
const DEEP: usize = 100;

/// `None` from its functions is something that they do not understand.
struct Reader<'t> {
    rest: Peekable<Chars<'t>>,
    line: usize,
    toml: bool,
}

impl Reader<'_> {
    fn new(text: &str, toml: bool) -> Reader<'_> {
        Reader {
            rest: text.chars().peekable(),
            line: 1,
            toml,
        }
    }

    fn failed(&self, what: &str) -> Failed {
        Failed(format!("line {}: {what} that is not understood", self.line))
    }

    fn next(&mut self) -> Option<char> {
        let c = self.rest.next()?;
        self.line += usize::from(c == '\n');
        Some(c)
    }

    fn take(&mut self, wanted: char) -> bool {
        let there = self.rest.peek() == Some(&wanted);
        if there {
            self.next();
        }
        there
    }

    fn expect(&mut self, text: &str) -> Option<()> {
        text.chars().all(|c| self.take(c)).then_some(())
    }

    fn space(&mut self, which: &str) {
        while self.rest.peek().is_some_and(|c| which.contains(*c)) {
            self.next();
        }
    }

    /// Letters, digits and the signs in `more`; at least one.
    fn word(&mut self, more: &str) -> Option<String> {
        let mut word = String::new();
        while let Some(c) = self.rest.peek().copied()
            && (c.is_ascii_alphanumeric() || more.contains(c))
        {
            word.push(c);
            self.next();
        }
        (!word.is_empty()).then_some(word)
    }

    fn json(&mut self, depth: usize) -> Option<Value> {
        const SPACE: &str = "\n\r\t ";
        self.space(SPACE);
        if depth > DEEP {
            return None;
        }
        match self.rest.peek()? {
            '"' => {
                self.next();
                self.string('"', false).map(Value::Text)
            }
            '[' => {
                self.next();
                let mut list = vec![];
                self.space(SPACE);
                if self.take(']') {
                    return Some(Value::List(list));
                }
                loop {
                    list.push(self.json(depth + 1)?);
                    self.space(SPACE);
                    match self.next()? {
                        ',' => {}
                        ']' => return Some(Value::List(list)),
                        _ => return None,
                    }
                }
            }
            '{' => {
                self.next();
                let mut table = Table::new();
                self.space(SPACE);
                if self.take('}') {
                    return Some(Value::Table(table));
                }
                loop {
                    self.space(SPACE);
                    self.expect("\"")?;
                    let key = self.string('"', false)?;
                    self.space(SPACE);
                    self.expect(":")?;
                    if table.insert(key, self.json(depth + 1)?).is_some() {
                        return None;
                    }
                    self.space(SPACE);
                    match self.next()? {
                        ',' => {}
                        '}' => return Some(Value::Table(table)),
                        _ => return None,
                    }
                }
            }
            _ => match self.word("+-.")?.as_str() {
                "null" => Some(Value::Null),
                word => plain(word, true),
            },
        }
    }

    /// The rest of a string with escapes, after its first quote. `long` is one of TOML that
    /// ends with three of them.
    fn string(&mut self, quote: char, long: bool) -> Option<String> {
        let mut text = String::new();
        loop {
            match self.next()? {
                c if c == quote => {
                    if !long {
                        return Some(text);
                    }
                    if self.take(quote) {
                        if self.take(quote) {
                            return Some(text);
                        }
                        text.push(quote);
                    }
                    text.push(quote);
                }
                '\\' if quote == '"' => match self.next()? {
                    'n' => text.push('\n'),
                    't' => text.push('\t'),
                    'r' => text.push('\r'),
                    'b' => text.push('\u{8}'),
                    'f' => text.push('\u{c}'),
                    c @ ('"' | '\\') => text.push(c),
                    '/' if !self.toml => text.push('/'),
                    'u' => text.push(self.unicode()?),
                    // The end of the line and the space in front of the next text.
                    '\n' if long => self.space("\n\t "),
                    _ => return None,
                },
                '\n' if long => text.push('\n'),
                // The rules forbid control characters, but TOML has the tab.
                '\t' if self.toml => text.push('\t'),
                c if c.is_ascii_control() && (self.toml || c != '\u{7f}') => return None,
                c => text.push(c),
            }
        }
    }

    /// Four hexadecimal digits.
    fn unit(&mut self) -> Option<u32> {
        (0..4).try_fold(0, |unit, _| Some(unit << 4 | self.next()?.to_digit(16)?))
    }

    fn unicode(&mut self) -> Option<char> {
        let first = self.unit()?;
        if !(0xd800..0xdc00).contains(&first) {
            return char::from_u32(first);
        }
        // Two halves of a character.
        self.expect("\\u")?;
        let low = self.unit()?.checked_sub(0xdc00)?;
        if low >= 0x400 {
            return None;
        }
        char::from_u32(0x10000 + ((first - 0xd800) << 10) + low)
    }

    fn toml(&mut self) -> Option<Table> {
        let mut root = Table::new();
        // Headers that were there: a second one is an error.
        let mut seen = std::collections::BTreeSet::new();
        let mut path = vec![];
        loop {
            self.blank();
            let Some(c) = self.rest.peek() else {
                return Some(root);
            };
            if *c == '[' {
                self.next();
                let many = self.take('[');
                path = self.keys()?;
                self.expect(if many { "]]" } else { "]" })?;
                if many {
                    let (last, before) = path.split_last()?;
                    let table = inner(&mut root, before)?;
                    let list = table.entry(last.clone());
                    match list.or_insert_with(|| Value::List(vec![])) {
                        Value::List(list) => list.push(Value::Table(Table::new())),
                        _ => return None,
                    }
                    // Tables below it may come again.
                    seen.retain(|other: &Vec<String>| !other.starts_with(&path));
                } else {
                    inner(&mut root, &path)?;
                    if !seen.insert(path.clone()) {
                        return None;
                    }
                }
            } else {
                let table = inner(&mut root, &path)?;
                self.entry(table, 0)?;
            }
            // Nothing else on this line.
            self.space("\t ");
            if !matches!(self.rest.peek(), None | Some('\n' | '#')) {
                return None;
            }
        }
    }

    /// Pass over space, ends of lines and comments.
    fn blank(&mut self) {
        loop {
            self.space("\n\t ");
            if self.rest.peek() != Some(&'#') {
                return;
            }
            while self
                .rest
                .peek()
                .is_some_and(|c| *c == '\t' || !c.is_ascii_control())
            {
                self.next();
            }
        }
    }

    /// `a.b."c d"`
    fn keys(&mut self) -> Option<Vec<String>> {
        let mut keys = vec![];
        loop {
            self.space("\t ");
            keys.push(match self.rest.peek()? {
                '"' | '\'' => {
                    let quote = self.next()?;
                    self.string(quote, false)?
                }
                _ => self.word("-_")?,
            });
            self.space("\t ");
            if !self.take('.') {
                return Some(keys);
            }
        }
    }

    /// `key = value`
    fn entry(&mut self, table: &mut Table, depth: usize) -> Option<()> {
        let keys = self.keys()?;
        self.expect("=")?;
        let value = self.toml_value(depth)?;
        let (last, before) = keys.split_last()?;
        let table = inner(table, before)?;
        table.insert(last.clone(), value).is_none().then_some(())
    }

    fn toml_value(&mut self, depth: usize) -> Option<Value> {
        self.space("\t ");
        if depth > DEEP {
            return None;
        }
        match self.rest.peek()? {
            '"' | '\'' => {
                let quote = self.next()?;
                if !self.take(quote) {
                    return self.string(quote, false).map(Value::Text);
                }
                if !self.take(quote) {
                    return Some(Value::Text(String::new()));
                }
                // The end of the first line does not count.
                self.take('\n');
                self.string(quote, true).map(Value::Text)
            }
            '[' => {
                self.next();
                let mut list = vec![];
                loop {
                    self.blank();
                    if self.take(']') {
                        return Some(Value::List(list));
                    }
                    list.push(self.toml_value(depth + 1)?);
                    self.blank();
                    if !self.take(',') {
                        self.expect("]")?;
                        return Some(Value::List(list));
                    }
                }
            }
            '{' => {
                self.next();
                let mut table = Table::new();
                self.space("\t ");
                if self.take('}') {
                    return Some(Value::Table(table));
                }
                loop {
                    self.entry(&mut table, depth + 1)?;
                    self.space("\t ");
                    match self.next()? {
                        ',' => {}
                        '}' => return Some(Value::Table(table)),
                        _ => return None,
                    }
                }
            }
            _ => plain(&self.word("+-_.:")?, false),
        }
    }
}

/// `true`, `false` or a number; with a point or an exponent only if `any`.
fn plain(word: &str, any: bool) -> Option<Value> {
    let digits = word.strip_prefix('-').unwrap_or(word);
    let whole = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    match word {
        "true" => Some(Value::Bool(true)),
        "false" => Some(Value::Bool(false)),
        _ if whole
            || any
                && digits.starts_with(|c: char| c.is_ascii_digit())
                && word.parse::<f64>().is_ok() =>
        {
            Some(Value::Number(word.into()))
        }
        _ => None,
    }
}

/// The table at a path, made if it is not there; of a list the last one.
fn inner<'t>(table: &'t mut Table, path: &[String]) -> Option<&'t mut Table> {
    path.iter().try_fold(table, |table, key| {
        let entry = table.entry(key.clone());
        match entry.or_insert_with(|| Value::Table(Table::new())) {
            Value::Table(table) => Some(table),
            Value::List(list) => match list.last_mut()? {
                Value::Table(table) => Some(table),
                _ => None,
            },
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> Value {
        Value::Table(toml(text).unwrap())
    }

    #[test]
    fn json_values() {
        let value = json(
            r#" {"a":[1,-2.5e3,true,null,[]],"b":{"c":"\"\\\/\n\u017c\ud83d\udd11"},"d":{}} "#,
        )
        .unwrap();
        let list = value.get("a").list();
        assert_eq!(list[1], Value::Number("-2.5e3".into()));
        assert_eq!(
            list[2..],
            [Value::Bool(true), Value::Null, Value::List(vec![])]
        );
        assert_eq!(value.get("b").need("c"), Ok("\"\\/\nż🔑"));
        assert_eq!(value.get("x").get("y"), &Value::Null);
        let text = r#"{"a":[1,true,null,"\"\\ż\u000a"],"b":{},"c":[]}"#;
        assert_eq!(json(text).unwrap().to_json(), text);
        assert!(value.need("a").is_err());
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "{a:1}",
            "[1 2]",
            "1 2",
            "\"a",
            "\"a\nb\"",
            "tru",
            "+1",
            "{\"a\":1,\"a\":2}",
            r#""\ud83d""#,
            r#""\x""#,
            "nan",
        ] {
            assert!(json(bad).is_err(), "{bad}");
        }
        // Control characters in a string, one of them not written out.
        assert!(json("\"\t\"").is_err() && json("\"\\t\"").is_ok());
        assert!(json(&"[".repeat(100_000)).is_err());
    }

    #[test]
    fn toml_values() {
        let value = table(
            r##"# a
top = 1 # one
"a key".'b' = 'c:\d'
[one.two] # t
list = [ "x", # y
  'z', ]
in = { a = 1, b.c = "#", d = {} }
[[many]]
n = -1
[many.below]
yes = true
[[many]]
text = """
first \
    second "quoted" ""two""
x"""
raw = '''\n'''
none = ""
[many.below]
"##,
        );
        assert_eq!(value.get("top"), &Value::Number("1".into()));
        assert_eq!(value.get("a key").need("b"), Ok("c:\\d"));
        let two = value.get("one").get("two");
        assert_eq!(
            two.get("list").list(),
            [Value::Text("x".into()), Value::Text("z".into())]
        );
        assert_eq!(two.get("in").get("b").need("c"), Ok("#"));
        let many = value.get("many").list();
        assert_eq!(many.len(), 2);
        assert_eq!(many[0].get("below").get("yes"), &Value::Bool(true));
        assert_eq!(
            many[1].need("text"),
            Ok("first second \"quoted\" \"\"two\"\"\nx")
        );
        assert_eq!(
            (many[1].need("raw"), many[1].need("none")),
            (Ok("\\n"), Ok(""))
        );
    }

    #[test]
    fn what_is_not_toml() {
        for bad in [
            "a",
            "a =",
            "a = b",
            "a = 1 b = 2",
            "a = 1\na = 2",
            "[a]\n[a]",
            "[a",
            "a = [1",
            "a = \"x",
            "a = \"\"\"x",
            "a = 1979-05-27",
            "a = 0x1",
            "a = 1.5",
            "= 1",
            "a = 1\na.b = 2",
            "a = 1\n[a]",
            "a = 1\n[[a]]",
            "a = {b = 1",
            "[]",
            "a = \"\\x\"",
        ] {
            assert!(toml(bad).is_err(), "{bad}");
        }
        for bad in [
            "a = \"\r\"",
            "# \r",
            "a = 1\r",
            "a = '\u{7f}'",
            "a = \"\\/\"",
        ] {
            assert!(toml(bad).is_err(), "{bad:?}");
        }
        assert!(toml("# \t\r\na = \"\t\"\r\n").is_ok());
        assert_eq!(
            toml("a = 1\n\nb = ?").unwrap_err().0,
            "line 3: TOML that is not understood"
        );
    }
}
