- **Dependencies with published security fixes are updated.** The mail library (lettre 0.11.26)
  no longer lets line breaks in an address or a header name add SMTP commands or headers, and
  the email sanitiser (ammonia 4.2.7) closes a script hole in MathML that Campbooks' own rules
  already blocked (RUSTSEC-2026-0716). serde, Vite and parse5 move to their fixed releases too;
  the last two are only used in development and tests.
- **Scout's sorting model image moves to Transformers 5.25.0.** It fixes a hole in the
  `transformers serve` command (Dependabot 44), which the image never runs. tokenizers 0.23.3
  and huggingface_hub 2.7.0 come with it.
- **The server image runs on a patched Debian 13 base.** It brings the fixed glibc and OpenSSL
  (CVE-2026-136270, CVE-2026-84782). Self-hosters get it by pulling the new image.
