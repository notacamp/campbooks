- **Your mailbox keeps its whole history, not only the last 90 days.** Once a Gmail or Zoho
  Mail mailbox has read its recent mail, Campbooks reads everything older, newest first, in the
  background: a mailbox connected before gets the rest once, a new one gets it right after its
  first sync. Older mail is stored, threaded and searchable, so a policy from February turns up
  in search and in a person's history; it is never analysed, never turns into tasks or
  events, and never appears on Home. The mailbox in Settings says how far back it has got
  ("Reading older mail… 18,450 messages so far, back to March 2022"). It reads below live
  sync, within each provider's request limits, and pauses (saying so) while the disk is nearly
  full. Self-hosters can set `CAMPBOOKS_CONNECTORS__HISTORY__ENABLED`, `…__DAYS` (unset or `all`:
  everything), `…__PAGES_PER_RUN`, `…__INTERVAL_SECONDS`, `…__MIN_FREE_GIB` (default 10) and
  `…__FREE_SPACE_PATHS`; a value that is not usable is ignored with a warning in the log. IMAP
  and Microsoft 365 mailboxes keep reading their recent window for now.
