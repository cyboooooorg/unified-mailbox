# outlook

The mail adapter over Microsoft Graph, for Outlook.com, Hotmail and
Microsoft 365 mailboxes. It implements `ports::MailConnector` (opens a
mailbox for an account) and `ports::OAuthConnector` (builds the consent
URL, exchanges the authorization code, forgets a grant), and the
`MailProvider` it opens: `list`, `fetch`, `fetch_html`, `attachments`,
`attachment`, `locate`, `inventory`, `tagged`, `locked_ids`, `folders`, `move_to`, `set_tag`, `set_locked` and
`set_read`.

## Prerequisites

A Microsoft Entra app registration with a "Web" redirect URI, a client
secret and the delegated Graph permissions (see "Connect Outlook" in the
root README). The crate reads no file and no environment variable: `app`
passes the configuration down. The caller provides a Tokio runtime.

## Usage

```rust
use outlook::REDIRECT_PATH;

// let connector = OutlookConnector::new(config, clock)?;
// let provider = connector.open(account, credentials, sink).await?;
assert_eq!(REDIRECT_PATH, "/oauth/microsoft/callback");
```

`app` builds one `OutlookConnector`, wraps it in an `Arc` and registers
it as both the `connector` and the `oauth` of `ProviderKind::Outlook`.
The connector holds one HTTP client and the tokens of every account it
serves. `open` makes no network call.

## Configuration

`OutlookConfig` is built once by `app` (variables `MS_CLIENT_ID`,
`MS_CLIENT_SECRET` and `BASE_URL`) and passed down as values:

| Field | Meaning | Default |
| --- | --- | --- |
| `client_id` | application (client) ID of the registration | none |
| `client_secret` | `Secret`; `Debug` never shows it | none |
| `redirect_uri` | `BASE_URL` plus `REDIRECT_PATH` | none |
| `api_base` | Graph API root | `https://graph.microsoft.com/v1.0/` |
| `authorize_url` | consent screen, `common` authority | Microsoft's |
| `token_url` | code exchange and refresh, `common` authority | Microsoft's |
| `timeout` | per request | 30 s |
| `images_timeout` | for the inline images of one mail (`ports::INLINE_IMAGES_TIMEOUT`) | 10 s |
| `retry_delay` | first wait before a retry | 1 s |

`OutlookConfig::new` fills every field but the first three. The client
secret, the tokens, the authorization code, the `state` and the PKCE
verifier are never logged, never in an error `detail` and never in a
`Debug` output.

## OAuth flow

1. The account use cases build the consent URL with `authorize_url`, a
   random `state` and a PKCE (`S256`) challenge. The scopes are
   `offline_access User.Read Mail.ReadWrite Mail.Send`.
2. Microsoft redirects to `{BASE_URL}/oauth/microsoft/callback`;
   `FinishConnect` checks `state` and calls `exchange`, which is sent
   once: a code is single-use. Without `Mail.ReadWrite` the exchange is
   `Rejected` (`scope_missing`), without a refresh token `Rejected`
   (`outlook_no_refresh_token`). `Mail.Send` is optional.
3. The account's address is `mail` of `GET me`, else
   `userPrincipalName`; with neither, `Rejected`
   (`outlook_address_missing`).
4. `revoke` forgets the cached tokens and calls nobody: Microsoft has no
   endpoint to revoke one delegated grant.

## Refresh tokens

The stored credentials are versioned JSON: the refresh token and the
granted scopes. The access token lives in memory only.

Microsoft returns a new refresh token on each refresh, and each one
expires 90 days after it was issued. The adapter writes the new one back
through the `CredentialsSink` given to `open`, so an account stays
connected as long as it syncs; one left unused for 90 days must be
connected again.

- A failed write does not fail the call. It is logged as
  `outlook_credentials_not_stored` and tried again at the next refresh.
- The database replaces only the value the adapter last knew to be there,
  so a late refresh never undoes a reconnection or a removal.
- One slot per account is shared by the passes that run at once, so a
  single refresh is in flight. `open` with an older token of the same
  grant keeps the slot; a new grant (a reconnection) replaces it.
- A refresh refused with `invalid_grant` (expired token, consent
  withdrawn) gives `Reconnect`.
- A `Reconnect` names the credentials it is about (`refused`): those of the
  refused token's grant, as last known to be stored, which a rotation may
  have replaced since `open`. A slot another pass has emptied names none:
  the caller then clears nothing, and the next `open` starts from the
  database.

## Ids

Every Graph request sends `Prefer: IdType="ImmutableId"`, so a mail keeps
its id when it moves between folders of the same mailbox. An id still
changes on a move to an archive mailbox or an export and re-import, and
Microsoft does not say whether personal accounts support immutable ids;
tried on one, a mail kept its id when moved to the archive and back.
The `Message-ID` header (`internetMessageId`) is therefore the fallback:
when `locate` gets a 404 for the id, it looks the key up.

- Drafts and mails in excluded folders are ignored.
- A mail sent to oneself exists twice: the copy outside Sent is taken.
- Several candidates left: `Failed` (`outlook_key_ambiguous`), never
  `NotFound`, so the mail is not taken for gone.
- A filter Graph refuses: `Failed` (`outlook_key_filter_refused`).

A listing may show a stored mail under a new id. The sync looks the
stored id up before it takes the listed one, because the listed mail may
be another copy: one more request per mail whose id changed.

## Folders and categories

`inbox`, `archive`, `junkemail`, `deleteditems` and `sentitems` are the
matching locations; a subfolder of junk, trash or Sent takes its
parent's. `drafts`, `outbox`, `conversationhistory`, `syncissues` and
their subfolders hold no mail of the mailbox. Any other folder is
`Folder(path)`, the display names joined with `/`; a `/` inside a name
becomes `∕` (U+2215). The tree is read 10 levels deep: a mail deeper
than that is `Rejected` (`outlook_folder_unknown`).

A tag is the category `Mailbot: <key>` and the lock
`Mailbot: Verrouillé`, matched whatever the case. Other categories are
the user's.

`set_tag` and `set_locked` read the categories of the mail, keep every
category that is not theirs, in order, and `PATCH` the list only when it
changes. A tag or a lock held in another case, or twice, is rewritten
once in the right form. An answer without a readable list is `Failed`
(`outlook_response_unreadable`) and nothing is written. `set_read` sends
`isRead` without reading the mail first. `set_tag_many` writes one mail
at a time.

## Moves

`move_to` sends `POST me/messages/{id}/move` and returns the id in the
answer. The destination is `inbox`, `archive`, `junkemail` or
`deleteditems`, or the id of a user folder. Trash is a move to
`deleteditems`: the adapter deletes nothing. A move to where `from` says
the mail already is sends nothing.

A folder path is matched as `folders` lists it: names trimmed, `∕` for a
`/` inside a name, case ignored. Of several folders sharing a path, the
first listed is taken. Missing levels are created, each named after the
path's level; a 409 (created meanwhile) reads the tree again and uses that
folder.

When Graph answers that the destination folder of a path is gone
(`ErrorFolderNotFound`, `ErrorToFolderNotFound` or
`ErrorInvalidIdMalformed`), nothing was moved: the tree is read again, the
folder found or created again, and the move sent once more.

Some paths are refused, as `Rejected`:

- `outlook_folder_reserved`: the path names no folder that reads back as
  that path (the inbox, archive, junk, deleted items or sent folder, a
  subfolder of the last three, an excluded folder such as drafts or one of
  its subfolders), or a level is missing under an excluded folder, junk,
  trash or sent. A path through the inbox or the archive, `Inbox/New`, is
  fine.
- `outlook_folder_too_deep`: more than 10 levels, which would not be read
  back.
- `outlook_folder_unknown`: the parent of a folder to create is gone.

A missing destination folder is `Rejected`
(`outlook_http_404_ErrorFolderNotFound`,
`outlook_http_404_ErrorToFolderNotFound` or
`outlook_http_400_ErrorInvalidIdMalformed`), never `NotFound`, which would
take the mail for gone.

## Listings

- `list` reads one folder since a date, newest first, with the read state
  and the `Message-ID` of each mail.
- `inventory(limit)` lists every message of the mailbox with its folder.
  `limit` counts the items read, dropped ones included; a cut listing
  clears all three completeness flags. A mail in a folder that stays
  unknown has no location: the sync keeps its stored place, the history
  leaves it out, and the warning `outlook_inventory_folder_unknown` gives
  the number of such mails. The other locations stay reliable.
- `tagged` lists one category per key and `locked_ids` the lock category,
  at most 1,000,000 ids each call; a cut sets `complete: false` and logs
  `outlook_category_listing_cut`, without mail ids.

A next page link is followed only on the origin of `api_base`
(`outlook_next_link_refused`).

## HTML of a mail

`fetch_html` asks for the body without the text preference, so Graph sends
HTML; `None` when it says the body is text. Only when the HTML holds
`cid:` are the attachments listed, whatever `hasAttachments` says (it
leaves inline ones out), and those the HTML names read one by one. Graph's
`size` is about 200 bytes above the content.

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

`attachments` lists the attachments of a mail, every page, 1,000 at most,
whatever `hasAttachments` says. A `fileAttachment` is a file, an
`itemAttachment` (a mail, an event, a contact) a `message/rfc822`, and a
`referenceAttachment` a link to a file kept elsewhere, which cannot be
downloaded. The size is Graph's, about 200 bytes above the content. The
body is read, as for `fetch_html`, only when an attachment has a
`contentId`, to tell the images it refers to (`isInline` is not trusted);
when it cannot be read, none is. Refused credentials or a mail gone fail the
call.

`attachment` asks `/attachments/{id}/$value` for the raw bytes and reads no
further than the most bytes asked for (`TooLarge`). It has 2 minutes
instead of the 30 s of the other calls, and their retries, token and errors.
A 404 is `Gone` when the mail is still there, else `NotFound`.

## Reception date

`received_at` is Graph's `receivedDateTime` when it is plausible (from
2000-01-01 up to one day ahead of the clock), else the time of the fetch.
The `Date` header is written by the sender and never used.

## Retries

A call makes at most 3 attempts, and only when it may safely be sent
again: reads, `PATCH` and token refresh after any transient failure (the
category `PATCH`, which replaces the whole list, only after reading the
list again, both within the same 3 attempts); a
move and a folder creation after a 429 only, as the answer may otherwise
be lost after Microsoft acted. The code exchange is sent once. The wait
is `Retry-After` (seconds or an HTTP date) when it is 30 s or less, else
1 s then 2 s. A longer `Retry-After`, or the last failure, gives
`Unavailable { retry_at }`. A 401 refreshes the access token and retries
once.

## Errors

`detail` is always a code: the message of a Graph answer is never read.

| Microsoft answer | Error |
| --- | --- |
| 429 | retried, then `Unavailable` (`outlook_throttled`) |
| 500, 502, 503, 504 | retried (not on a `POST` to Graph or the code exchange), then `Unavailable` (`outlook_http_<status>`) |
| other 5xx | `Unavailable` (`outlook_http_<status>`), not retried |
| transport error, timeout | retried (not on a `POST` to Graph or the code exchange), then `Unavailable` (`outlook_unreachable`) |
| second 401 | `Reconnect` (`outlook_unauthorized`) |
| 403 `Authorization_RequestDenied`, or any 403 on `me` at connection | `Reconnect` (`outlook_insufficient_scope`) |
| 404 `ErrorFolderNotFound`, `ErrorToFolderNotFound` | `Rejected` (`outlook_http_404_<code>`) |
| other 404, `ErrorItemNotFound` | `NotFound` |
| `MailboxNotEnabledForRESTAPI`, `MailboxNotSupported` | `Rejected` (`outlook_mailbox_unsupported`) |
| other 4xx | `Rejected` (`outlook_http_<status>` or `outlook_http_<status>_<code>`) |
| any other status | `Failed` (`outlook_http_<status>`) |
| token endpoint `invalid_grant`, `interaction_required`, `consent_required` | `Reconnect` (`outlook_invalid_grant`) |
| token endpoint 401, `invalid_client`, `unauthorized_client` | `Failed` (`outlook_oauth_client_rejected`) |
| unreadable 2xx body | `Failed` (`outlook_response_unreadable`) |
| stored credentials unreadable or of an unknown version | `Reconnect` (`outlook_credentials_unreadable`) |

## Testing

`tests/` and the unit tests run the adapter against a local `wiremock`
server, with invented response bodies (`example.com` addresses, no real
mail or token), a fixed clock and a retry delay of 1 ms. No test reaches
the network or a real Microsoft account. The adapter sends no `DELETE`.
