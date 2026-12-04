//! Prompt pieces shared by the classifier adapters: the fence that keeps
//! mail content from closing the `<email>` block, and the user message.

mod render;

pub use render::{MaxBodyChars, fence, render};
