//! Small regular expressions, to look for something in a log.
//!
//! What they know: `.` (not the end of a line), `\d`, `\w`, `\S`, `\n`, sets such as `[1-9]`
//! and `[\d.]`, groups with alternatives, `(...)` and, without keeping what was found,
//! `(?:...)`, and after each of these `*`, `+`, `?` or `{n}`, which take as much as they can. A
//! backslash takes the meaning from any sign. Anything else is an error, not a surprise.
//!
//! They work on bytes, so `.` is a part of a letter that is not ASCII.

use std::ops::Range;

use crate::{Failed, Result};

/// The bytes that fit one place.
#[derive(Clone, Copy)]
struct Set([bool; 256]);

impl Set {
    fn of(test: impl Fn(u8) -> bool) -> Set {
        let mut set = Set([false; 256]);
        for byte in 0..=255 {
            set.0[usize::from(byte)] = test(byte);
        }
        set
    }

    fn has(&self, byte: u8) -> bool {
        self.0[usize::from(byte)]
    }
}

enum Node {
    One(Box<Set>),
    /// Alternatives, and the number of the group if what it finds is kept.
    Group(Vec<Vec<Node>>, Option<usize>),
    /// At least and at most so many.
    Repeat(Box<Node>, usize, usize),
}

/// A pattern that was read and can be looked for.
pub struct Pattern {
    nodes: Vec<Node>,
    groups: usize,
}

/// What was found.
pub struct Found<'t> {
    text: &'t str,
    /// Where it is in the text.
    pub place: Range<usize>,
    groups: Vec<Option<Range<usize>>>,
}

impl<'t> Found<'t> {
    /// A group, counted from 1; empty if it was not needed.
    pub fn group(&self, number: usize) -> &'t str {
        let place = self.groups.get(number - 1).cloned().flatten();
        place.and_then(|place| self.text.get(place)).unwrap_or("")
    }

    /// All of it.
    pub fn all(&self) -> &'t str {
        self.text.get(self.place.clone()).unwrap_or("")
    }
}

type Groups = Vec<Option<Range<usize>>>;

impl Pattern {
    /// Read a pattern; an error if it has something that is not known here.
    pub fn new(pattern: &str) -> Result<Pattern> {
        let mut parser = Parser {
            rest: pattern.as_bytes(),
            groups: 0,
        };
        let nodes = parser.sequence().filter(|_| parser.rest.is_empty());
        let nodes = nodes.ok_or_else(|| Failed(format!("not understood: pattern {pattern}")))?;
        Ok(Pattern {
            nodes,
            groups: parser.groups,
        })
    }

    /// The first place from `from` on.
    pub fn find<'t>(&self, text: &'t str, from: usize) -> Option<Found<'t>> {
        (from..=text.len()).find_map(|start| {
            let mut groups = vec![None; self.groups];
            let mut end = 0;
            let found = matches(
                &self.nodes,
                text.as_bytes(),
                start,
                &mut groups,
                &mut |at, _| {
                    end = at;
                    true
                },
            );
            found.then_some(Found {
                text,
                place: start..end,
                groups,
            })
        })
    }

    /// All places that do not overlap.
    pub fn find_all<'t>(&self, text: &'t str) -> Vec<Found<'t>> {
        let (mut all, mut from) = (vec![], 0);
        while let Some(found) = self.find(text, from) {
            from = found.place.end.max(found.place.start + 1);
            all.push(found);
        }
        all
    }
}

/// Look for these in a text, one after the other; an error names the first one that is
/// missing.
pub fn check(text: &str, patterns: &[&str]) -> Result<()> {
    let mut from = 0;
    for pattern in patterns {
        let found = Pattern::new(pattern)?.find(text, from);
        from = found.ok_or_else(|| Failed(pattern.to_string()))?.place.end;
    }
    Ok(())
}

/// The first place in a text.
pub fn find<'t>(text: &'t str, pattern: &str) -> Result<Option<Found<'t>>> {
    Ok(Pattern::new(pattern)?.find(text, 0))
}

/// All places in a text.
pub fn find_all<'t>(text: &'t str, pattern: &str) -> Result<Vec<Found<'t>>> {
    Ok(Pattern::new(pattern)?.find_all(text))
}

/// A pattern for exactly this text.
pub fn escape(text: &str) -> String {
    let special = |c: char| c.is_ascii_punctuation();
    text.chars()
        .flat_map(|c| special(c).then_some('\\').into_iter().chain([c]))
        .collect()
}

/// Whether the nodes fit at a place and the rest, `next`, after them.
fn matches(
    nodes: &[Node],
    text: &[u8],
    at: usize,
    groups: &mut Groups,
    next: &mut dyn FnMut(usize, &mut Groups) -> bool,
) -> bool {
    let Some((node, rest)) = nodes.split_first() else {
        return next(at, groups);
    };
    match node {
        Node::One(set) => {
            text.get(at).is_some_and(|b| set.has(*b)) && matches(rest, text, at + 1, groups, next)
        }
        Node::Group(alternatives, number) => alternatives.iter().any(|nodes| {
            let before = groups.clone();
            let found = matches(nodes, text, at, groups, &mut |end, groups| {
                let old = number.map(|n| groups[n].replace(at..end));
                let found = matches(rest, text, end, groups, next);
                if let (false, Some(n), Some(old)) = (found, *number, old) {
                    groups[n] = old;
                }
                found
            });
            if !found {
                *groups = before;
            }
            found
        }),
        Node::Repeat(node, least, most) => match &**node {
            // Without a call for each byte, so that a long line is no problem.
            Node::One(set) => {
                let most = (text.len() - at).min(*most);
                let fit = text[at..at + most]
                    .iter()
                    .take_while(|b| set.has(**b))
                    .count();
                (*least..=fit)
                    .rev()
                    .any(|n| matches(rest, text, at + n, groups, next))
            }
            node => repeat(
                (node, *least, *most),
                text,
                at,
                groups,
                &mut |at, groups| matches(rest, text, at, groups, next),
            ),
        },
    }
}

fn repeat(
    (node, least, most): (&Node, usize, usize),
    text: &[u8],
    at: usize,
    groups: &mut Groups,
    next: &mut dyn FnMut(usize, &mut Groups) -> bool,
) -> bool {
    let nodes = std::slice::from_ref(node);
    // One more that takes nothing would go on forever.
    let more = most > 0
        && matches(nodes, text, at, groups, &mut |end, groups| {
            end > at
                && repeat(
                    (node, least.saturating_sub(1), most - 1),
                    text,
                    end,
                    groups,
                    next,
                )
        });
    more || least == 0 && next(at, groups)
}

struct Parser<'p> {
    rest: &'p [u8],
    groups: usize,
}

/// `None` is a pattern that is not understood.
impl Parser<'_> {
    fn next(&mut self) -> Option<u8> {
        let (first, rest) = self.rest.split_first()?;
        self.rest = rest;
        Some(*first)
    }

    fn take(&mut self, text: &[u8]) -> bool {
        let rest = self.rest.strip_prefix(text);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    /// Up to the end, a `|` or a `)`.
    fn sequence(&mut self) -> Option<Vec<Node>> {
        let mut nodes = vec![];
        while !matches!(self.rest.first(), None | Some(b'|' | b')')) {
            let node = self.node()?;
            let (least, most) = match self.rest.first() {
                Some(b'*') => (0, usize::MAX),
                Some(b'+') => (1, usize::MAX),
                Some(b'?') => (0, 1),
                Some(b'{') => {
                    let end = self.rest.iter().position(|b| *b == b'}')?;
                    let count = str::from_utf8(&self.rest[1..end]).ok()?.parse().ok()?;
                    self.rest = &self.rest[end..];
                    (count, count)
                }
                _ => {
                    nodes.push(node);
                    continue;
                }
            };
            self.next();
            // `a+?` and `a++` mean something else elsewhere.
            if matches!(self.rest.first(), Some(b'*' | b'+' | b'?' | b'{')) {
                return None;
            }
            nodes.push(Node::Repeat(Box::new(node), least, most));
        }
        Some(nodes)
    }

    fn node(&mut self) -> Option<Node> {
        let set = match self.next()? {
            b'(' => return self.group(),
            b'[' => self.set()?,
            b'\\' => self.escaped()?,
            b'.' => Set::of(|b| b != b'\n'),
            b'*' | b'+' | b'?' | b'{' | b'}' | b']' | b'^' | b'$' => return None,
            byte => Set::of(|b| b == byte),
        };
        Some(Node::One(Box::new(set)))
    }

    fn group(&mut self) -> Option<Node> {
        let number = (!self.take(b"?:")).then(|| {
            self.groups += 1;
            self.groups - 1
        });
        let mut alternatives = vec![self.sequence()?];
        while self.take(b"|") {
            alternatives.push(self.sequence()?);
        }
        self.take(b")").then_some(Node::Group(alternatives, number))
    }

    fn escaped(&mut self) -> Option<Set> {
        Some(match self.next()? {
            b'd' => Set::of(|b| b.is_ascii_digit()),
            b'w' => Set::of(|b| b.is_ascii_alphanumeric() || b == b'_'),
            b'S' => Set::of(|b| !b.is_ascii_whitespace()),
            b'n' => Set::of(|b| b == b'\n'),
            byte if byte.is_ascii_alphanumeric() => return None,
            byte => Set::of(|b| b == byte),
        })
    }

    fn set(&mut self) -> Option<Set> {
        let mut all = Set::of(|_| false);
        if matches!(self.rest.first(), Some(b'^' | b']')) {
            return None;
        }
        loop {
            let set = match self.next()? {
                b']' => return Some(all),
                b'\\' => self.escaped()?,
                first if self.rest.first() == Some(&b'-') && self.rest.get(1) != Some(&b']') => {
                    self.next();
                    let last = self.next()?;
                    Set::of(|b| (first..=last).contains(&b))
                }
                byte => Set::of(|b| b == byte),
            };
            all = Set::of(|b| all.has(b) || set.has(b));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str, pattern: &str) -> Option<String> {
        find(text, pattern).unwrap().map(|f| f.all().to_string())
    }

    #[test]
    fn single_places() {
        assert_eq!(all("abc\n", "b.").unwrap(), "bc");
        assert_eq!(all("abc\n", "c."), None);
        assert_eq!(all("abc\nd", r"c\nd").unwrap(), "c\nd");
        assert_eq!(all("a.b", r"\.").unwrap(), ".");
        assert_eq!(all("-- 5", r"\d").unwrap(), "5");
        assert_eq!(all("-- _x", r"\w\w").unwrap(), "_x");
        assert_eq!(all(" \n\tab ", r"\S+").unwrap(), "ab");
        assert_eq!(all("x-]9", r"[0-9\]]+").unwrap(), "]9");
        assert_eq!(all("v 1.25 MB", r"[\d.]+").unwrap(), "1.25");
        assert_eq!(all("a-b", "[a-]+").unwrap(), "a-");
        assert_eq!(all("żółw", "ż.*w").unwrap(), "żółw");
        assert_eq!(all("", "").unwrap(), "");
    }

    #[test]
    fn repeated() {
        assert_eq!(all("aaa", "a{2}").unwrap(), "aa");
        assert_eq!(all("a", "a{2}"), None);
        assert_eq!(all("ab ab ab", "(?:ab ?)+").unwrap(), "ab ab ab");
        assert_eq!(all("ab ab ab", "(?:ab ?){2}").unwrap(), "ab ab ");
        assert_eq!(all("x", "(?:a*)*x").unwrap(), "x");
        // Takes less if the rest needs it.
        assert_eq!(all("a) b) c", r".*\) ").unwrap(), "a) b) ");
        assert_eq!(all("1000", r"[1-9]\d*0").unwrap(), "1000");
        assert_eq!(all("0 us, 20 us", r"[1-9]\d* us").unwrap(), "20 us");
    }

    #[test]
    fn groups_and_alternatives() {
        let found = find(
            "read of 0x12: b",
            "(?:read of|write to) (0x[0-9a-f]+): (a|b)",
        )
        .unwrap()
        .unwrap();
        assert_eq!((found.group(1), found.group(2)), ("0x12", "b"));
        assert_eq!(found.place, 0..15);
        // The last turn counts, and nothing stays of a way that did not lead anywhere.
        let found = find("a1a2b", r"(a\d)+b").unwrap().unwrap();
        assert_eq!(found.group(1), "a2");
        let found = find("ac", "(?:(a)b|(a)c)").unwrap().unwrap();
        assert_eq!((found.group(1), found.group(2)), ("", "a"));
        let words = find_all("k=1 k=22, k=", r"k=(\d+)").unwrap();
        assert_eq!(
            words.iter().map(|f| f.group(1)).collect::<Vec<_>>(),
            ["1", "22"]
        );
    }

    #[test]
    fn one_after_the_other() {
        assert_eq!(check("one two three", &["one", r"t\w+", "three"]), Ok(()));
        assert_eq!(
            check("one two three", &["two", "one"]),
            Err(Failed("one".into()))
        );
        assert_eq!(check("one", &["one", "one"]), Err(Failed("one".into())));
    }

    #[test]
    fn escaped_text() {
        let text = r"a.b*c[d]{e}(f)|\d $^?+ żółw 🔑";
        assert_eq!(all(text, &escape(text)).unwrap(), text);
        assert_eq!(all("axb", &escape("a.b")), None);
    }

    #[test]
    fn what_is_not_understood() {
        for pattern in [
            "(a", "a)", "[a", "[^a]", "a**", "a+?", "a{x}", "a{2", "*", r"\b", r"\", "^a", "a$",
            "(?!a)", "a{1,2}",
        ] {
            assert!(Pattern::new(pattern).is_err(), "{pattern}");
        }
    }
}
