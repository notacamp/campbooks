## ADDED Requirements

### Requirement: Who sent it and where replies go
Each open message from someone other than the inbox SHALL show its
sender's address after the display name, unless the display name is that
address (then the address shows once). When the message's Reply-To names an
address whose domain is neither the sender's domain nor a parent or
subdomain of it, the message SHALL also say "Replies go to" and every
Reply-To address, under its recipients, in a neutral tone. Addresses SHALL
be isolated from the text around them and SHALL wrap rather than widen the
reader, at 375px and on desktop, in all four locales. Folded messages and
messages the inbox sent are unchanged.

#### Scenario: Mail sent through a platform with replies elsewhere
- **WHEN** the member opens a message from "Billing Department" <message-service@sender.ledgerbooks.example> whose Reply-To is accounts.desk@mailbox.example.net
- **THEN** the header shows "Billing Department" followed by message-service@sender.ledgerbooks.example, and a line under the recipients says "Replies go to accounts.desk@mailbox.example.net"

#### Scenario: A Reply-To on the sender's own domain
- **WHEN** the member opens a newsletter from news@weeklybrief.example.com whose Reply-To is editor@weeklybrief.example.com
- **THEN** the header shows the name and address, and no "Replies go to" line

#### Scenario: A sender with no display name
- **WHEN** the member opens a message from invoices@harbourlane.example with no display name
- **THEN** the header shows invoices@harbourlane.example once

#### Scenario: A long address on a phone
- **WHEN** the member opens, at 375px, a message whose sender address has no break and is wider than the reader
- **THEN** the address wraps inside the reader and the page does not scroll sideways
