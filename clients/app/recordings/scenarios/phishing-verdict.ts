import type { Page, Route } from "playwright";

import { pause, type ScenarioContext } from "../context.ts";

import { caption } from "./inbox.ts";

// Scout's read finds phishing (campbooks-cloud#440): a scam sent through an
// invoicing platform that the decide pass let through as a bill. Scout's read
// said phishing, so the reader shows the phishing warning in place of "Is it
// paid?", its links lead nowhere, and "How Campbooks decided" names Scout's
// read as the source. Needs only the Vite dev server: the browser's /bff
// calls are answered here with what the server sends once the read has
// answered (the real path is `read_message`'s tests).
//
//   pnpm --dir clients/app exec vite --port 5278
//   pnpm --dir clients record phishing-verdict --base-url http://localhost:5278
//
// `INBOX_SHOTS` saves a screenshot per step. Fictional senders on `example`
// domains only; nothing is sent.

const WORKSPACE = "0192f1a0-0000-7000-8000-000000000001";
const INBOX = "0192f1a0-0000-7000-8000-0000000000b1";
const SAM_ID = "0192f1a0-0000-7000-8000-0000000000a1";
const API = `/bff/api/v1/w/${WORKSPACE}`;
const SAM = { name: "Sam Rivera", address: "sam@example.com" };

const SCAM = "0192f1a0-0000-7000-8000-0000000000c1";
const MESSAGE = "0192f1a0-0000-7000-8000-0000000000e1";
const SUBJECT = "Keep your plan active";
const AT = "2026-10-13T02:16:00Z";
const FROM = { name: "Billing Department", address: "message-service@sender.ledgerbooks.example" };
const TEXT =
  "Hello,\n\nWe tried to process your latest subscription payment, but the card on your account did not go through. Please update your payment method here: https://short.example/x8Hq\n\nThe Billing Team";

/** The phishing warning, raised from Scout's read (`read.phishing`). */
const NEED = {
  reason: "review",
  question: "suspicious",
  trust: "sure",
  basis: "model",
  rule: "read.phishing",
  message_id: MESSAGE,
  sent_at: AT,
  quote: null,
  due_on: null,
  lapses_at: null,
  overdue: false,
  urgent: false,
};

const SUMMARY = {
  id: SCAM,
  inbox_id: INBOX,
  subject: SUBJECT,
  stream: "primary",
  stream_source: "member",
  last_message_at: AT,
  message_count: 1,
  unread_count: 1,
  starred: false,
  archived: false,
  trashed: false,
  spam: false,
  last_sent_at: null,
  sent_to: [],
  replied_since_sent: false,
  labels: [],
  suggestion: null,
  latest_from_you: false,
  latest_from: FROM,
  snippet: TEXT.replaceAll(/\s+/gu, " ").slice(0, 140),
  need: NEED,
};

const model = (
  question: string,
  value: unknown,
  confidence: number,
  threshold: number | null,
  acted: boolean,
) => ({
  question,
  value,
  source: "model",
  confidence,
  threshold,
  acted,
  reasons: [{ rule: "model.decide", evidence: "open-weight-decide" }],
});

const DETAIL = {
  conversation: SUMMARY,
  messages: [
    {
      id: MESSAGE,
      direction: "inbound",
      from: FROM,
      to: [SAM],
      cc: [],
      reply_to: [{ address: "accounts.desk@mailbox.example.net" }],
      subject: SUBJECT,
      sent_at: AT,
      read: false,
      starred: false,
      text: { content: TEXT, truncated: false },
      has_html: false,
      attachments: [],
    },
  ],
  // One answer per question, Scout's read first for `suspicious`: the
  // decide pass's coin flip (no, 0.51) stays stored, but the read's yes is
  // what acts.
  decisions: [
    model("stream", "receipts", 99, 49, true),
    model("asks_action", true, 91, 58, true),
    {
      question: "suspicious",
      value: true,
      source: "read",
      confidence: null,
      threshold: null,
      acted: true,
      reasons: [{ rule: "read.phishing", evidence: "open-weight-chat" }],
    },
    model("money", "owed", 89, null, false),
  ],
  need_summary: null,
  explain: false,
};

async function answer(route: Route): Promise<void> {
  const request = route.request();
  const url = new URL(request.url());
  const path = url.pathname;
  const json = (payload: unknown, status = 200) =>
    route.fulfill({
      status,
      contentType: status >= 400 ? "application/problem+json" : "application/json",
      body: JSON.stringify(payload),
    });
  if (path === "/bff/session") {
    return json({
      authenticated: true,
      user: { sub: "demo-account", name: SAM.name, email: SAM.address },
      expires_at: "2099-01-01T00:00:00Z",
    });
  }
  if (path === "/bff/api/v1/workspaces") {
    return json({
      workspaces: [
        {
          id: WORKSPACE,
          name: "Atelier Norte",
          kind: "business",
          accent: "business",
          role: "owner",
          created_at: "2026-09-01T09:00:00Z",
        },
      ],
    });
  }
  if (path.endsWith("/changes")) {
    return route.fulfill({
      status: 200,
      contentType: "text/event-stream",
      body: `retry: 1000\n\nevent: ready\ndata: {"cursor":"1"}\n\n`,
    });
  }
  if (path === `${API}/members`) {
    return json({
      members: [
        {
          user_id: SAM_ID,
          display_name: SAM.name,
          email: SAM.address,
          role: "owner",
          joined_at: "2026-09-01T09:00:00Z",
          you: true,
        },
      ],
    });
  }
  if (path === `${API}/inboxes`) {
    return json({
      inboxes: [
        {
          id: INBOX,
          channel: "email",
          address: SAM.address,
          display_name: SAM.name,
          role: "manager",
          read_only: false,
          unread_count: 1,
        },
      ],
    });
  }
  if (path === `${API}/streams`) {
    return json({
      streams: ["primary", "updates", "receipts", "newsletters"].map((stream) => ({
        stream,
        conversations: stream === "primary" ? 1 : 0,
        unread: stream === "primary" ? 1 : 0,
      })),
    });
  }
  if (path === `${API}/conversations`) {
    const view = url.searchParams.get("view");
    const stream = url.searchParams.get("stream");
    const inbox = (view === null || view === "inbox") && (stream === null || stream === "primary");
    return json({ conversations: inbox ? [SUMMARY] : [], next_cursor: null });
  }
  if (path === `${API}/conversations/${SCAM}`) {
    return json(DETAIL);
  }
  if (path === `${API}/conversations/${SCAM}/read`) {
    return json({ ...SUMMARY, unread_count: 0 });
  }
  if (path === `${API}/conversations/${SCAM}/rule-suggestions`) {
    return json({ shared: false, default: 0, none: null, suggestions: [] });
  }
  if (path === `${API}/drafts`) {
    return json({ drafts: [] });
  }
  if (path === `${API}/rules`) {
    return json({ rules: [] });
  }
  if (path === `${API}/labels`) {
    return json({ labels: [] });
  }
  if (path === `${API}/assistant/profile`) {
    return json({ proactivity: "ask_first", asked_at: "2026-10-01T09:00:00Z", revision: 1 });
  }
  if (path === `${API}/attention`) {
    return json({ items: [], counts: [] });
  }
  if (path === `${API}/rule-notices`) {
    return json({ notices: [] });
  }
  return json({ type: "about:blank", title: "Not in this recording", status: 404 }, 404);
}

function width(page: Page): string {
  return (page.viewportSize()?.width ?? 1440) < 768 ? "375" : "desktop";
}

export default async function phishingVerdict({ page }: ScenarioContext): Promise<void> {
  await page.route("**/bff/**", answer);
  const shots = process.env["INBOX_SHOTS"];
  const shot = async (name: string) => {
    if (shots !== undefined) {
      await page.screenshot({ path: `${shots}/${name}-${width(page)}.png`, fullPage: true });
    }
  };

  await page.goto(`/w/${WORKSPACE}/inbox/primary`);
  await page.getByRole("heading", { level: 1, name: "Primary" }).waitFor();
  await page.getByText(SUBJECT).first().waitFor();
  await caption(page, "A card-update email sent through an invoicing platform", 2600);
  await shot("01-row");

  await page.getByText(SUBJECT).first().click();
  await page.getByRole("heading", { name: SUBJECT }).waitFor();
  await caption(
    page,
    'Scout\'s read found it looks like phishing: a warning, not "Is it paid?"',
    3400,
  );
  await shot("02-warning");

  await page.getByText("How Campbooks decided").first().click();
  await pause(600);
  await caption(page, "How Campbooks decided names Scout's read as the source", 3400);
  await shot("03-how");
  await pause(800);
}
