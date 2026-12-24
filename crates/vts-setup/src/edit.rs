//! Changes single settings in the text of `terminal.toml`. All other lines stay as they
//! are, also comments and what the terminal does not understand.

use alloc::format;
use alloc::string::String;

use vts_core::settings::{Place, find};

/// Put a setting into the text, with its value as it is written in the file (see [`quoted`]
/// and [`list`]). A line that is there keeps its comment.
pub fn set(text: &mut String, section: &str, key: &str, value: &str) {
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let line = format!("{key} = {value}{end}");
    match find(text, section, key) {
        Place::Here { value: old, .. } => text.replace_range(old, value),
        Place::Section(at) => {
            // The last line of a file may have no end.
            let open = !text.split_at(at).0.ends_with('\n');
            let before = if open { end } else { "" };
            text.insert_str(at, &format!("{before}{line}"));
        }
        Place::Nowhere => {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push_str(end);
            }
            // An empty line between sections.
            if !text.is_empty() {
                text.push_str(end);
            }
            text.push_str(&format!("[{section}]{end}{line}"));
        }
    }
}

/// Take a setting out of the text, so that its default applies. All lines for it go, or the
/// second one would count.
pub fn unset(text: &mut String, section: &str, key: &str) {
    while let Place::Here { line, .. } = find(text, section, key) {
        text.replace_range(line, "");
    }
}

/// A string for the file. `None` if there is no way to write it: strings have no escapes.
pub fn quoted(text: &str) -> Option<String> {
    if text.contains(char::is_control) {
        None
    } else if !text.contains(['"', '\\']) {
        Some(format!("\"{text}\""))
    } else if !text.contains('\'') {
        Some(format!("'{text}'"))
    } else {
        None
    }
}

/// A list of strings for the file.
pub fn list<'a>(items: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut out = String::from("[");
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&quoted(item)?);
    }
    out.push(']');
    Some(out)
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec::Vec;

    use vts_core::settings::{Settings, parse};

    use super::*;

    fn with(text: &str, section: &str, key: &str, value: &str) -> String {
        let mut text = text.to_string();
        set(&mut text, section, key, value);
        text
    }

    fn without(text: &str, section: &str, key: &str) -> String {
        let mut text = text.to_string();
        unset(&mut text, section, key);
        text
    }

    #[test]
    fn a_line_keeps_its_comment() {
        assert_eq!(
            with(
                "# mine\n[host]\n  port=22# ssh\nuser = 'a'\n",
                "host",
                "port",
                "2222"
            ),
            "# mine\n[host]\n  port=2222# ssh\nuser = 'a'\n"
        );
        assert_eq!(
            with("[host]\nport =\n", "host", "port", "5"),
            "[host]\nport =5\n"
        );
        // Without a value there is no comment to keep apart.
        assert_eq!(
            with("[host]\nport = x # y\n", "host", "port", "5"),
            "[host]\nport = 5\n"
        );
    }

    #[test]
    fn a_new_line_goes_to_the_end_of_its_section() {
        let text = "[host]\nname = \"a\"\n# more\n\n[terminal]\nfont = \"auto\"";
        assert_eq!(
            with(text, "host", "port", "5"),
            "[host]\nname = \"a\"\n# more\nport = 5\n\n[terminal]\nfont = \"auto\""
        );
        assert_eq!(
            with(text, "terminal", "rotation", "0"),
            "[host]\nname = \"a\"\n# more\n\n[terminal]\nfont = \"auto\"\nrotation = 0\n"
        );
    }

    #[test]
    fn a_new_section_goes_to_the_end() {
        assert_eq!(with("", "host", "port", "5"), "[host]\nport = 5\n");
        assert_eq!(
            with("# x", "host", "port", "5"),
            "# x\n\n[host]\nport = 5\n"
        );
        assert_eq!(
            with("[a]\r\nb = 1\r\n", "host", "port", "5"),
            "[a]\r\nb = 1\r\n\r\n[host]\r\nport = 5\r\n"
        );
    }

    #[test]
    fn taking_a_setting_out() {
        let text =
            "[network]\naddress = \"192.0.2.1/24\" # x\nipv6 = true\naddress = \"192.0.2.2/24\"";
        assert_eq!(
            without(text, "network", "address"),
            "[network]\nipv6 = true\n"
        );
        assert_eq!(without(text, "network", "dns"), text);
        assert_eq!(without(text, "host", "address"), text);
    }

    #[test]
    fn strings_in_quotes() {
        assert_eq!(quoted("a b").as_deref(), Some("\"a b\""));
        assert_eq!(quoted("D\\u").as_deref(), Some("'D\\u'"));
        assert_eq!(quoted("say \"x\"").as_deref(), Some("'say \"x\"'"));
        assert_eq!(quoted("it's").as_deref(), Some("\"it's\""));
        for bad in ["it's \"x\"", "'\\", "a\nb", "\x1b", "\u{9b}"] {
            assert_eq!(quoted(bad), None, "{bad:?}");
        }
        assert_eq!(list(["us", "pl"]).as_deref(), Some("[\"us\", \"pl\"]"));
        assert_eq!(list([]).as_deref(), Some("[]"));
        assert_eq!(list(["\n"]), None);
    }

    /// In any file, also a broken one, the change is what the terminal reads
    /// afterwards, and nothing else changes.
    #[test]
    fn any_file_can_be_changed() {
        let example = include_str!("../../../boot/terminal.example.toml").replace('#', "");
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = move |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 16) as usize % below
        };
        for _ in 0..20_000 {
            let mut chars: Vec<char> = example.chars().collect();
            for _ in 0..random(8) {
                if chars.is_empty() {
                    break;
                }
                let at = random(chars.len());
                match random(4) {
                    0 => chars[at] = ['[', ']', '=', '"', '#', '\\', '\n', '\r', 'ż'][random(9)],
                    1 => drop(chars.remove(at)),
                    2 => chars.truncate(at + 1),
                    // A piece twice.
                    _ => {
                        let piece = chars[at..(at + 60).min(chars.len())].to_vec();
                        chars.splice(at..at, piece);
                    }
                }
            }
            let text: String = chars.iter().collect();
            let before = parse(text.as_bytes()).0;

            let changed = with(&text, "host", "port", "4242");
            let want = Settings {
                host: vts_core::settings::Host {
                    port: 4242,
                    ..before.host
                },
                ..before.clone()
            };
            assert_eq!(parse(changed.as_bytes()).0, want, "{text}");

            let changed = without(&text, "network", "address");
            let mut want = before.clone();
            want.network.address = None;
            assert_eq!(parse(changed.as_bytes()).0, want, "{text}");
        }
    }
}
