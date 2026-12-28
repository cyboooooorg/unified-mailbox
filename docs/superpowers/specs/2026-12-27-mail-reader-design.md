# Mail reader

Issue: #36. Style: [UI style](2026-12-24-ui-style-design.md), section
"Reader (#36)", which this document completes. It follows the
[unified inbox](2026-12-26-unified-inbox-design.md).

## Intent

Open a mail from the inbox and read it, on a computer and on a phone, without
the mail being able to do anything: run code, tell its sender it was opened,
reach the owner's network, or hide where a link goes.

Not here: attachments (#37), conversations (#39), actions other than read or
unread (#40 to #43), opening the mail in Gmail or Outlook (#101), replying.

Failures to avoid: a request to the sender's servers the owner did not ask
for, a server that fetches any address it is given, an empty screen because
the mailbox is out of reach, facts that change place between mails.

## Approaches

- **Five pull requests** (chosen by the owner): the detail of a mail, the HTML
  from the mailboxes, the sanitized view, the image proxy, the screen. The
  first two do not depend on each other.
- **How the iframe gets its document**
  - **A random token to a view kept in memory (chosen by the owner).** An
    authenticated request reads and sanitizes the mail, and answers with a
    short-lived address. Errors show in the app, the mailbox is read once, and
    the proxy serves only the images of that mail, by number. Its memory must
    be bounded, and a restart forgets the views.
  - **A signed URL (HMAC).** Nothing kept, but the mailbox is read again for
    each load (one IMAP login each time), and errors end up in the iframe.
  - **`srcdoc`.** Inherits the page's policy, which blocks the mail's styles.
- **Links** (chosen by the owner): never clickable. A panel lists them with
  their real address and a Copy button, and no way to open them. Mailbot shows
  the address on hover, which a phone does not have.
- **`<style>` blocks** are kept (chosen by the owner): newsletters need them
  to fit a phone. Remote CSS backgrounds and fonts do not load, unlike
  Mailbot; an issue is filed for the backgrounds.

## What was checked

A throwaway page in Playwright's Chromium, Firefox and WebKit, with the app's
policy on the page and the view's policy on the frame
(`sandbox="allow-same-origin"`):

- a script and an `onerror` of the mail did not run, and its form was not
  sent;
- no request reached another origin: image, CSS background, `@import`;
- inline styles, a `<style>` block and its media query applied, and an image
  of the same origin loaded;
- the page could measure the document, scale it with `zoom`, observe its size,
  and receive its clicks and keys;
- on a device in dark mode, Chromium applied the mail's
  `prefers-color-scheme: dark` rules, even with `color-scheme: light` on the
  iframe. Firefox and WebKit did not;
- an SVG of nested `<use>` elements, in a CSS `data:` address written with
  escapes, froze the page around the iframe in Chromium and Firefox while the
  policy allowed `data:`. With `img-src 'self'` the page answers at once.

Not checked: Safari itself, on macOS and iOS (#207).

## The detail: `GET /api/v1/mails/{id}`

Read from the index only, so it answers at once, mailbox out of reach or not.
The fields of a list item without `preview`, and:

| Field | Meaning |
| --- | --- |
| `authenticated` | The mail passed DMARC |
| `reason` | The classifier's reason, null when the classifier gave none |
| `gone_since` | When the mail went missing from the mailbox, or null |
| `text` | The text stored (50,000 characters at most), null when the mail has no text stored |
| `text_truncated` | The text reached that limit |
| `formatted` | The mail may be shown as HTML |

An unknown mail, or one whose account is being removed: `not_found`.

`formatted` is a rule of `domain`, ported from Mailbot, in this order:

1. in the junk folder, or flagged as phishing: no;
2. rescued from junk (`review`): yes, even when tagged spam;
3. first seen in junk, or tagged spam: no;
4. otherwise yes, a mail not sorted yet included.

As in Mailbot, a rescue is the user's, in the app or in the webmail, or the
server's own, which it only does for a trusted sender whose mail passed DMARC.

## The HTML from the mailboxes

A new method of `MailProvider` returns the HTML of a mail and its inline
images, or nothing when the mail has no HTML part. It never changes the
mailbox: the mail does not become read (`BODY.PEEK` on IMAP).

- **Gmail:** every `text/html` part that is not an attachment, joined, decoded
  with its charset, including a part Gmail delivers apart (`attachmentId`).
- **Outlook:** the HTML body; no HTML when Graph says the body is text.
- **IMAP:** the whole message, up to 16 MiB instead of the 2 MiB of the sync.
- **Inline images:** only those the HTML refers to by `cid:`, of type PNG,
  GIF, JPEG, WebP or BMP, 3 MB each. Above the limit an image is left out, not
  the mail.
- A mail moved under another id is found by its key, as for read or unread.
  Refused credentials mark the account for a reconnection in the same way.
- The HTML is never stored, nor logged.

## The view: `POST /api/v1/mails/{id}/view`

Authenticated, without a body. It reads the HTML, sanitizes it, keeps the
result in memory and answers:

| Field | Meaning |
| --- | --- |
| `document` | Null when the mail has no HTML to show, or `{url, url_with_images, expires_at}` |
| `load_images` | Show `url_with_images` at once |
| `remote_images` | How many remote images can be loaded |
| `links` | `[{text, url}]`, at most 200 |
| `truncated` | The mail was cut |

- `url_with_images` is null without a remote image.
- `load_images` is true only when the sender is trusted (`SenderStanding`)
  **and** this mail passed DMARC, with or without images to load.
- Errors: `not_found`; `formatted_view_refused` (403) when `formatted` is
  false, checked before the mailbox is read; `mail_missing` (409) when the
  index has the mail but the mailbox does not; `provider_unavailable` when the
  mailbox is out of reach, refuses, waits for a reconnection, or takes more
  than 30 seconds.
- A mail already known as missing answers `mail_missing` without a call. It
  is not `not_found`: its facts and its text are still there to read.
- HTML with neither text nor image left once sanitized counts as no HTML. The
  text of a `<style>` does not count.

### The token

- 32 random bytes from the system, in base64url. The store keeps the token
  itself, unlike a device token: it is next to the mail it opens, for 10
  minutes, and never on disk. It is looked up by its SHA-256, so that the time
  of an answer tells nothing.
- Valid 10 minutes, not extended by use. An expired view leaves the memory at
  the next use of the store, not at a set time. A view is tied to the
  device that asked. Asking again for a mail whose view has at least 5 minutes
  left returns the same view, for the same device.
- At most 32 views and 64 MiB in all; the oldest leaves first. Nothing on
  disk: a restart forgets them, and the client asks again.
- It travels in the query string, which the request log leaves out. The
  documents are sent with `Referrer-Policy: no-referrer`.
- Each request with a token checks again that the device is not revoked and
  that `formatted` still holds. A mail flagged as phishing meanwhile stops
  being served. Any refusal is the same plain 404.

### The document: `GET /api/v1/mail-views/document?t=…`

With `&images=1` it is the one of `url_with_images`. Headers:

```text
Content-Type: text/html; charset=utf-8
Content-Security-Policy: default-src 'none'; img-src 'self';
  style-src 'unsafe-inline'; base-uri 'none'; form-action 'none';
  frame-ancestors 'self'; sandbox allow-same-origin
Referrer-Policy: no-referrer
X-Content-Type-Options: nosniff
Cache-Control: no-store
Cross-Origin-Resource-Policy: same-origin
```

The policy is the same with and without remote images. `img-src` never holds
`https:` nor `http:`: nothing loads from a sender's server, whatever the
sanitizer let through.

It never holds `data:` either. An SVG in a `data:` address, written in the CSS
with escapes (`url("\64 ata:…")`), passes any filter of the text, and nested
`<use>` elements in it froze the whole app. No address of ours serves an SVG,
so none can draw. The cost: a `data:` background in the CSS of a mail does not
load.

The policy stops what loads, not everything: neither a click on a link, nor
the `preconnect` of WebKit, which opens a connection without a request. For
those the sanitizer is the barrier: it leaves no `href` and no `<link>`. The
`default-src 'self'` of the app's own page also keeps the iframe on our
origin, wherever a link would lead.

`sandbox` is in the header as well as on the iframe, so that the address
opened in a tab is confined too. `allow-same-origin` lets the app measure the
document; it is only safe without `allow-scripts`, so **the two never go
together**, and a test says so.

`'self'` lets the mail's CSS name a path of our own server (`url(/api/…)`).
Such a request changes nothing: it carries no bearer token, and no `GET` route
acts without one, or without the secret `state` of a consent. But thousands of
them starved the app, so here too the sanitizer is the barrier: no address is
left in the CSS.

The web app and the API share an origin. The iOS and Android apps may not, and
could then not measure the document: noted on #58.

### Sanitizing

`ammonia`, an allow-list, unlike Mailbot's deny-list. The policy above is the
barrier; sanitizing is the first of the two.

- **Tags:** those of text, tables and images, with the older presentation tags
  of mails (`center`, `font`), and `style`. Removed with their content:
  `script`, `noscript`, `template`, `title`, `iframe`, `frame`, `frameset`,
  `noframes`, `object`, `applet`, `noembed`, `svg`, `math`, `audio`, `video`.
  A `frame` has no content: what follows it stays. Any other tag is removed and its content kept.
- **Attributes:** presentation (`style`, `class`, `id`, `align`, `valign`,
  `bgcolor`, `color`, `width`, `height`, `border`, `cellpadding`,
  `cellspacing`, `colspan`, `rowspan`, `face`, `size`, `dir`, `lang`), and
  `alt` and `src` on images. `media` on `style`: without it, rules meant for
  a phone or a dark screen would apply everywhere. No `on*`, `srcset`, `target`, `ping` nor
  `loading`.
- **Links:** `href` is removed. An `http:`, `https:` or `mailto:` one goes in
  `links`, and in the `title` of the element. The mail's own `title` is
  removed: in Mailbot it wins, so a sender can show a false address. A host is
  written in its ASCII form (`xn--…`), so that look-alike letters show.
- **Images:** a `cid:` or `data:` one, in an `<img src>`, is kept as bytes in
  the view, apart from the text, and served by the image route below. Its type
  is told by its bytes; 3 MB each, 8 MB and 100 images in all for both kinds,
  one used several times counted once. A browser decodes them whole, and
  8 KB can hold 64 million pixels, so their size is read from their headers:
  50 million pixels each, 100 million in all. One whose size cannot be read,
  or is zero, does not show. An
  `https:` one is numbered too, with a source only in the version with images;
  anything else, `http:` first, never loads and leaves its `alt`. SVG is
  refused everywhere.
- **CSS** is kept, except what would follow a dark device, escaped or not: its
  `prefers-color-scheme` rules no longer apply, and its `color-scheme`
  properties, which `light-dark()` and `CanvasText` follow, are disarmed. The
  mail stays on white, and they could write in white on it.
- **Addresses in CSS** show nothing any more, so none is left, escaped or not:
  `url()`, `src()`, `image()`, `image-set()` and `-webkit-image-set()` become
  `none`, which keeps the rest of a declaration such as
  `background: #eee url(…) no-repeat`, and `@import` is made unknown. The CSS
  is read token by token, as a browser does: what follows an address keeps its
  meaning.
- **Heights in CSS:** the frame is as tall as the document, and the window of
  the document is the frame: a length in `vh` would grow with it without end.
  Every unit that can follow a height (`vh`, `vb`, `vi`, `vmin`, `vmax`, their
  `s`, `l` and `d` forms, and `cqh`, `cqb`, `cqi`, `cqmin`, `cqmax`, which
  fall back on the window) becomes `vw`, with the same number. `vi` and `cqi`
  only follow a height in a vertical writing mode.
- **Animations:** `@keyframes`, and its `-webkit-` and `-moz-` forms, is made
  unknown, as `@import`: an animation could move the layout at every frame,
  and the app measures the document each time it changes size. The app also
  measures it four times a second at most after its first seconds.
- **Limits:** 16 MiB read from the mailbox; then 2,000,000 characters, the
  `data:` images not counted, then cut, with `truncated`. It runs off the
  async threads, two mails at once at most. Those images are taken out before
  the cut, where the HTML is not parsed yet. When one turns out to be a part
  of a link, of a text or of another address, the mail is sanitized again with
  nothing taken out, so that everything shows as written; its images then
  count.
- **Nesting:** more than 1,000 levels counts as no HTML, and the stored text
  shows. The parser's time grows with the square of the depth: 100,000 nested
  `<div>` took it 39 seconds. Browsers stop nesting far below 1,000.
- **Other costly mails** count as no HTML too: more than 16 MiB of elements
  once parsed (formatting tags left open are created again in each block, 900
  of them for every `<div>x</div>`), a long text full of `&` (a million took
  the serializer 43 seconds), and one second of parsing for the rest.
- **Logs:** the HTML parser writes the mail in its `debug` and `trace`
  records, so none of its records is ever written, as for the IMAP library.
- **Unclosed tags:** an unclosed `<title>` or `<style>` swallows what follows,
  as in a browser. Nothing is recovered: when nothing is left to see, the
  stored text shows instead.

Our own style in the document: white background, 16 px, long words cut, images
no wider than the page.

## The images: `GET /api/v1/mail-views/image?t=…&n=…`

`n` is the number of an image in the view of that token. No bearer token, and
the same checks as the document: the same empty 404 for a wrong number, an
expired token, a revoked device or a mail flagged meanwhile. An image the mail
holds comes from the view. It is sent with the type its bytes tell and:

```text
Content-Security-Policy: default-src 'none'; sandbox
Referrer-Policy: no-referrer
X-Content-Type-Options: nosniff
Cache-Control: no-store
Cross-Origin-Resource-Policy: same-origin
```

### Remote images

They go through the server, as a proxy. The route takes no
address, so it cannot be used to reach anything a mail does not name. Yet a
mail is written by a stranger, so each address is hostile:

- **Address:** `https:` only, port 443 only, no user name or password.
- **Network:** the server resolves the name itself and refuses it if **any** of
  its addresses is not public. Refused: loopback, private, link-local (cloud
  metadata included), shared `100.64.0.0/10` (**Tailscale**), unique local IPv6
  `fc00::/7` (Tailscale and Docker), multicast, reserved, documentation and
  unspecified ranges, and IPv6 forms that hold an IPv4 address (mapped, the
  well-known NAT64 prefixes, 6to4, Teredo).
- **No second resolution:** the connection goes to the address that was
  checked, so a name that changes its answer in between (DNS rebinding) gains
  nothing. An address written as an IP goes through the same check: HTTP
  clients skip the resolver for those.
- **Redirects:** followed by hand, 3 at most, each checked from the start.
- **No environment proxy** (`HTTPS_PROXY`), which would resolve for us.
- **Request:** no cookie, no `Referer`, no device header, a generic
  `User-Agent`. The sender sees the server's address, not the device's.
- **Answer:** the type is read from the first bytes, never from the header:
  PNG, GIF, JPEG, WebP or BMP. Anything else is refused, SVG and HTML included.
  5 MB, counted while reading; 5 seconds to connect, 15 in all.
- **Pixels:** 50 million at most, read from the headers as for the images the
  mail holds; one whose size cannot be read is refused. The remote images of a
  view have 100 million in all, apart from those the mail holds.
- **Bytes:** the remote images of a view have 30 MB in all. One leaves its
  place when its download ends, but its bytes stay in memory until the client
  has read them, and over HTTP/2 a slow one can ask for 100 at once.
- **Both totals** last as long as the view. An image asked for again counts
  once, for the largest its server has sent.
- **Checked again** once the bytes are there: the image of a mail flagged
  meanwhile, or of a device revoked meanwhile, is not given.
- **Bounds:** 100 remote images per view, 16 requests at once for the server;
  the others wait. A mail loads 4 at once, so that it does not take the 16
  places. 20 seconds after the first image of a view is asked for, those not
  received yet fail, and later ones fail at once: slow senders keep neither
  the places nor, on HTTP/1.1, the few connections of a browser. None of this
  relies on how many requests a client sends at once: HTTP/2 does not stop at
  six. The images the mail holds do not count. A request whose client has left
  ends and gives its place back. Asking for the view again starts the 20
  seconds again, even when it is the same view: the browser kept none of the
  images.
- **Sent** with the type found and the headers above.
- **Failure:** an empty 404, whatever the reason, so the route does not tell
  what exists on the network. The reason is logged without the address: it
  often identifies the recipient.

What remains: very heavy CSS can still slow the page (#223). Remote
backgrounds in the CSS do not load, not even on demand (#217). Loading images
tells the sender that the mail was opened, which is why it is asked for;
tracking pixels are not told apart. A public address that leads back to the
owner's own network cannot be recognized, and only an image served there over
HTTPS would come back. The machines of a home network often have public IPv6
addresses, which pass the check: #221. The limits are those of one view:
several opened together add up, by 30 MB of remote images each. The owner has
to ask for the images of each, except for trusted senders.

## The screen

### Opening

- A row opens with a click, `Enter` or `o`. The address becomes
  `/inbox?mail=<id>`, next to the filters. Back closes the mail, except that
  going from one mail to another on a computer replaces the address, so that
  one Back is enough.
- The list stays in place: same rows, same scroll, same filters. The row of the
  open mail stays in the list while it is open, even once read under an "unread"
  filter.
- With a mail open on a computer, `j` and `k` open the next and previous ones.
  `Escape` closes the mail. The keys work from inside the mail too.

### Widths

```text
From 900 px                                  Below 900 px
+---------------+-+----------------------+   +------------------+
| [chips]  ⚙ ☑  | | ✉                    |   | ‹ Back           |
| mail          |↔| Subject              |   | Subject          |
| mail (open)   | | From      ...        |   | From     ...     |
| mail          | | Received  ...        |   | Received ...     |
|               | | body                 |   | body             |
+---------------+-+----------------------+   +------------------+
                                             | ✉                |
                                             +------------------+
```

- From 900 px: two panes that scroll apart. The list is 410 px wide, from
  320 px to half of the window. The separator moves with the pointer, with the
  arrows (`role="separator"`), and returns to 410 px on a double click. The
  width is kept on the device. Without an open mail, the second pane says to
  choose one.
- The width can be chosen without dragging (WCAG 2.5.7): Settings,
  Appearance, "Width of the list" offers Narrow (320 px), Usual (410 px) and
  Wide (560 px, half of the window at most), stored as the same width. No
  choice is shown once it was set by hand.
- Below 900 px: the mail replaces the list, with a back button at the top.
- Below 600 px the actions replace the navigation at the bottom; from 600 to
  900 px they are above the mail.
- The only action here is read or unread. It has its final place, and the
  others come beside it.

### Content

- The subject, then the facts: From, Received, Filed under, Why, Summary,
  Lock, in the order and with the rules of the style document. From says
  "Verified sender" or "Sender not verified". The tag is not a control before
  #43. A sent mail shows To instead of From. Below 600 px each label is above
  its value.
- Above the facts, when they apply: the phishing warning (text and icon, not
  colour alone), and the note that the mail is missing from the mailbox since a
  date.
- The facts and the text come first, from the index. When `formatted` is true,
  the mail's space shows it is loading until the document is there: the text is
  not shown first, which would make the page jump.
- Above the mail: "Load images (12)" when some are blocked, the number of the
  links, and "Plain text" or "Formatted" to switch. The switch is for this mail
  only.
- When only text is allowed, a line says why. Plain text follows the theme,
  keeps its line breaks and shows addresses in full, not clickable. There is no
  list of links to copy on such a mail.
- The document is as tall as its content, without a scroll bar of its own, on
  white in every mode. Wider than its space, it is scaled down, to 60 % at the
  least, then scrolls sideways.
- **Links panel:** the text, the whole address and Copy, for each link. A click
  on a link in the mail opens the panel at that link.

### Read after 1.5 s

Counted from the moment the facts show, while the page is visible. Only for a
mail known as unread, not missing, and not in the trash. Leaving the mail
cancels it. Once per opening, so that marking it unread by hand holds.

### Staying fresh

`mails_changed` reloads the facts, not the document. If `formatted` turns false,
the document leaves the screen at once. When the view has expired, "Load images"
asks for a new one.

### States

| State | What shows |
| --- | --- |
| Loading | The space of the facts, then of the mail, announced |
| HTML out of reach | The stored text, a message, and "Try again" |
| No HTML | The stored text |
| Missing from the mailbox | The stored text and the note, without "Try again" |
| No HTML and no text | "This mail has no text" |
| Images that fail | Their `alt` text |
| Unknown mail | "This mail no longer exists", and the way back |
| Facts out of reach | An error and "Try again"; the list stays |

## Structure

- `domain`: the `formatted` rule, and which addresses are public.
- `ports`: the method of `MailProvider`, the detail in `MailQueries`, a
  sanitizer and a fetcher of remote images.
- `application`: `GetMail`, `OpenMailView` and the store of the views.
- `adapters`: `mail-html/` (ammonia), `remote-images/` (reqwest). SSRF tests
  need a fake resolver and a local TLS server; the check of addresses must
  not be possible to turn off in the built server.
- `http`: the routes and headers. The three view routes are in the contract;
  the two `GET` without the bearer scheme.
- `client/src/lib/reader/`.

No migration and no new setting.

## Tests

- **Sanitizer:** every case of Mailbot's `test_html_sanitizer.py`, and the ones
  it lacks: a false `title`, `cid:` images and their limits, protocol-relative
  addresses, an unclosed `svg`, `style` or `noscript`, deep nesting, a cut in
  the middle of a tag.
- **`formatted`:** every case of `test_rich_view.py`.
- **View:** the exact headers; an expired, unknown, evicted token; a revoked
  device; a mail flagged after opening; the token absent from the logs.
- **Proxy:** each refused range, a mixed answer (one public address, one
  private), an IP address, a redirect to a private address and to `http:`, a
  name that changes its answer, a wrong type under an `image/png` header, a
  body longer than announced, a slow server.
- **Client:** a mail with dark mode rules on a dark device, both widths, back
  to the same place, the separator with the keyboard, the timer, each state,
  and end to end in the three browsers with the real headers: no script, no
  outside request, no violation from our page.
- **By hand**, with the Gmail and Outlook test accounts, before the last pull
  request.
- Not covered: Safari itself, real phones, screen readers (#207), and Proton
  Mail Bridge unless a test mailbox is available.

## Calls made by the author

Not discussed, and can be changed: 10 minutes for a view, the size limits, the
switch between text and formatted, a click on a link opening the panel,
`j` and `k` opening the mails on a computer, 60 % as the smallest scale, and the
row that stays under an "unread" filter.
