import { screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { renderWithProviders } from "../../../../../test/render";
import type { MailboxHistory } from "../../model";

import { HistoryLine } from "./HistoryLine";

const base: MailboxHistory = {
  state: "running",
  paused_for: null,
  messages_read: 0,
  oldest_at: null,
  started_at: null,
  finished_at: null,
};

function show(history: Partial<MailboxHistory>) {
  renderWithProviders(<HistoryLine history={{ ...base, ...history }} />);
}

describe("HistoryLine", () => {
  it("says the older mail comes next while the live window is still being read", () => {
    show({ state: "pending" });
    expect(screen.getByText("Older mail comes next")).toBeVisible();
  });

  it("says it is reading before it has counted anything", () => {
    show({});
    expect(screen.getByText("Reading older mail…")).toBeVisible();
  });

  it("counts what is stored and how far back it has got", () => {
    show({ messages_read: 1200, oldest_at: "2024-03-14T10:00:00Z" });
    expect(
      screen.getByText("Reading older mail… 1,200 messages so far, back to March 2024"),
    ).toBeVisible();
  });

  it("says one message in the singular", () => {
    show({ messages_read: 1, oldest_at: "2025-12-02T10:00:00Z" });
    expect(
      screen.getByText("Reading older mail… 1 message so far, back to December 2025"),
    ).toBeVisible();
  });

  it("says why it waits when the disk is nearly full, and that it goes on by itself", () => {
    show({ state: "paused", paused_for: "low_disk", messages_read: 40 });
    expect(
      screen.getByText(
        "Older mail is paused: the disk is nearly full. It goes on by itself once there is room.",
      ),
    ).toBeVisible();
  });

  it("says when all of it is here, and when there was none", () => {
    show({ state: "done", messages_read: 900, oldest_at: "2019-06-01T10:00:00Z" });
    expect(screen.getByText("All older mail is here, back to June 2019")).toBeVisible();
  });

  it("says there was nothing older to read", () => {
    show({ state: "done" });
    expect(screen.getByText("There is no older mail to read")).toBeVisible();
  });
});
