//! Prompt pieces shared by the classifier adapters: the fence that keeps
//! mail content from closing the `<email>` block, the user message, the
//! system prompt, the output schema and the answer parser.

mod answer;
mod model;
mod prompt;
mod render;
mod schema;

pub use answer::{ParseError, parse_answer};
pub use model::{ClaudeModel, Effort};
pub use prompt::system_prompt;
pub use render::{MaxBodyChars, fence, render};
pub use schema::output_schema;
