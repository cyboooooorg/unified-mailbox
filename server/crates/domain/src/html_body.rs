//! Which HTML parts make the body of a mail: one rule for the providers that
//! give the parts of a mail.

/// A `text/html` part of a mail, what an attached mail holds aside.
pub struct HtmlPart<T> {
    pub part: T,
    /// It has `Content-Disposition: attachment`.
    pub attachment: bool,
    /// It has a file name.
    pub named: bool,
}

/// Those of `parts` that make the body, in order: never an attachment, and
/// a part with a name only when no part without one is there.
pub fn html_body<T>(parts: impl IntoIterator<Item = HtmlPart<T>>) -> Vec<T> {
    let (named, unnamed): (Vec<_>, Vec<_>) = parts
        .into_iter()
        .filter(|part| !part.attachment)
        .partition(|part| part.named);
    let body = if unnamed.is_empty() { named } else { unnamed };
    body.into_iter().map(|part| part.part).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body of parts `(number, attachment, named)`.
    fn body(parts: &[(u8, bool, bool)]) -> Vec<u8> {
        html_body(parts.iter().map(|&(part, attachment, named)| HtmlPart {
            part,
            attachment,
            named,
        }))
    }

    #[test]
    fn an_attachment_is_never_part_of_the_body() {
        assert_eq!(
            body(&[(1, false, false), (2, true, false), (3, false, false)]),
            [1, 3]
        );
        assert_eq!(body(&[(1, true, false), (2, true, true)]), [] as [u8; 0]);
    }

    #[test]
    fn a_named_part_counts_only_when_no_unnamed_one_exists() {
        assert_eq!(body(&[(1, false, true), (2, false, false)]), [2]);
        assert_eq!(body(&[(1, false, true), (2, false, true)]), [1, 2]);
        // An attachment without a name does not count as one.
        assert_eq!(body(&[(1, false, true), (2, true, false)]), [1]);
    }
}
