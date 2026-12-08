## Context

`ThreadMessage` passes `displayName(message.from)` to `MessageCard`, which
renders it as the header's bold name. `MessageView` already has
`from.address` and `reply_to` (a list of addresses).

## Decisions

### Where the address goes

Inside the header's name element, after the name, as its own span (regular
weight, `--text-sm`, tertiary), isolated with `<bdi>` so a right-to-left
display name cannot reorder it. The span is an inline block: when the
address does not fit beside the name it moves whole onto the next line, and
the time keeps its place on the right. A line may break inside an address
only after its `@` or before a dot (`<wbr>`), with `overflow-wrap: anywhere`
as the last resort, so nothing scrolls sideways at 375px. The avatar's
accessible name stays the display name.

It is shown whenever the display name is not the address itself (compared
without regard to case or surrounding spaces). A display name that *looks*
like an address but is another one ("support@bank.example" <x@other.example>)
therefore shows both, which is the point.

### When "Replies go to" shows

When at least one Reply-To address has a domain that is neither the
sender's domain nor a parent or subdomain of it (`sender.ledger.example`
and `ledger.example` are the same sender; `ledger.example` and
`mailbox.example.net` are not). The line lists every Reply-To address.

The client has no Public Suffix List, so it cannot tell that
`mail.brand.example` and `support.brand.example` share an organisation; in
that case the line shows. That errs towards showing a true fact, never
towards hiding one. The server's `Facts::reply_elsewhere` (what the model is
told) uses the registrable domain; the two may differ on such sibling
subdomains, and that is acceptable for a line that only informs.

### Tone

Neutral (`--text-secondary`), not the warning tone: the owner chose this in
the prototype review, because honest invoicing and helpdesk mail does the
same thing.

## Risks

- One more line on some messages. It appears only for a Reply-To elsewhere,
  which is rare in person-to-person mail.
