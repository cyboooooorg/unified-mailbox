//! Log capture for the tests of this binary: one global subscriber,
//! writing into a buffer per thread. A `#[tokio::test]` runs its tasks on
//! its own thread, so each test reads only its own logs, whatever runs
//! in parallel. A scoped subscriber (`set_default`) would not do: the
//! callsite interest cached under another test's subscriber can hide its
//! events.

use std::cell::RefCell;
use std::sync::Once;

thread_local! {
    static LOGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy)]
struct ThreadLogs;

impl std::io::Write for ThreadLogs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        LOGS.with(|logs| logs.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ThreadLogs {
    type Writer = ThreadLogs;

    fn make_writer(&'a self) -> ThreadLogs {
        *self
    }
}

/// Installs the subscriber once, and empties this thread's buffer.
pub(crate) fn capture_logs() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(ThreadLogs)
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
    });
    LOGS.with(|logs| logs.borrow_mut().clear());
}

/// What this thread logged since its last `capture_logs`.
pub(crate) fn logs() -> String {
    LOGS.with(|logs| String::from_utf8(logs.borrow().clone()).unwrap())
}
