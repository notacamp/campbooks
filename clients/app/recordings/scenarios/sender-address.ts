import type { Page, Route } from "playwright";

import { pause, type ScenarioContext } from "../context.ts";

import { caption } from "./inbox.ts";

// The reader says who sent a message and where replies go
// (campbooks-cloud#439): the sender's address after the name, and "Replies go
// to …" when the Reply-To is on another domain. Needs only the Vite dev
// server: the browser's /bff calls are answered here with a fictional
// workspace (the API already carried both addresses).
//
//   pnpm --dir clients/app exec vite --port 5277
//   pnpm --dir clients record sender-address --base-url http://localhost:5277
//
// `INBOX_SHOTS` saves a screenshot per step. Fictional senders on `example`
// domains only; nothing is sent.

const WORKSPACE = "0192f1a0-0000-7000-8000-000000000001";
const INBOX = "0192f1a0-0000-7000-8000-0000000000b1";
const SAM_ID = "0192f1a0-0000-7000-8000-0000000000a1";
const API = `/bff/api/v1/w/${WORKSPACE}`;
const SAM = { name: "Sam Rivera", address: "sam@example.com" };

interface Mail {
  id: string;
  message: string;
  subject: string;
  from: { name: string; address: string };
  replyTo: string[];
  text: string;
  at: string;
}

const PLATFORM: Mail = {
  id: "0192f1a0-0000-7000-8000-0000000000c1",
  message: "0192f1a0-0000-7000-8000-0000000000e1",
  subject: "Keep your plan active",
  from: { name: "Billing Department", address: "message-service@sender.ledgerbooks.example" },
  replyTo: ["accounts.desk@mailbox.example.net"],
  text: "Hello,\n\nWe tried to process your latest subscription payment, but the card on your account did not go through. Please update your payment method to keep your services running.\n\nThe Billing Team",
  at: "2026-10-13T02:16:00Z",
};

const NEWSLETTER: Mail = {
  id: "0192f1a0-0000-7000-8000-0000000000c2",
  message: "0192f1a0-0000-7000-8000-0000000000e2",
  subject: "This week: books off spreadsheets",
  from: { name: "The Weekly Brief", address: "news@weeklybrief.example.com" },
  replyTo: ["editor@weeklybrief.example.com"],
  text: "This week: three small teams that moved their books off spreadsheets, and what they kept.",
  at: "2026-10-12T08:00:00Z",
};

const PERSON: Mail = {
  id: "0192f1a0-0000-7000-8000-0000000000c3",
  message: "0192f1a0-0000-7000-8000-0000000000e3",
  subject: "Figures for the board",
  from: { name: "Marta Ferreira", address: "marta@example.com" },
  replyTo: [],
  text: "Hi Sam, the figures for the board are in the folder. Could you check the two lines in yellow before Thursday?",
  at: "2026-10-11T09:00:00Z",
};

const MAILS = [PLATFORM, NEWSLETTER, PERSON];

function summary(mail: Mail) {
  return {
    id: mail.id,
    inbox_id: INBOX,
    subject: mail.subject,
    stream: "primary",
    stream_source: "default",
    last_message_at: mail.at,
    message_count: 1,
    unread_count: 0,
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
    latest_from: mail.from,
    snippet: mail.text.replaceAll(/\s+/gu, " ").slice(0, 140),
  };
}

function detail(mail: Mail) {
  return {
    conversation: summary(mail),
    messages: [
      {
        id: mail.message,
        direction: "inbound",
        from: mail.from,
        to: [SAM],
        cc: [],
        reply_to: mail.replyTo.map((address) => ({ address })),
        subject: mail.subject,
        sent_at: mail.at,
        read: true,
        starred: false,
        text: { content: mail.text, truncated: false },
        has_html: false,
        attachments: [],
      },
    ],
    decisions: [],
  };
}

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
          unread_count: 0,
        },
      ],
    });
  }
  if (path === `${API}/streams`) {
    return json({
      streams: ["primary", "updates", "receipts", "newsletters"].map((stream) => ({
        stream,
        conversations: stream === "primary" ? MAILS.length : 0,
        unread: 0,
      })),
    });
  }
  if (path === `${API}/conversations`) {
    const primary =
      url.searchParams.get("view") === null || url.searchParams.get("view") === "inbox";
    const stream = url.searchParams.get("stream");
    const list = primary && (stream === null || stream === "primary") ? MAILS.map(summary) : [];
    return json({ conversations: list, next_cursor: null });
  }
  for (const mail of MAILS) {
    if (path === `${API}/conversations/${mail.id}`) {
      return json(detail(mail));
    }
    if (path === `${API}/conversations/${mail.id}/read`) {
      return json(summary(mail));
    }
    if (path === `${API}/conversations/${mail.id}/rule-suggestions`) {
      return json({ shared: false, default: 0, none: null, suggestions: [] });
    }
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

/** Open a conversation from Primary and wait for its reader. */
async function open(page: Page, mail: Mail): Promise<void> {
  await page.goto(`/w/${WORKSPACE}/inbox/primary`);
  await page.getByRole("heading", { level: 1, name: "Primary" }).waitFor();
  await page.getByText(mail.subject).first().click();
  await page.getByRole("heading", { name: mail.subject }).waitFor();
  await page.getByRole("article").first().waitFor();
}

export default async function senderAddress({ page }: ScenarioContext): Promise<void> {
  await page.route("**/bff/**", answer);
  const shots = process.env["INBOX_SHOTS"];
  const width = (page.viewportSize()?.width ?? 1440) < 768 ? "375" : "desktop";
  const shot = async (name: string) => {
    if (shots !== undefined) {
      await page.screenshot({ path: `${shots}/${name}-${width}.png` });
    }
  };

  await open(page, PLATFORM);
  await shot("01-replies-elsewhere");
  await caption(page, "Each message shows the sender's address after the name", 3000);
  await caption(
    page,
    "Sent through a platform, but replies go to another domain: the reader says so",
    3600,
  );

  await open(page, NEWSLETTER);
  await shot("02-same-domain");
  await caption(page, "A Reply-To on the sender's own domain adds no line", 3000);

  await open(page, PERSON);
  await shot("03-person");
  await caption(page, "A person: the name, then the address", 2600);
  await pause(800);
}
