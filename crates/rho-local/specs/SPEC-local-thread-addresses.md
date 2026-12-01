# SPEC-local-thread-addresses: Local thread addresses

## Record justification

The address of a `🔒` local thread and of each of its entries is minted
by `rho_dealer::Address::note`, kept as text in every device's ledger
entries and, for the entry a `🔒` Draft edits, in the device's draft
copy (`rho_chat::cache`), and read back by the local threads
(`rho_local::LocalThreadId`, `rho_local::EntryId`), the dealer, the
window's `Places` and the thread screen, so no one of them owns its form.

## Contract

- A local thread is `note:<id>`, where `<id>` is the UUID its root note
  was minted under in its simple form: 32 lowercase hex digits, no
  hyphens. Each entry is the address of its own note in the same form;
  the root's first entry is the root, so it has the thread's address.
- That form is the only one. The same UUID written any other way is not
  the thread's address and opens nothing, so one thread has one key in
  the ledger, among recent places and in `find`.
- An id is minted once, by the device that begins the thread or adds the
  entry, and never changes. An entry's text and the thread it is in are
  said about its address; editing it never mints a new one.
- Every note older builds kept is a local thread under its own address,
  so the facts said on it (its text, its reminder, done, mute) are the
  thread's. Entries written before rho2 already use this form, and must
  keep reading. So must the `label:<id>` addresses older builds minted for
  labels: they still read as addresses, of a kind no system opens.
