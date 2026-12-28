//! The HTML of a mail, written by a stranger, made safe to show.
//!
//! The policy of the document it is shown in is the barrier; this is the
//! first of the two. In order:
//!
//! 1. `data_uris`: the `data:` images leave the text, which is then cut;
//! 2. `depth`: a mail that would take the parser minutes is given up;
//! 3. `clean`: ammonia keeps the tags and attributes of an allow-list;
//! 4. `rewrite`: every address is replaced or removed, those of the CSS
//!    (`css`) too, and the links are listed.

mod clean;
mod css;
mod data_uris;
mod depth;
mod rewrite;

use std::sync::Arc;

use async_trait::async_trait;
use ports::{CleanMail, MailHtml, MailSanitizer};
use tokio::sync::Semaphore;

/// The most characters of a mail shown, its `data:` images not counted.
const CHARS_MAX: usize = 2_000_000;
/// Mails sanitized at once; the others wait.
const AT_ONCE: usize = 2;

/// Sanitizes off the async threads. Needs a Tokio runtime.
#[derive(Clone)]
pub struct HtmlSanitizer(Arc<Semaphore>);

impl HtmlSanitizer {
    pub fn new() -> Self {
        HtmlSanitizer(Arc::new(Semaphore::new(AT_ONCE)))
    }
}

impl Default for HtmlSanitizer {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MailSanitizer for HtmlSanitizer {
    async fn clean(&self, mail: MailHtml) -> Option<CleanMail> {
        let permit = self.0.clone().acquire_owned().await.ok()?;
        let cleaned = tokio::task::spawn_blocking(move || {
            // Held by the work, which goes on when nobody waits for it.
            let _permit = permit;
            sanitize(&mail)
        });
        cleaned.await.unwrap_or_else(|_| {
            tracing::error!("sanitizing a mail panicked");
            None
        })
    }
}

fn sanitize(mail: &MailHtml) -> Option<CleanMail> {
    let (html, data) = data_uris::take_out(&mail.html);
    attempt(mail, html, &data).unwrap_or_else(|_| {
        // Rare, and at most once: its `data:` images then count in the length.
        let nothing_taken = attempt(mail, mail.html.clone(), &vec![]);
        nothing_taken.unwrap_or(None)
    })
}

fn attempt(
    mail: &MailHtml,
    mut html: String,
    data: &data_uris::DataImages,
) -> Result<Option<CleanMail>, rewrite::Misplaced> {
    let cut = html.char_indices().nth(CHARS_MAX).map(|(at, _)| at);
    if let Some(at) = cut {
        html.truncate(at);
    }
    if let Err(limit) = depth::probe(&html) {
        tracing::warn!(?limit, "a mail is too complex to show as HTML");
        return Ok(None);
    }
    let clean = rewrite::rewrite(&clean::clean(&html), &mail.images, data)?;
    Ok(clean.map(|clean| CleanMail {
        truncated: cut.is_some() || !mail.complete,
        ..clean
    }))
}

#[cfg(test)]
mod tests;
