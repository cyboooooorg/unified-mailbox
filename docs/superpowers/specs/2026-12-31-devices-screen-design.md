# Revoke a device and pair another from Settings: design

Issue: #205. Part of #5. Mailbot has no devices: there is nothing to port.

## Goal

From Settings, Devices: see which devices reach the server, cut one off, and add
one without access to the server.

## The list

- A row: the name, "This device" on the current one or, for the others, when it
  was last seen ("Seen 3 minutes ago", "Never seen"), and a "Revoke" button.
  The current one needs no time: it is being used.
- The time ages on screen, as in Accounts. No event says that a device was seen
  again, so the list is also loaded again each minute while Settings is open and
  the page visible, and when the page becomes visible again.
- The current device comes first, the others in the order of the server.
- Names are written by people: they are shown without bidirectional marks and
  isolated (`src/lib/i18n/bidi.ts`).

## Revoke

A dialog asks first; Cancel has the focus.

- Another device: "It loses its access at once. To come back, it must be paired
  again."
- The current device, which may revoke itself: "This browser loses its access at
  once and goes back to the pairing page. To come back, it needs a code."
- When the current device is the only one left, the dialog adds that the next
  code can only be made on the server, with `unified-mailbox pair-code`.

After it: a message, and the list loads again. A `404` means another device did
it: the same as a success. Revoking the current device signs it out at once,
without waiting for the stream. A failure is said in the dialog while it is
open, else under the list.

A revoked device must not come back with a code it made: in the transaction
of the revocation, the server deletes the unused codes that device made, and a
code whose maker is revoked is refused, which covers one stored by a request
let in just before. The codes of other devices and of the command line stay.

## Pair a device

A button "Pair a device" under the list asks for a code
(`POST /devices/pairing-codes`) and shows it in a dialog:

- what to do: open the address of this app on the other device and type the code
  there. The address is the page's own origin;
- the code, large, in characters of equal width, and selectable;
- "Works once, until 14:32": the time of day, not a countdown, which would be
  read aloud again and again;
- the browser's clock may be far from the server's: the code lasts `expires_at`
  minus the `Date` of the answer (minus the browser's time without one), counted
  from the browser's time, and the time shown is that local one;
- once it has expired: the code goes away, a sentence says so, and a button makes
  a new one;
- when a device is paired meanwhile, the dialog closes and a message names it.

The code is a secret: it lives in the memory of the dialog only. It is not
stored, not logged, not put in an address, and forgotten when the dialog closes.
Closing the dialog does not cancel the code, which the server has no way to do:
the dialog says until when it works.

An answer that comes after the dialog was closed is dropped.

## A new event

`device_paired { device_id }`, published by the server when a code is redeemed.
Without it an open list never shows a new device, which also matters on the
other devices: someone else pairing one must be seen. Every connected device
gets it; the client loads the list again. An older client ignores a type it does
not know.

- Approach not taken: the client asks for the list every few seconds while the
  dialog is open. No server change, but it only helps that dialog.

The dialog closes for the `device_paired` of a device that is not in the list it
knew. With two codes shown on two devices at once, either pairing closes both
dialogs: harmless, since the message names the device and the code still works.

## Not here

- Renaming a device, or a QR code: not asked for.
- Cancelling a code: the server has no route for it.
