//! The CSS of a mail, without its addresses nor its dark mode.
//!
//! It is read token by token, as in [CSS Syntax]: the unquoted `url(…)`,
//! strings, comments and escapes each have their own rules, and a browser
//! must read what is left as the author wrote it.
//!
//! [CSS Syntax]: https://www.w3.org/TR/css-syntax-3/#tokenization

/// Disarms what a sheet, a `style` or a `media` attribute could do to the
/// app:
///
/// - `url(…)` and the other functions that load become `none`, and `@import`
///   is unknown: thousands of requests to our own server would starve it;
/// - no rule under a `prefers-color-scheme` condition applies, and the
///   `color-scheme` property, which `light-dark()` and `CanvasText` follow,
///   is unknown: the mail stays on white, where it could write in white for
///   a dark device.
pub fn disarm(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut at = 0;
    let mut after_at_sign = false;
    while at < css.len() {
        let (token, end) = token(css, at);
        let instead = match &token {
            Token::Name(name) if after_at_sign && name == "import" => Some("no-import"),
            Token::Name(name) if name == "prefers-color-scheme" => Some("no-color-scheme"),
            Token::Name(name) if name == "color-scheme" => Some("no-scheme"),
            Token::Url => Some("none"),
            Token::Function(name) if loads(name) => Some("none"),
            _ => None,
        };
        after_at_sign = token == Token::Other && &css[at..end] == "@";
        let end = match token {
            Token::Function(_) if instead.is_some() => function_end(css, end),
            _ => end,
        };
        out.push_str(instead.unwrap_or(&css[at..end]));
        // `none` must not become the start of a longer name, nor of a function.
        if instead == Some("none")
            && css[end..].starts_with(|c| in_name(c) || matches!(c, '\\' | '('))
        {
            out.push_str("/**/");
        }
        at = end;
    }
    out
}

/// By its end: browsers may read `url(` right after what is, here, the
/// start of the name, such as a `U+A`.
fn loads(function: &str) -> bool {
    ["url", "src", "image", "image-set"]
        .iter()
        .any(|name| function.ends_with(name))
}

#[derive(PartialEq, Eq)]
enum Token {
    /// Without its escapes, in lowercase. Numbers too: nothing here needs
    /// to tell them.
    Name(String),
    /// A name and its `(`.
    Function(String),
    /// The whole of an unquoted `url(…)`.
    Url,
    /// A comment, a string, or a character alone.
    Other,
}

/// The token of `css` that starts at `at`, before its end, and its end.
fn token(css: &str, at: usize) -> (Token, usize) {
    let rest = &css[at..];
    if let Some(comment) = rest.strip_prefix("/*") {
        let end = comment.find("*/").map_or(css.len(), |end| at + end + 4);
        return (Token::Other, end);
    }
    if rest.starts_with("<!--") {
        return (Token::Other, at + 4);
    }
    if let Some(quote @ ('"' | '\'')) = rest.chars().next() {
        return (Token::Other, string_end(css, at + 1, quote));
    }
    let (name, end) = name(css, at);
    if end == at {
        let length = rest.chars().next().map_or(0, char::len_utf8);
        return (Token::Other, at + length);
    }
    if !css[end..].starts_with('(') {
        return (Token::Name(name), end);
    }
    let inside = css[end + 1..].trim_ascii_start();
    if name == "url" && !inside.starts_with(['"', '\'']) {
        return (Token::Url, url_end(css, end + 1));
    }
    (Token::Function(name), end + 1)
}

fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

fn is_newline(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\x0c')
}

/// The longest name at `at`, and its end: `at` when there is none.
fn name(css: &str, at: usize) -> (String, usize) {
    let mut name = String::new();
    let mut end = at;
    while let Some(c) = css[end..].chars().next() {
        if in_name(c) {
            name.push(c.to_ascii_lowercase());
            end += c.len_utf8();
        } else if let Some((escaped, length)) = escape(&css[end..]) {
            name.push(escaped.to_ascii_lowercase());
            end += length;
        } else {
            break;
        }
    }
    (name, end)
}

/// The character that `css` starts with an escape of, and the length of it.
fn escape(css: &str) -> Option<(char, usize)> {
    let after = css.strip_prefix('\\')?;
    let digits = after
        .bytes()
        .take(6)
        .take_while(u8::is_ascii_hexdigit)
        .count();
    if digits == 0 {
        let c = after.chars().next().filter(|&c| !is_newline(c))?;
        return Some((c, 1 + c.len_utf8()));
    }
    let code = u32::from_str_radix(&after[..digits], 16).ok()?;
    let c = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
    // One space ends the digits, and belongs to them.
    let after = &after[digits..];
    let space = match after.bytes().next() {
        Some(b'\r') if after.starts_with("\r\n") => 2,
        Some(b) if b.is_ascii_whitespace() => 1,
        _ => 0,
    };
    Some((c, 1 + digits + space))
}

/// Where the string whose content starts at `at` ends: after its quote, or
/// before the end of its line.
fn string_end(css: &str, at: usize, quote: char) -> usize {
    let mut chars = css[at..].char_indices();
    while let Some((offset, c)) = chars.next() {
        match c {
            // Even the end of a line.
            '\\' => match chars.next() {
                Some((_, '\r')) if chars.as_str().starts_with('\n') => {
                    chars.next();
                }
                _ => {}
            },
            c if c == quote => return at + offset + 1,
            c if is_newline(c) => return at + offset,
            _ => {}
        }
    }
    css.len()
}

/// Where the unquoted address that starts at `at` ends: after the first `)`
/// that is not escaped, well-formed or not.
fn url_end(css: &str, at: usize) -> usize {
    let mut chars = css[at..].char_indices();
    while let Some((offset, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            ')' => return at + offset + 1,
            _ => {}
        }
    }
    css.len()
}

/// Where the function whose content starts at `at` ends: after its own `)`.
fn function_end(css: &str, mut at: usize) -> usize {
    let mut open = vec![b')'];
    while at < css.len() {
        let (token, end) = token(css, at);
        let first = css.as_bytes()[at];
        at = end;
        match (token, first) {
            (Token::Function(_), _) | (Token::Other, b'(') => open.push(b')'),
            (Token::Other, b'[') => open.push(b']'),
            (Token::Other, b'{') => open.push(b'}'),
            (Token::Other, closer) if open.last() == Some(&closer) => {
                open.pop();
                if open.is_empty() {
                    return at;
                }
            }
            _ => {}
        }
    }
    at
}
