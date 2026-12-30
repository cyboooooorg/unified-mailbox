# Tags screen

Issue: #90. The API is there since #25 (`2026-11-30-tags-design.md`); the place
in Settings was decided with the style (`2026-12-24-ui-style-design.md`). This is
client work, plus one fix of the contract: `move_to` of
`DELETE /tags/{key}` was declared in the path, though it is read in the query.

## Why

The name and the description of a tag are what Claude sorts with. Today the user
cannot change them from the app.

## Approaches

- **A. A page per tag** (chosen by the user). Room for the description, also on a
  phone with its keyboard open, and the browser's Back works. The IMAP accounts
  already work this way. The list is left while a tag is edited.
- **B. A dialog over the list.** Quicker for a colour, cramped on a phone, and a
  press outside loses the text.
- **C. The form in the row.** The list stays in sight but moves at each opening,
  and Settings becomes long.

## Settings, section "Tags"

Between Accounts and Devices:

```text
Tags
Claude picks one tag for each mail, from their names and descriptions.
A change applies to the next mails only.
● Important                                      128 mails  ›
  Asks the recipient for an action or a reply…
● Invoices                                        42 mails  ›
  Receipts, orders.
[New tag]
```

- The order of the server (creation). Each row is one link to the page of its
  tag. The description shows on two lines at most; the whole one is on the page.
- Loads on its own like the other sections, again on `tags_changed` and at each
  reconnection. A failure shows in this section only.
- "128 mails" leaves out the trash, as the server counts.

## Page of a tag

`/settings/tag?key=<key>`; without `key`, a new tag.

- **Name**, 1 to 40 characters, and **Description**, 1 to 500, both trimmed. An
  empty one, spaces included, is refused in the page with its own message.
- **Colour:** the twelve of Mailbot (`#e8590c #f59f00 #74b816 #2f9e44 #0c8599
  #1971c2 #4263eb #7048e8 #ae3ec9 #e64980 #c92a2a #868e96`), then "Other", which
  opens the browser's colour picker. Each colour has a name for a screen reader.
  A new tag starts with the first one no tag uses. A tag with another colour
  opens on "Other".
- **A default tag the user has not edited** shows its translated texts. What is
  saved equal to the translated text is sent as `null`, so that it still follows
  the language. When a default tag has a text of the user's, "Original texts"
  puts the translated ones back in the fields; "Save" keeps them.
- **The key** never changes. The page says under the name of an existing tag
  that its label in the mailboxes stays `<key>` even when it is renamed.
- **A name already shown by another tag** is refused in the page, ignoring case,
  translated names of untouched defaults included: the server compares stored
  names only, and two tags would read the same. The default names count in both
  languages, since the language can change. A name left as it was is not judged.
  The server's `tag_name_taken` shows in the same place.
- A link gives the mails of the tag in the inbox list, when it has some.
- "Cancel" and a successful save go back to the section. A failed save keeps the
  page and what was typed. While saving, a second press does nothing.
- A key that does not exist (deleted elsewhere, an old address) says so, with a
  way back. The list not loading says so, with "Try again".
- `tags_changed` does not touch what is being typed.

## Deleting

A "Delete…" button at the end of the page of a tag, not for a new tag. For
`deletable: false` (spam) it is replaced by the reason: it can be renamed, not
deleted.

It opens a dialog:

- title "Delete <name>?", text "Claude no longer picks it.";
- when it has mails, a choice "Its 42 mails go to": "No tag" first, then every
  other tag but spam, which would mark good mails as unwanted. Their old label in
  the mailbox is not removed, and the dialog says so;
- for `important`, a warning: without it, Home cannot tell what needs attention;
- "Cancel" first, with the focus, then "Delete".

A refusal (`tag_in_use`, a target deleted meanwhile) shows in the dialog, which
stays open. Success goes back to the section, with a message.

## Kept, changed and dropped from Mailbot

- Kept: the limits, the twelve colours and "Other", the first unused colour, spam
  protected, creation order.
- Changed: a deletion asks where the mails go (Mailbot left them on a dead tag);
  the name of a default can no longer be doubled; the page replaces the form
  above the list.
- Not here: sending the mails of a tag to Claude again (#49), the rules that use a
  tag (#44), the exact text Claude receives, reordering, the live preview of the
  tag (the colour chosen shows in the choice).

## Tests

Unit: what is sent (`null` for an untouched default, trimmed values), the name
clash in both languages, the first unused colour. Component: the section's
states, the form for new, default and own tags, each error, the dialog with and
without mails, for `important` and for spam. End to end, in the three browsers
and at 360 px: create, edit, delete with a target, Back, and nothing wider than
the screen.
