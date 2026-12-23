//! The header block of a mail as it was received: names and unfolded
//! values, in order.

/// One header field.
pub(crate) type Header = (String, String);

/// The headers of a mail, up to the first blank line. Never fails: a line
/// that is no header is skipped, bytes that are not UTF-8 are replaced.
pub(crate) fn parse(raw: &[u8]) -> Vec<Header> {
    let mut headers: Vec<Header> = Vec::new();
    for line in raw.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let line = String::from_utf8_lossy(line);
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = headers.last_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim_end().to_owned(), value.trim().to_owned()));
        }
    }
    headers
}

/// The value of the first header called `name`, whatever the case.
pub(crate) fn first<'a>(headers: &'a [Header], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
}

/// The `<…>` ids of a `References` or `In-Reply-To` value, in order.
pub(crate) fn ids(value: &str) -> impl Iterator<Item = &str> {
    value.split('<').skip(1).filter_map(|rest| {
        let id = rest.split('>').next()?.trim();
        (rest.contains('>') && !id.is_empty()).then_some(id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfolds_and_stops_at_the_body() {
        let headers =
            parse(b"Message-ID:\r\n <a@example.com>\r\nX: 1\r\n\t2\r\nnoise\r\n\r\nY: 3\r\n");
        assert_eq!(
            headers,
            [
                ("Message-ID".to_owned(), " <a@example.com>".to_owned()),
                ("X".into(), "1 2".into())
            ]
        );
        assert_eq!(first(&headers, "message-id"), Some("<a@example.com>"));
        assert_eq!(first(&headers, "y"), None);
    }

    #[test]
    fn a_blank_header_is_none() {
        assert_eq!(first(&parse(b"Message-ID:  \r\n"), "Message-ID"), None);
    }

    #[test]
    fn reads_ids_in_order() {
        let read: Vec<_> = ids("<a@x> junk <b@x>\t<> <cut").collect();
        assert_eq!(read, ["a@x", "b@x"]);
    }
}
