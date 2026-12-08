## 1. Design system

- [x] 1.1 `MessageCard`: `address` after the name, `replies` line under the recipients (CSS Module, tokens only)
- [x] 1.2 Stories: with address, Reply-To elsewhere, a long unbroken address
- [x] 1.3 Tests: the address and the replies line render, and are absent when not given

## 2. Reader

- [x] 2.1 `model.ts`: `senderAddress` (the address when the name is not it) and `replyElsewhere` (Reply-To addresses on another domain), with unit tests
- [x] 2.2 `ThreadMessage` passes both for messages from others (not "You")
- [x] 2.3 `reader.repliesGo` in en, pt-PT, es-ES and fr
- [x] 2.4 Reader test: a message with a Reply-To elsewhere shows the address and where replies go

## 3. Last

- [x] 3.1 Changelog entry file
- [x] 3.2 Client gates green (lint, typecheck, test, deps, deadcode, i18n, Storybook with axe)
- [x] 3.3 Checked at 375px and desktop; recording in the PR
