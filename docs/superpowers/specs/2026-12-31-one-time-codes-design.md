# One-time codes

Issue: #202. Place on Home and highlighter:
[UI style](2026-12-24-ui-style-design.md), section "Home". Mailbot has no such
feature: nothing is ported.

## Intent

Sign in somewhere, open the app, copy the code, go back. The mail is not
opened, and the code is there while it still works.

Goals:

- A code shows within seconds of its mail reaching the mailbox, whatever Claude
  is doing: busy, paused, out of budget.
- The code shown is the right one. When the rules hesitate, nothing shows: the
  mail is in the inbox all the same.

Not here: codes sent by text message, a notification (#53), sign-in links,
filling the code in another app, deleting the mail once the code is used.

Failures to avoid: an order number shown as a code, a code of a stranger's mail
shown as expected, a code kept after its use for others to read.

## Approaches

- **Rules, on arrival, before Claude** (chosen by the owner). Fast, and
  independent of Claude. An unusual wording is missed.
- **Rules on the stored mails.** Simpler, but a mail is stored only once Claude
  has answered, and not at all during a pause.
- **Claude extracts it.** Understands any wording, but is the slowest, and
  gives nothing during a pause.

## Which mails

A mail gives a code when all of these hold, at the moment the sync reads it:

- it is in the inbox, not in the junk;
- its sender passed DMARC. The code of a badly configured site does not show:
  accepted by the owner;
- it was received less than 15 minutes ago;
- the rules below find one code.

While Claude is paused, the sync processes no mail, but it still reads the
newest of the inbox for their codes: ten a pass at most, each once, up to the
first that is too old.

Dry-run changes nothing here: nothing is done in the mailbox.

## Finding the code

A pure function of `domain`, `one_time_code(subject, body)`. It reads the
first 500 characters of the subject, then the first 5,000 of the text.

1. **A phrase says that there is a code**, in English or French, whatever the
   case, the accents and the kind of apostrophe:
   - "verification code", "security code", "one-time code", "one-time passcode",
     "one-time password", "login code", "log-in code", "sign-in code",
     "confirmation code", "access code", "authentication code", "OTP";
   - "code de vérification", "code de sécurité", "code à usage unique", "mot de
     passe à usage unique", "code de connexion", "code de confirmation", "code
     d'accès", "code de validation", "code d'authentification";
   - "your code" and "votre code". Shops write them too ("your code SAVE2026"):
     only digits are a code then, and nothing may stand between the two.

   Without one, there is no code. The lists are constants: a language is added
   there. "Passcode" alone is left out: a meeting has one.
2. **Candidates** are whole words, bounded by neither a letter nor a digit:
   - 4 to 8 digits, or two groups of 3 or 4 digits split by one space or one
     hyphen (`123 456`);
   - the same after one letter and a hyphen (`G-123456`): the letter is not part
     of the code;
   - 6 to 10 capitals and digits, with at least one of each (`7KQ2MX`), or two
     such groups of 3 to 5 split by a hyphen, kept as written.
3. **Left out**: what is part of an address (web or mail), an amount or a
   percentage, a date or an hour, a phone number, a number longer than the
   above, the end of a hidden number (`**** 4821`, `XXXX4821`), a year (1900 to
   2099) unless the phrase leads straight to it ("your code is 2026"), and what
   follows, on its line, a word that names another number: number, no., ID,
   order, invoice, reference, customer, account, ticket, case, postal, zip,
   promo, discount, coupon, voucher, "ending in"; numéro, identifiant, commande,
   facture, référence, client, compte, dossier, réduction, barre, "terminant
   par".
4. **The choice**. The sentence must say that the number is the code: being near
   is not enough, as an amount or the end of a card number often is nearer. For
   each phrase, the first of these:
   - the candidate it leads straight to: "your login code is 123456", "login
     code: 123456";
   - the one before it, tied to it: "123456 is your verification code", "use
     123456 as your login code";
   - the one its sentence introduces, within 80 characters: "your login code for
     Example is 123456";
   - one alone on its line, within 200 characters;
   - else, unsure, 6 digits or more between two sentences, within 200
     characters: the text made from HTML has few lines.

   A sure code wins over an unsure one. When two remain, there is none.

The code copied has neither space nor hyphen between digits. The screen may
split it to be read.

## Keeping it

In memory, in the server, by account and mail. Nothing is written in the
database: the text of the mail already is, and a code is worthless in 15
minutes. A restart forgets the codes of the mails already stored; those that
wait for Claude are read again at the next pass, and so are their codes.

- A code leaves 15 minutes after its mail was received. A mail dated in the
  future counts from the moment it was read.
- Until its mail is stored, a code leaves when a whole listing of the inbox no
  longer has the mail.
- Once its mail is stored, the code follows it: it no longer shows when the mail
  is flagged as phishing or tagged `spam`, or is in the junk or the trash. An
  archived mail keeps its code.
- Removing the account removes its codes.
- At most 20 are kept, the newest.

A code found is never written in a log or an error; the type that holds it hides
it in its `Debug`. The mail itself is kept like any other, its subject in the
audit log included.

## API

`GET /api/v1/codes`: `{ "items": [...] }`, newest first. Each has `code`,
`sender`, `sender_name`, `account_id`, `received_at`, `expires_at`, and
`mail_id`, `null` until the mail is stored. As everywhere, `no-store` and a
device token.

An event, `codes_changed`, says that a code came. The other changes come with
`mails_changed`, or with the `sync_changed` that ends a pass when the mail was
not stored yet.

## Seeing the mail sooner

The sync polls every `POLL_INTERVAL`, a minute by default. While Home is on
screen, it polls every 15 seconds:

- `POST /api/v1/sync/watch` (204) says that someone waits for a mail. It holds
  for 90 seconds, and wakes the loop when the next cycle is more than 15
  seconds away. Home sends it when it is shown, then every minute, and stops when
  it is hidden or left.
- It makes no job, unlike `POST /api/v1/sync`: there is nothing to follow.
- The pause of the sync wins, and so does the time a provider asked to wait. A
  `POLL_INTERVAL` of 15 stays as it is.

What is left: a cycle under way ends before the next one starts, so a mail that
Claude takes long to read delays the one that comes after it.

## On Home

Above the warnings, one block for each code:

- the code, large, on the highlighter (`--hl`), split in two when it has 6 or 8
  digits;
- the sender's name, always with the domain of the address, and the hour: DMARC
  proves the address, not the name;
- a "Copy" button, which says "Copied". When the browser refuses, the code is
  selected instead;
- the block's text opens the mail, once it has an id.

The code is plain text, never a link. It is loaded apart from the rest of Home:
when one fails, the other still shows, and no error is told for the codes alone.
It leaves the screen at `expires_at`, without a request. A code that comes while
Home is open is announced to screen readers with its sender, once.

On a phone, the button is 44 px high.

## Tests

- `domain`: a table of invented mails, in both languages, for each form, each
  exclusion and each choice above, and a text of 5,000 characters read in linear
  time.
- `application`: before Claude is asked, and while it is paused; each condition
  of "Which mails"; each reason to leave; the pace of the loop with a watch,
  without, paused, and after 90 seconds.
- `http`: the routes, the event, a code without a mail id.
- Client: the block, the copy and its refusal, the expiry, the announcement, the
  watch sent and stopped, Home without codes unchanged.
- The real server, with the Gmail and Outlook test accounts and invented mails:
  the time from the sending to the screen. Mails sent by these accounts to each
  other pass DMARC or not depending on the provider: checked first.

## Pull requests

1. Server: finding, keeping, the two routes, the event.
2. Home, with captures shown first.
