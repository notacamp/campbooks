import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import {
  CONNECTION,
  IMAP_CONNECTION,
  NOTION_CONNECTION,
  SHARED_CONNECTION,
  SOFIA_CONNECTION,
  ZOHO_CONNECTION,
} from "../../../../../test/demo/identity";
import { ANA, DUARTE, HOUSEHOLD, SESSION, SOFIA } from "../../../../../test/demo/workspaces";
import { mockApi, problem, renderWithProviders } from "../../../../../test/render";
import type { MailboxConsent } from "../../consent";

import { MailboxesPage, type MailboxesPageProps } from "./MailboxesPage";

const CONNECTIONS = `GET /bff/api/v1/w/${DUARTE.id}/connections`;
const MEMBERS = `GET /bff/api/v1/w/${DUARTE.id}/members`;
const DISCONNECT = (id: string) => `DELETE /bff/api/v1/w/${DUARTE.id}/connections/${id}`;

function consent(overrides: Partial<MailboxConsent> = {}): MailboxConsent {
  return {
    providers: ["google", "zoho"],
    providersFailed: false,
    start: vi.fn(),
    starting: false,
    refusal: undefined,
    signInAgain: vi.fn(),
    wayInFate: () => "unchanged",
    ...overrides,
  };
}

function api(connections: unknown[], extra: Parameters<typeof mockApi>[0] = {}) {
  return mockApi({
    "GET /bff/session": { body: SESSION },
    [CONNECTIONS]: { body: { connections } },
    [MEMBERS]: { body: { members: [ANA, SOFIA] } },
    ...extra,
  });
}

function renderPage(props: Partial<MailboxesPageProps> = {}) {
  const door = props.consent ?? consent();
  renderWithProviders(<MailboxesPage workspace={DUARTE} consent={door} {...props} />);
  return door;
}

const rows = async () =>
  within(await screen.findByRole("list", { name: "Connected mailboxes" })).getAllByRole("listitem");

/** Row `index`, or a failed test. */
async function row(index: number): Promise<HTMLElement> {
  const found = (await rows())[index];
  if (found === undefined) {
    throw new Error(`no row ${String(index)}`);
  }
  return found;
}

describe("MailboxesPage", () => {
  it("shows the signatures the app hands it, under their own heading (campbooks-cloud#393)", async () => {
    api([CONNECTION]);
    renderPage({ signatures: <p>Signature editors</p> });
    expect(await screen.findByRole("heading", { name: "Your signature" })).toBeVisible();
    expect(screen.getByText("Signature editors")).toBeVisible();
  });

  it("has no signature section when it is given none", async () => {
    api([CONNECTION]);
    renderPage();
    await row(0);
    expect(screen.queryByRole("heading", { name: "Your signature" })).toBeNull();
  });

  it("lists each mailbox with who connected it and how it is doing", async () => {
    api([CONNECTION, ZOHO_CONNECTION, SOFIA_CONNECTION]);
    renderPage();

    const gmail = await row(0);
    const zoho = await row(1);
    const sofia = await row(2);
    expect(within(gmail).getByText("ana@example.com")).toBeVisible();
    expect(within(gmail).getByText("Gmail · Connected by you")).toBeVisible();
    expect(within(gmail).getByText("Syncing")).toBeVisible();
    expect(within(zoho).getByText("Needs you to sign in again")).toBeVisible();
    await waitFor(() => {
      expect(within(sofia).getByText("Gmail · Connected by Sofia Pessoa")).toBeVisible();
    });
    expect(within(sofia).getByText("Paused by Gmail for a few minutes")).toBeVisible();
    // Only your own mailbox offers Reconnect.
    expect(within(zoho).getByRole("button", { name: /^Reconnect/u })).toBeVisible();
    expect(within(sofia).queryByRole("button", { name: /^Reconnect/u })).toBeNull();
  });

  it("shows where the reading of a mailbox's older mail is (campbooks-cloud#433)", async () => {
    const stream = (history: unknown) => ({
      capability: "messages",
      inbox_id: null,
      address: null,
      phase: "incremental",
      health_reason: null,
      paused: false,
      last_synced_at: null,
      last_change_at: null,
      next_sync_at: null,
      history,
    });
    const reading = {
      state: "running",
      paused_for: null,
      messages_read: 4200,
      oldest_at: "2023-05-20T10:00:00Z",
      started_at: "2026-11-30T10:00:00Z",
      finished_at: null,
    };
    api([
      { ...CONNECTION, streams: [stream(reading)] },
      {
        ...SHARED_CONNECTION,
        streams: [stream({ ...reading, state: "paused", paused_for: "low_disk" })],
      },
      // Not read for this provider yet: nothing to say.
      { ...ZOHO_CONNECTION, health: "ok", streams: [stream(null)] },
    ]);
    renderPage();

    expect(
      within(await row(0)).getByText("Reading older mail… 4,200 messages so far, back to May 2023"),
    ).toBeVisible();
    expect(
      within(await row(1)).getByText(/^Older mail is paused: the disk is nearly full/u),
    ).toBeVisible();
    expect(within(await row(2)).queryByText(/older mail/iu)).toBeNull();
  });

  it("names the colleague who must sign in again", async () => {
    api([{ ...SOFIA_CONNECTION, health: "needs_reauth" }]);
    renderPage();

    expect(await screen.findByText("Needs Sofia Pessoa to sign in again")).toBeVisible();
  });

  it("adds a mailbox from its address, with ⇧C shown on the button", async () => {
    api([CONNECTION], {
      [`POST /bff/api/v1/w/${DUARTE.id}/connections/imap/discover`]: {
        body: { kind: "use_provider", provider: "zoho" },
      },
    });
    const door = renderPage();

    const add = await screen.findByRole("button", { name: /Add a mailbox/u });
    expect(add).toHaveAttribute("aria-keyshortcuts", "Shift+C");
    fireEvent.keyDown(document, { key: "C", shiftKey: true });
    const dialog = await screen.findByRole("dialog", { name: "Add a mailbox" });
    fireEvent.change(within(dialog).getByLabelText("Email address"), {
      target: { value: "ana@zohomail.com" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: /Continue/u }));
    fireEvent.click(await screen.findByRole("button", { name: /Connect Zoho Mail/u }));
    expect(door.start).toHaveBeenCalledWith({ purpose: "connect", provider: "zoho", signIn: true });
  });

  it("opens Add a mailbox at once when asked to", async () => {
    api([]);
    renderPage({ adding: true });

    expect(await screen.findByRole("dialog", { name: "Add a mailbox" })).toBeVisible();
    expect(await screen.findByText("No mailboxes yet")).toBeVisible();
  });

  it("says when a mailbox's address is being checked", async () => {
    api([IMAP_CONNECTION]);
    renderPage();

    const imap = await row(0);
    expect(within(imap).getByText("Checking your address…")).toBeVisible();
    expect(within(imap).queryByRole("button", { name: /again/u })).toBeNull();
  });

  it("says sending stays off when the check failed, and checks again", async () => {
    const asked: string[] = [];
    api([{ ...IMAP_CONNECTION, address_check: "failed" }], {
      [`POST /bff/api/v1/w/${DUARTE.id}/connections/${IMAP_CONNECTION.id}/address-check`]: (
        request: Request,
      ) => {
        asked.push(request.method);
        return { status: 202, body: IMAP_CONNECTION };
      },
    });
    renderPage();

    const imap = await row(0);
    expect(
      within(imap).getByText("We couldn't verify this address: sending stays off"),
    ).toBeVisible();
    fireEvent.click(within(imap).getByRole("button", { name: "Check ana@bakery.example again" }));
    expect(await within(imap).findByText("Checking your address…")).toBeVisible();
    expect(asked).toEqual(["POST"]);
  });

  it("reconnects your mailbox that needs it, with R on the chosen row", async () => {
    api([CONNECTION, ZOHO_CONNECTION]);
    const door = renderPage();

    const zoho = await row(1);
    expect(zoho).toHaveAttribute("aria-current", "true");
    fireEvent.keyDown(document, { key: "r" });
    expect(door.start).toHaveBeenCalledWith({
      purpose: "reconnect",
      connection: ZOHO_CONNECTION.id,
    });
  });

  it("disconnects after an inline confirmation, deleting its mail by default", async () => {
    const asked: string[] = [];
    const calls = api([CONNECTION, ZOHO_CONNECTION], {
      [DISCONNECT(ZOHO_CONNECTION.id)]: (request: Request) => {
        asked.push(new URL(request.url).search);
        return { status: 204 };
      },
    });
    renderPage();

    fireEvent.click(
      await screen.findByRole("button", { name: "Disconnect ana.duarte@example.net" }),
    );
    expect(screen.getByRole("radio", { name: "Delete its mail from Campbooks" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Keep its history, read-only" })).not.toBeChecked();
    expect(
      screen.getByText(/the mail stays in Zoho Mail: nothing is deleted there/u),
    ).toBeVisible();
    expect(screen.getByText(/How you sign in to Campbooks doesn’t change/u)).toBeVisible();
    expect(calls.calls.map((call) => call.route)).not.toContain(DISCONNECT(ZOHO_CONNECTION.id));
    fireEvent.click(screen.getByRole("button", { name: "Disconnect" }));
    expect(await screen.findByText("ana.duarte@example.net is disconnected")).toBeVisible();
    expect(screen.getByText(/Its mail is leaving Campbooks/u)).toBeVisible();
    expect(asked).toEqual(["?mail=delete"]);
    expect(await rows()).toHaveLength(1);
  });

  it("keeps focus on the page: back on Disconnect when cancelled, on the result when done", async () => {
    api([CONNECTION, ZOHO_CONNECTION], { [DISCONNECT(CONNECTION.id)]: { status: 204 } });
    renderPage();

    const button = await screen.findByRole("button", { name: "Disconnect ana@example.com" });
    fireEvent.click(button);
    fireEvent.click(screen.getByRole("button", { name: "Don’t disconnect" }));
    await waitFor(() => {
      expect(button).toHaveFocus();
    });
    fireEvent.click(button);
    fireEvent.click(screen.getByRole("button", { name: "Disconnect" }));
    const done = await screen.findByText("ana@example.com is disconnected");
    await waitFor(() => {
      expect(done.closest("[tabindex='-1']")).toHaveFocus();
    });
  });

  it("keeps the history read-only when chosen", async () => {
    const asked: string[] = [];
    api([CONNECTION], {
      [DISCONNECT(CONNECTION.id)]: (request: Request) => {
        asked.push(new URL(request.url).search);
        return { status: 204 };
      },
    });
    renderPage();

    fireEvent.click(await screen.findByRole("button", { name: "Disconnect ana@example.com" }));
    fireEvent.click(screen.getByRole("radio", { name: "Keep its history, read-only" }));
    fireEvent.click(screen.getByRole("button", { name: "Disconnect" }));
    expect(await screen.findByText(/Its history stays here, read-only/u)).toBeVisible();
    expect(asked).toEqual(["?mail=keep"]);
  });

  it("offers no Disconnect on a colleague's mailbox, even to an owner", async () => {
    api([CONNECTION, SOFIA_CONNECTION]);
    renderPage();

    await screen.findByRole("button", { name: "Disconnect ana@example.com" });
    expect(screen.queryByRole("button", { name: "Disconnect sofia@example.com" })).toBeNull();
  });

  it("says the way in goes too when it came only from connecting", async () => {
    api([CONNECTION, ZOHO_CONNECTION]);
    renderPage({ consent: consent({ wayInFate: () => "removed" }) });

    fireEvent.click(
      await screen.findByRole("button", { name: "Disconnect ana.duarte@example.net" }),
    );
    expect(screen.getByText(/also stops being a way to sign in/u)).toBeVisible();
    // Keeping the history is the grantor's choice, whatever the mailbox.
    expect(screen.getByRole("radio", { name: "Keep its history, read-only" })).not.toBeChecked();
  });

  it("says sign-in doesn’t change for a mailbox that isn’t a way in", async () => {
    mockApi({
      "GET /bff/session": { body: SESSION },
      [`GET /bff/api/v1/w/${HOUSEHOLD.id}/connections`]: {
        body: { connections: [SHARED_CONNECTION] },
      },
      [`GET /bff/api/v1/w/${HOUSEHOLD.id}/members`]: { body: { members: [ANA] } },
    });
    renderWithProviders(
      <MailboxesPage workspace={HOUSEHOLD} consent={consent({ wayInFate: () => "unchanged" })} />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Disconnect loja@example.com" }));
    expect(screen.getByText(/How you sign in to Campbooks doesn’t change/u)).toBeVisible();
  });

  it("treats a disconnect that finds nothing as an error, not a success", async () => {
    // As on the real server: the list no longer has it on the next ask.
    let lists = 0;
    api([], {
      [CONNECTIONS]: () => {
        lists += 1;
        return { body: { connections: lists === 1 ? [CONNECTION] : [] } };
      },
      [DISCONNECT(CONNECTION.id)]: problem(404, "not_found"),
    });
    renderPage();

    fireEvent.click(await screen.findByRole("button", { name: "Disconnect ana@example.com" }));
    fireEvent.click(screen.getByRole("button", { name: "Disconnect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "ana@example.com wasn’t found: it may already be disconnected",
    );
    // The row goes with the list's next answer; the message stays.
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Disconnect ana@example.com" })).toBeNull();
    });
    expect(screen.getByRole("alert")).toHaveTextContent("wasn’t found");
    expect(screen.queryByText("ana@example.com is disconnected")).toBeNull();
  });

  it("asks to disconnect the chosen mailbox with Backspace, after J", async () => {
    api([CONNECTION, ZOHO_CONNECTION]);
    renderPage();

    const gmail = await row(0);
    fireEvent.keyDown(document, { key: "k" });
    await waitFor(() => {
      expect(gmail).toHaveAttribute("aria-current", "true");
    });
    fireEvent.keyDown(document, { key: "Backspace" });
    expect(await screen.findByText(/^Disconnect ana@example.com\?/u)).toBeVisible();
  });

  it("explains a failed disconnect in place", async () => {
    api([CONNECTION], { [DISCONNECT(CONNECTION.id)]: problem(503, "unavailable") });
    renderPage();

    fireEvent.click(await screen.findByRole("button", { name: "Disconnect ana@example.com" }));
    fireEvent.click(screen.getByRole("button", { name: "Disconnect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "ana@example.com couldn’t be disconnected",
    );
  });

  it("offers a fresh sign-in when connecting needs one", async () => {
    api([CONNECTION]);
    const door = renderPage({ consent: consent({ refusal: "step_up" }) });

    const alert = await screen.findByRole("alert");
    expect(within(alert).getByText("Sign in again first")).toBeVisible();
    fireEvent.click(within(alert).getByRole("button", { name: "Sign in again" }));
    expect(door.signInAgain).toHaveBeenCalled();
  });

  it("says what came back from the front door", async () => {
    api([CONNECTION, { ...ZOHO_CONNECTION, health: "ok" }]);
    renderPage({ result: { kind: "connected", connection: ZOHO_CONNECTION.id } });

    expect(await screen.findByText("Zoho Mail ana.duarte@example.net is connected")).toBeVisible();
  });

  it("explains a refusal from the front door", async () => {
    api([CONNECTION]);
    renderPage({ result: { kind: "error", error: "account_connected_by_another_member" } });

    expect(await screen.findByRole("alert")).toHaveTextContent("Someone here already connected it");
  });

  it("tells a member they see only their own", async () => {
    mockApi({
      "GET /bff/session": { body: SESSION },
      [`GET /bff/api/v1/w/${HOUSEHOLD.id}/connections`]: { body: { connections: [] } },
      [`GET /bff/api/v1/w/${HOUSEHOLD.id}/members`]: { body: { members: [ANA] } },
    });
    renderWithProviders(<MailboxesPage workspace={HOUSEHOLD} consent={consent()} />, "pt-PT");

    expect(await screen.findByText(/Vê as caixas de correio que ligou/u)).toBeVisible();
  });

  it("keeps Notion out of the mailboxes, with a line to Connections", async () => {
    api([CONNECTION, NOTION_CONNECTION]);
    const onNavigate = vi.fn();
    renderPage({ onNavigate });

    expect(await rows()).toHaveLength(1);
    expect(screen.queryByRole("list", { name: "Notion connections" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Connect Notion" })).toBeNull();
    const link = screen.getByRole("link", { name: "Connections" });
    expect(link).toHaveAttribute("href", `/w/${DUARTE.id}/settings/connections`);
    fireEvent.click(link);
    expect(onNavigate).toHaveBeenCalledWith(`/w/${DUARTE.id}/settings/connections`);
  });

  it("says Notion is connected when the browser comes back from it", async () => {
    api([NOTION_CONNECTION]);
    renderPage({ result: { kind: "connected", connection: NOTION_CONNECTION.id } });

    expect(await screen.findByText("Notion (Acme) is connected")).toBeVisible();
  });
});
