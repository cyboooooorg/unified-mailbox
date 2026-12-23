//! The logs of the server.

use tracing::Subscriber;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, filter::filter_fn};

/// Writes what `filter` (`RUST_LOG`) lets through, but never a record of
/// `async_imap`: at `trace` they hold the login and the mails.
pub(crate) fn subscriber<W>(filter: &str, writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(filter))
        .with_writer(writer)
        .finish()
        // Not a directive of the filter above: a more precise one in
        // `RUST_LOG` would win.
        .with(filter_fn(|record| {
            record.target().split("::").next() != Some("async_imap")
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Result, Write};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// Sends a record the way the `log` crate's users do.
    fn record(target: &str, text: &str) {
        let mut record = log::Record::builder();
        record.target(target).level(log::Level::Trace);
        tracing_log::format_trace(&record.args(format_args!("{text}")).build()).unwrap();
    }

    #[test]
    fn async_imap_is_never_logged_whatever_the_filter() {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let filter = "trace,async_imap=trace,async_imap::imap_stream=trace";
        let subscriber = subscriber(filter, move || writer.clone());
        tracing::subscriber::with_default(subscriber, || {
            record("async_imap::imap_stream", "PASSSECRET");
            record("async_imap", "PASSSECRET");
            record("imap_mail::provider", "kept");
        });
        let logs = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        assert!(logs.contains("kept"), "{logs}");
        assert!(!logs.contains("PASSSECRET"), "{logs}");
    }
}
