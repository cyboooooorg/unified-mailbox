# mail-html

Makes the HTML of a mail, written by a stranger, safe to show. It
implements `ports::MailSanitizer`.

It is the first of two protections. The second, the barrier, is the policy
of the document the result is shown in (`mail_views` in `http`): no script,
and images from our own server only.

## Prerequisites

A Tokio runtime: the work runs in `spawn_blocking`, two mails at once at
most. The crate reads no file and no environment variable, and logs neither
content nor addresses.

## Usage

```rust
use mail_html::HtmlSanitizer;
use ports::{MailHtml, MailSanitizer};

// let sanitizer = HtmlSanitizer::new();
// let mail = MailHtml { html: "<p>Hello</p><script>…".to_owned(), images, complete: true };
// let clean = sanitizer.clean(mail).await?; // None: nothing to see
// clean.pieces is ["<p>Hello</p>"]
```

Keep one `HtmlSanitizer`: its clones share the limit of two at once.

The result is cut where the source of each image goes, and `images` holds the
bytes of an inline one or the address of a remote one. Joined with nothing in
between, the pieces show no image. `shown_files` names the files of the mail
that are among those images.

## What it does

1. `data_uris` takes the `data:` images that follow `src=` out of the text,
   which is then cut at 2,000,000 characters. When step 4 finds that one was
   not an image, but a part of a link or of a text, all starts again with
   nothing taken out: links and texts show as written. One exception is
   known: a tag crafted with a stray quote can lose its link (#222).
2. `depth` parses the mail once, with the parser ammonia uses and a tree
   that keeps sizes only, and gives up on a mail that would take minutes:

   | Limit | Why |
   | --- | --- |
   | 1,000 levels | The time grows with the square of the nesting |
   | 16 MiB of elements | Formatting tags left open are created again in each block |
   | Escaping | The serializer reads the rest of a text at each `&` in it |
   | 1 second | What the others do not see, such as 100,000 attributes on a tag |

3. `clean` is ammonia, with an allow-list of tags and attributes.
4. `rewrite` goes over the result once more. Every `src`, `href` and `title`
   is removed, then written again from what it recognizes:

   - a `cid:` or `data:` image gets a number and its bytes are kept apart,
     with the type they tell: 3 MB each, 8 MB and 100 images in all, the same
     one counted once; 50 million pixels each and 100 million in all, read
     from their headers;
   - an `https:` image gets a number, for 100 addresses at most;
   - a link is never clickable: its real address goes in its `title` and in
     the list of links, 200 at most;
   - in CSS, `prefers-color-scheme` conditions no longer match, the
     `color-scheme` property is disarmed, the addresses (`url()`,
     `image-set()`…) become `none`, lengths in `vh`, `vmin`, `vmax` and the
     like become `vw`, and `@import` and `@keyframes` are unknown. `css` reads
     it token by token, escapes included.

`html5ever` must be the version `ammonia` depends on: update them together.
A test fails when `Cargo.lock` holds two versions of it.

## Tests

```bash
cargo test -p mail-html
```

The cases of Mailbot's `tests/test_html_sanitizer.py` are in `mod mailbot`
of `src/tests.rs`.
