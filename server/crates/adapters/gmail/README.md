# gmail

The mail adapter over the Gmail API. It implements `ports::MailConnector`
(opens a mailbox for an account) and `ports::OAuthConnector` (builds the
consent URL, exchanges the authorization code, revokes a token), and the
`MailProvider` it opens: read (text, HTML and files),
list, move, tag, lock and mark mails.

## Prerequisites

A Google Cloud project with the Gmail API enabled and an OAuth client of
type "Web application" (see "Connect Gmail" in the root README). The
crate reads no file and no environment variable: `app` passes the
configuration down. The caller provides a Tokio runtime.

## Usage

```rust
use gmail::REDIRECT_PATH;

// let connector = GmailConnector::new(config, clock)?;
// let provider = connector.open(account, credentials, sink).await?;
assert_eq!(REDIRECT_PATH, "/oauth/google/callback");
```

`app` builds one `GmailConnector`, wraps it in an `Arc` and registers it
as both the `connector` and the `oauth` of `ProviderKind::Gmail`. The
connector holds one HTTP client and the access token of every account it
serves; a token is refreshed when it is about to expire, and served only
for the refresh token it came from (an account id reused for another
grant gets its own). `revoke` drops the cached tokens of the revoked
grant.

## Configuration

`GmailConfig` is built once by `app` (variables `GOOGLE_CLIENT_ID`,
`GOOGLE_CLIENT_SECRET` and `BASE_URL`) and passed down as values:

| Field | Meaning | Default |
| --- | --- | --- |
| `client_id` | OAuth client of the Google Cloud project | none |
| `client_secret` | `Secret`; `Debug` never shows it | none |
| `redirect_uri` | `BASE_URL` plus `REDIRECT_PATH` | none |
| `api_base` | Gmail API origin (`DEFAULT_API_BASE`) | `https://gmail.googleapis.com/` |
| `auth_url` | consent screen (`DEFAULT_AUTH_URL`) | Google's |
| `token_url` | code exchange and refresh (`DEFAULT_TOKEN_URL`) | Google's |
| `revoke_url` | revocation (`DEFAULT_REVOKE_URL`) | Google's |
| `timeout` | per request (`DEFAULT_TIMEOUT`) | 30 s |
| `images_timeout` | for the inline images of one mail (`ports::INLINE_IMAGES_TIMEOUT`) | 10 s |
| `retry_delay` | first wait before a retry (`DEFAULT_RETRY_DELAY`) | 1 s |

`GmailConfig::new` fills every field but the first three. The scope is
`gmail.modify` only. The client secret, the tokens, the authorization
code, the `state` and the PKCE verifier are never logged, never in an
error `detail` and never in a `Debug` output.

## OAuth flow

1. The account use cases (`StartConnect`, `StartReconnect` in
   `application`) build the consent URL with `authorize_url`, a random
   `state` and a PKCE challenge, and the HTTP route returns it as
   `authorize_url` for the client to open.
2. Google redirects to `{BASE_URL}/oauth/google/callback`; `FinishConnect`
   checks `state` and calls `exchange`, which returns the account's
   address and its credentials (a refresh token). Without the scope or
   without a refresh token the exchange is `Rejected`
   (`scope_missing`, `gmail_no_refresh_token`).
3. Refresh is internal to the adapter.
4. `Reconnect` tells the caller to clear the stored credentials. It names
   the ones the provider was opened with (`refused`), so that a newer grant
   is left alone.
5. The account removal job calls `revoke` first, best effort (10 s
   limit), and a use case that has just exchanged a grant it cannot
   keep revokes it too.

`BASE_URL` must be an `https://` URL (the server's tailnet name through
`tailscale serve`), or `http://localhost`: Google refuses other
plain-HTTP redirect URIs. Registering a `ts.net` URI is to be confirmed
with a real Google project.

## Labels and moves

The adapter writes only these labels, creating them on first use:

- `Mailbot/<key>`: the tag of a mail, one at a time. Setting a tag
  removes every other `Mailbot/` tag label, and the tag is read back as
  the first one in label-name order.
- `Mailbot/Verrouillé`: the lock, which keeps a mail out of automatic
  processing.

`messages.batchModify`, used to tag many mails at once, answers 204 and
ignores an id that no longer exists (a mail deleted for good; a mail in
the trash still exists), where `modify` answers 404 (observed on
2026-12-18). Such a mail counts as written for that pass; the next sync
marks it gone.

Only names starting with `Mailbot/`, and `Mailbot` itself, are the
tool's own: `folders()` lists every other user label.

`tagged` and `locked_ids` read at most 1,000,000 ids per listing: the
tag labels together for `tagged`, the lock label alone for `locked_ids`.
Pages hold 500 ids at 5 quota units each, so a listing costs about
10,000 units at the guard. A listing that reaches it is cut and logged
once as the warning `gmail_label_listing_cut`, with the account id and
the guard, never a mail id. `tagged` holds each listed id once, in a
set per tag label: about 110 MB at peak at the guard
(`tests/listing_memory.rs` measures it, its 1,000,000 id variant run by
hand with `cargo test -p gmail --test listing_memory -- --ignored
--nocapture`).

`locked_ids` returns the ids with a `complete` flag: `false` when the
listing was cut at the guard, so a caller does not read an absent id as
unlocked.

`tagged` returns the same flag: `false` when the guard cut a tag label
or left a tag label unread, so a caller does not read a mail absent
from the listing as untagged. A mail under several `Mailbot/*` labels is
returned once, with the key of each.

`list(scope, since, limit)` lists the ids of a folder since a date, then
the unread ones under the same query and limit, without fetching a
mail. An id in the unread listing is unread; one absent from it is read
when that listing was read to its end, and its read state is unknown
when the listing was cut (a mail that arrived between the two calls can
push one over the limit): the caller keeps the read state it stored.

`inventory(limit)` lists every message id of the mailbox with its place
and read state, without fetching a mail: one `messages.list` per
location label (inbox, spam, trash, sent, each user label, the label
list reloaded first so a label made since the cache loaded is listed),
one for `UNREAD`, and one over every id (the only source of the
`present` flag; a mail in no listed label is `Archive`). 500 ids a page
at 5 quota units, at most `limit` ids per listing. Spam and trash are
included. A listing cut at `limit` clears the matching flag of
`complete`: a cut all-ids listing stops the "gone" conclusions, a cut
location listing stops the place changes, a cut `UNREAD` listing stops
the read-state changes. About 2,000 units for 100,000 mails. It replaces
the former `present` method.

`locate` reads one mail with `messages.get?format=minimal` (5 quota
units, retried like `get`) and maps its labels like `fetch` does: `TRASH`,
`SPAM`, `INBOX`, then the first user label as a folder, `SENT`, else
`Archive`. A 404 is `NotFound`.

The adapter never deletes. It never calls `messages.delete`,
`messages.batchDelete`, `drafts.delete` or `labels.delete`; `Move` has no
`Delete` variant. Spam goes to `SPAM`, confirmed spam to the trash
(`messages.trash`). A move out of the trash calls `messages.untrash`
first. A move out of a folder (`from` is `Location::Folder`) removes that
folder's label, unless it is the target, so that `fetch` reports the new
place; the mail's other user labels stay.

## HTML of a mail

`fetch_html` reads the mail with one `messages.get` (`format=full`) and
joins its `text/html` parts, each in its charset, without those with
`Content-Disposition: attachment` and without what an attached mail holds.
A part with a file name counts only when no part without one exists. A part or an image Gmail gives apart is read
with `messages.attachments.get`, 50 HTML parts at most (past it `complete`
is `false`). A part that is gone or unreadable is skipped, and `complete`
is `false`; an outage or a refusal fails the call. The answer is `None` without an HTML part.

The HTML is raw, hostile data, returned as is and never logged. It is cut
at 16 MiB (`complete` is then `false`). Only the images the HTML refers to
by `cid:` come with it: PNG, GIF, JPEG, WebP or BMP told by their first
bytes, 3 MB each, 8 MB in all, 50 at most. The first 200 `Content-ID`s
of the mail are searched for in its first 10,000 `cid:`. One that breaks a limit, or
cannot be read, is left out; refused credentials or a mail gone fail the
call. At most 50 images are asked for, whatever comes of it, and none
after a rate limit or an outage. An image never costs the mail: each is
asked for once, without waiting, and after 10 seconds of images the HTML
comes back with those already read.

## Files of a mail

`attachments` reads the mail with one `messages.get` (`format=full`) and
lists the parts `domain::is_file` takes, in order. An attached mail is one
file; what it holds is not listed. A file is identified by its `partId`,
which does not change from a read to the next (`root` for a mail that is
only a file, whose `partId` is empty). Its size is Gmail's, the decoded one.
The HTML is read, as for `fetch_html`, only when a file has a `Content-ID`,
to tell the images it refers to; when it cannot be read, none is. Refused
credentials fail the call.

`attachment` reads the mail again, since Gmail's `attachmentId` changes at
each read, then asks `messages.attachments.get` for the part, unless the
mail itself holds its `data`. The answer is read up to four thirds of the
most bytes asked for, plus 64 KiB, and no further: past it, or when the
decoded file is larger, the file is `TooLarge`. This call has 2 minutes
instead of the 30 s of the others. A part the mail no longer has, or that
Gmail no longer gives, is `Gone`.

## Reception date

`received_at` is Gmail's `internalDate` (the date its `after:` filter
uses) when it is plausible: a decimal string of milliseconds, from
2000-01-01 up to one day ahead of the clock. Otherwise (missing, not a
string, not a number, `0`, negative, outside that range) the adapter
uses the time of the fetch ("first seen"). The `Date` header is written
by the sender and never used. Each fallback logs `info` with the code
`received_at_fallback`, the account id and the source (`first_seen`),
never a mail id or a header value.

## Retries

Idempotent calls (list, get, modify, trash, untrash, `labels.list`, token
refresh) make at most 3 attempts. The wait is `Retry-After` (seconds or an
HTTP date) when it is 30 s or less, else 1 s then 2 s. A wait over 30 s,
or the last failure, gives `Unavailable { retry_at }`. `labels.create` is
never retried: on failure the labels are listed again and the label looked
up. The code exchange is not retried either: a code is
single-use, so a transport error or a 5xx there is `Unavailable` at once. A 401 refreshes the access token once and retries once, outside the 3
attempts.

## Errors

`detail` is always a code: never a message from Google, mail content or a
secret. A body that is not JSON (an HTML page from a proxy) is mapped by
its status alone.

| Gmail answer | Error |
| --- | --- |
| 429; 403 `rateLimitExceeded`, `userRateLimitExceeded`, `RATE_LIMIT_EXCEEDED` | retried, then `Unavailable` (`gmail_rate_limited`) |
| 403 `dailyLimitExceeded`, `quotaExceeded` | `Unavailable` (`gmail_quota_exceeded`), `retry_at` from `Retry-After`, not retried |
| 500, 502, 503, 504 | retried (not on the code exchange), then `Unavailable` (`gmail_http_<status>`) |
| other 5xx | `Unavailable` (`gmail_http_<status>`), not retried |
| transport error, timeout | retried (not on the code exchange), then `Unavailable` (`gmail_unreachable`) |
| 401 | one refresh and one retry, then `Reconnect` (`gmail_unauthorized`); right after the code exchange, `Reconnect` at once |
| 403 `insufficientPermissions` or `ACCESS_TOKEN_SCOPE_INSUFFICIENT` | `Reconnect` (`gmail_insufficient_scope`) |
| 404 | `NotFound` |
| other 4xx | `Rejected` (`gmail_http_<status>` or `gmail_http_<status>_<reason>`) |
| any other status (1xx, 3xx) | `Failed` (`gmail_http_<status>`) |
| token endpoint `invalid_grant` | `Reconnect` (`gmail_invalid_grant`) |
| token endpoint 401, `invalid_client` or `unauthorized_client` | `Failed` (`gmail_oauth_client_rejected`) |
| unreadable 2xx body | `Failed` (`gmail_response_unreadable`) |
| exchange without the `gmail.modify` scope | `Rejected` (`scope_missing`) |
| exchange without a refresh token | `Rejected` (`gmail_no_refresh_token`) |
| profile without a valid address | `Failed` (`gmail_profile_unreadable`) |
| stored credentials that cannot be read, or of an unknown version | `Reconnect` (`gmail_credentials_unreadable`) |
| `api_base` that cannot hold a path | `Failed` (`gmail_base_url_invalid`) |
| mail id with characters other than letters, digits, `-` and `_` | `NotFound`, without a call |

## Testing

`tests/` runs the connector against a local `wiremock` server on
`127.0.0.1` for every Google URL, with invented response bodies in
`tests/fixtures/` (`example.com` addresses, no real mail or token) and a
fixed clock with a retry delay of 1 ms, so retries barely sleep (the
backoff test sets its own delay to measure it). No test reaches the
network or a real Google account. A test mounts the delete routes with `expect(0)` to
prove the adapter never calls them.
