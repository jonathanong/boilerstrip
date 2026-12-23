//! Backslash-escapes plain text, so that Markdown renders it as the same text.

/// What the current line holds before the text that is being added.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LineStart {
    /// Nothing yet: the text may begin with a list, heading or quote marker.
    Empty,
    /// Only a number: `.` or `)` would turn it into a list marker.
    Number,
    /// Other content: only inline syntax matters.
    Other,
}

impl LineStart {
    /// Reads only the end of the buffer: a longer number is not a list marker.
    pub(super) fn of(buf: &str) -> Self {
        const LONGEST_NUMBER: usize = 9;
        let mut line = buf.chars().rev().take_while(|ch| *ch != '\n');
        let is_number = |ch: char| ch.is_ascii_digit();
        let Some(last) = line.next() else {
            return Self::Empty;
        };
        let mut rest = line.take(LONGEST_NUMBER);
        if last == ' ' && rest.all(|ch| ch == ' ') {
            Self::Empty
        } else if is_number(last) && rest.all(|ch| is_number(ch) || ch == ' ') {
            Self::Number
        } else {
            Self::Other
        }
    }
}

pub(super) fn escape_text(text: &str, line_start: LineStart, in_link: bool) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let marker = block_marker(text, line_start);
    let mut previous = None;
    let mut next_url = 0;
    for (i, ch) in text.char_indices() {
        if i < next_url {
            continue;
        }
        let rest = &text[i..];
        // Links cannot be nested, and nothing in link text becomes a link by itself.
        if !in_link && !previous.is_some_and(|ch: char| ch.is_ascii_alphabetic()) {
            let url = bare_url(rest);
            if !url.is_empty() {
                push_url(&mut out, url);
                previous = url.chars().next_back();
                next_url = i + url.len();
                continue;
            }
        }
        let next = rest[ch.len_utf8()..].chars().next();
        let escape = match ch {
            '\\' | '`' | '*' | '~' | '[' | ']' | '<' => true,
            '_' => {
                // Inside a word an underscore is always literal.
                !(previous.is_some_and(char::is_alphanumeric)
                    && next.is_some_and(char::is_alphanumeric))
            }
            '&' => is_entity(rest),
            // A link after this would become an image.
            '!' => next.is_none() || (!in_link && !bare_url(&rest[1..]).is_empty()),
            _ => marker == Some(i),
        };
        if escape {
            out.push('\\');
        }
        out.push(ch);
        previous = Some(ch);
    }
    out
}

/// Writes a URL as an explicit link. Renderers find bare URLs by different rules, and a backslash
/// or an emphasis marker next to one could become part of it.
fn push_url(out: &mut String, url: &str) {
    let destination = link_destination(url);
    let scheme = if url.as_bytes()[..4].eq_ignore_ascii_case(b"www.") {
        "http://"
    } else {
        ""
    };
    // `<url>` has no escapes, so an `&copy;` in it would become a character.
    if !scheme.is_empty() || destination.contains("&amp;") {
        out.push('[');
        out.push_str(&escape_text(url, LineStart::Other, true));
        out.push_str(&format!("]({scheme}{destination})"));
    } else {
        out.push('<');
        out.push_str(url);
        out.push('>');
    }
}

/// A URL that cannot end the link early: no spaces or angle brackets, and balanced parentheses.
/// An `&copy;` in it stays as it is instead of becoming a character.
pub(super) fn link_destination(url: &str) -> String {
    let url = url.trim().replace(['\n', '\r', '\t'], "");
    let encode_parens = !has_balanced_parens(&url);
    let mut out = String::with_capacity(url.len());
    for (i, ch) in url.char_indices() {
        match ch {
            ' ' => out.push_str("%20"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            '&' if after_entity_name(&url[i..]).is_some_and(|rest| rest.starts_with(';')) => {
                out.push_str("&amp;")
            }
            '(' if encode_parens => out.push_str("%28"),
            ')' if encode_parens => out.push_str("%29"),
            _ => out.push(ch),
        }
    }
    out
}

fn has_balanced_parens(url: &str) -> bool {
    let mut open = 0usize;
    for ch in url.chars() {
        match ch {
            '(' => open += 1,
            ')' if open == 0 => return false,
            ')' => open -= 1,
            _ => {}
        }
    }
    open == 0
}

/// The position of a character that would start a block, such as a heading or a list.
///
/// `*`, `_`, `` ` ``, `~` and `[` are not here because they are escaped anywhere.
fn block_marker(text: &str, line_start: LineStart) -> Option<usize> {
    if line_start == LineStart::Other {
        return None;
    }
    let indent = text.len() - text.trim_start_matches(' ').len();
    let line = &text[indent..];
    let digits = line.len()
        - line
            .trim_start_matches(|ch: char| ch.is_ascii_digit())
            .len();
    let after = |position: usize| line[position..].chars().next();
    let ends_marker = |ch: Option<char>| ch.is_none_or(|ch| ch == ' ');
    if line_start == LineStart::Number || digits > 0 {
        let is_marker = matches!(after(digits), Some('.' | ')')) && ends_marker(after(digits + 1));
        return is_marker.then_some(indent + digits);
    }
    let first = after(0)?;
    let is_marker = match first {
        '>' | '|' | '=' => true,
        '#' => ends_marker(line.trim_start_matches('#').chars().next()),
        '+' => ends_marker(after(1)),
        '-' | ':' => matches!(after(1), None | Some(' ' | '-' | ':' | '|')),
        _ => false,
    };
    is_marker.then_some(indent)
}

/// The URL that `text` starts with, or nothing. Punctuation that ends a sentence is not part of it.
fn bare_url(text: &str) -> &str {
    let Some(prefix) = ["http://", "https://", "www."].iter().find(|prefix| {
        text.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    }) else {
        return "";
    };
    let has_host = text[prefix.len()..].starts_with(char::is_alphanumeric);
    if !has_host {
        return "";
    }
    let end = text
        .find(|ch: char| ch.is_whitespace() || ch.is_control() || matches!(ch, '<' | '>' | '"'))
        .unwrap_or(text.len());
    let mut url = &text[..end];
    let mut unmatched = url
        .matches(')')
        .count()
        .saturating_sub(url.matches('(').count());
    while let Some(last) = url.chars().next_back() {
        if last == ')' && unmatched > 0 {
            unmatched -= 1;
        } else if !matches!(
            last,
            '?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '~' | '\'' | '’' | '”' | '`' | ']'
        ) {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    url
}

/// Whether `text`, which starts with `&`, starts with something like `&amp;` or `&#38;`.
fn is_entity(text: &str) -> bool {
    // Text can also stop here and go on in the next element.
    text.len() == 1
        || after_entity_name(text).is_some_and(|rest| rest.is_empty() || rest.starts_with(';'))
}

/// What follows the name of a possible character reference, if there is a name.
fn after_entity_name(text: &str) -> Option<&str> {
    const LONGEST_NAME: usize = 32;
    let name = &text[1..];
    let len = name
        .bytes()
        .take(LONGEST_NAME)
        .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'#')
        .count();
    (len > 0).then(|| &name[len..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_syntax_is_escaped() {
        for (text, expected) in [
            ("5 * 3 * 2", r"5 \* 3 \* 2"),
            ("_a_ snake_case b_", r"\_a\_ snake_case b\_"),
            ("[a](javascript:b)", r"\[a\](javascript:b)"),
            ("<b> `c` ~~d~~ \\", r"\<b> \`c\` \~\~d\~\~ \\"),
            ("&lt; &#38; AT&T a & b", r"\&lt; \&#38; AT&T a & b"),
            ("wait!", r"wait\!"),
            ("wait! ok", "wait! ok"),
            ("a&", r"a\&"),
            ("naïve_é_ 日本_", r"naïve_é\_ 日本\_"),
        ] {
            assert_eq!(
                escape_text(text, LineStart::Other, false),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn a_destination_cannot_end_its_link() {
        for (url, expected) in [
            (" /a b\n<c>\\d ", "/a%20b%3Cc%3E%5Cd"),
            ("/a_(b)", "/a_(b)"),
            ("/a)(b", "/a%29%28b"),
            ("/?a=1&b=2&c", "/?a=1&b=2&c"),
            ("/?a=&co\npy;y", "/?a=&amp;copy;y"),
        ] {
            assert_eq!(link_destination(url), expected, "{url}");
        }
    }

    #[test]
    fn urls_become_explicit_links() {
        for (text, expected) in [
            (
                "https://e.com/_a_*b?c=1&copy;=2",
                r"[https://e.com/\_a\_\*b?c=1\&copy;=2](https://e.com/_a_*b?c=1&amp;copy;=2)",
            ),
            ("(see HTTP://e.com/_x_).", r"(see <HTTP://e.com/_x>\_)."),
            ("https://e.com/a_(b)) c", "<https://e.com/a_(b)>) c"),
            ("https://e.com/_a<b", r"<https://e.com/_a>\<b"),
            (
                "www.e.com/_x, y",
                r"[www.e.com/\_x](http://www.e.com/_x), y",
            ),
            ("www.e.com/(x", "[www.e.com/(x](http://www.e.com/%28x)"),
            ("5http://e.com/_x_ y", r"5<http://e.com/_x>\_ y"),
            // Not URLs
            (
                "awww.e_ http://_ www. http",
                r"awww.e\_ http://\_ www. http",
            ),
        ] {
            assert_eq!(escape_text(text, LineStart::Other, false), expected);
        }
        assert_eq!(
            escape_text("https://e.com/_a", LineStart::Other, true),
            r"https://e.com/\_a"
        );
    }

    #[test]
    fn block_syntax_is_escaped_only_at_the_start_of_a_line() {
        for (text, expected) in [
            ("# a", r"\# a"),
            (" ## a", r" \## a"),
            ("#", r"\#"),
            ("#tag", "#tag"),
            ("> a", r"\> a"),
            ("- a", r"\- a"),
            ("---", r"\---"),
            ("-5", "-5"),
            ("+ a", r"\+ a"),
            ("+1", "+1"),
            ("===", r"\==="),
            ("| a |", r"\| a |"),
            (":-- | --:", r"\:-- | --:"),
            (":)", ":)"),
            ("1. a", r"1\. a"),
            ("12) a", r"12\) a"),
            ("1.5 a", "1.5 a"),
            ("2026", "2026"),
            ("", ""),
        ] {
            assert_eq!(
                escape_text(text, LineStart::Empty, false),
                expected,
                "{text}"
            );
            assert_eq!(escape_text(text, LineStart::Other, false), text, "{text}");
        }
        assert_eq!(escape_text(". a", LineStart::Number, false), r"\. a");
        assert_eq!(escape_text("- a", LineStart::Number, false), "- a");
    }

    #[test]
    fn line_start_looks_at_the_current_line_only() {
        for (buf, empty, number) in [
            ("", true, false),
            ("a\n", true, false),
            ("a\n ", true, false),
            ("a\n12", false, true),
            ("7", false, true),
            ("a7", false, false),
            ("a ", false, false),
        ] {
            let line_start = LineStart::of(buf);
            assert_eq!(line_start == LineStart::Empty, empty, "{buf:?}");
            assert_eq!(line_start == LineStart::Number, number, "{buf:?}");
        }
    }
}
