//! Alone in its binary: the logs of every thread are captured.

use std::io;
use std::sync::{Arc, Mutex};

use mail_html::HtmlSanitizer;
use ports::{MailHtml, MailSanitizer};
use tracing_subscriber::EnvFilter;

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Every level, whatever the crate. `html5ever` writes the mail itself:
/// `app` drops its records whatever is asked, and tests it.
#[tokio::test]
async fn a_mail_is_never_logged() {
    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new("trace,html5ever=off"))
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let logs = || String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();

    let content = "<p title=PRIVATE>PRIVATE <a href='https://PRIVATE.test/'>PRIVATE</a></p>\
                   <img src='https://PRIVATE.test/x' alt=PRIVATE><style>.PRIVATE{}</style>\
                   <img src='data:image/png;base64,PRIVATE'>src=data:image/png;base64,PRIVATE";
    for (html, shown) in [
        (content.to_owned(), true),
        (format!("{}{content}", "<div>".repeat(1_001)), false),
    ] {
        let mail = MailHtml {
            html,
            images: vec![],
            complete: true,
        };
        let cleaned = HtmlSanitizer::new().clean(mail).await;
        assert_eq!(cleaned.is_some(), shown);
    }
    let logs = logs();
    // The capture works, on the thread that sanitizes too.
    assert!(logs.contains("too complex to show as HTML"), "{logs}");
    assert!(!logs.to_uppercase().contains("PRIVATE"), "{logs}");
}
