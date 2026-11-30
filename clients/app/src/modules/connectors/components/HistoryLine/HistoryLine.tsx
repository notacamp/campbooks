import { useTranslation } from "react-i18next";

import { StatusText } from "~/lib/ui";

import type { MailboxHistory } from "../../model";

export interface HistoryLineProps {
  history: MailboxHistory;
}

/**
 * Where the reading of a mailbox's older mail is: waiting its turn, reading
 * (how many messages, how far back), paused for a nearly full disk, or done.
 * Older mail is stored and searchable; nothing more is done with it.
 */
export function HistoryLine({ history }: HistoryLineProps) {
  const { t, i18n } = useTranslation("connectors");
  const month = (iso: string) =>
    new Intl.DateTimeFormat(i18n.language, { month: "long", year: "numeric" }).format(
      new Date(iso),
    );
  switch (history.state) {
    case "pending": {
      return <StatusText tone="waiting">{t("row.history.pending")}</StatusText>;
    }
    case "paused": {
      return <StatusText tone="waiting">{t("row.history.paused")}</StatusText>;
    }
    case "running": {
      return (
        <StatusText tone="waiting">
          {history.oldest_at == null
            ? t("row.history.reading")
            : t("row.history.progress", {
                count: history.messages_read,
                formatted: new Intl.NumberFormat(i18n.language).format(history.messages_read),
                date: month(history.oldest_at),
              })}
        </StatusText>
      );
    }
    case "done": {
      return (
        <StatusText tone="ok">
          {history.oldest_at == null
            ? t("row.history.none")
            : t("row.history.done", { date: month(history.oldest_at) })}
        </StatusText>
      );
    }
  }
}
