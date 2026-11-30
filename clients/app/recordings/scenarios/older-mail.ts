import type { ScenarioContext } from "../context.ts";

import { caption } from "./inbox.ts";

// A mailbox reads its whole history (campbooks-cloud#433): Settings →
// Mailboxes shows how many older messages are stored and how far back, then
// that it is done, and the paused state when the disk is nearly full. In
// Storybook with demo data only.
//   pnpm --dir clients storybook
//   pnpm --dir clients record older-mail --base-url http://localhost:6006
const story = (id: string) => `/iframe.html?id=screens-mailboxes--${id}&viewMode=story`;

export default async function olderMail({ page }: ScenarioContext): Promise<void> {
  await page.goto(story("reading-older-mail-advancing"));
  await page.getByText(/^Reading older mail… 1,200 messages so far/u).waitFor();
  await caption(page, "A mailbox reads the mail from before it was connected", 2600);
  await page.getByText(/^Reading older mail… 5,800 messages so far/u).waitFor({ timeout: 20_000 });
  await caption(page, "The count and how far back it has got keep moving", 2400);
  await page.getByText(/^Reading older mail… 18,450 messages so far/u).waitFor({ timeout: 40_000 });
  await caption(page, "It is stored and searchable, and nothing more is done with it", 2800);
  await page.getByText("All older mail is here, back to March 2022").waitFor({ timeout: 20_000 });
  await caption(page, "Then it says all of it is here", 2400);

  await page.goto(story("older-mail-paused"));
  await page.getByText(/^Older mail is paused: the disk is nearly full/u).waitFor();
  await caption(page, "When the disk is nearly full it pauses, and says so", 3000);
}
