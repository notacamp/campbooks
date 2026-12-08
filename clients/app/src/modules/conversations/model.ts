// Pure helpers of the inbox screens: what a row, a message and the
// assistant's note say, from the API's records. No React, no fetching.
import {
  isView,
  type ConversationSummary,
  type DecisionView,
  type MessageView,
  type Place,
  type ReasonView,
  type Stream,
} from "./api/queries";

/** `t` for keys only known at runtime (stream names, reason ids). */
export type Translate = (key: string, options?: Record<string, unknown>) => string;

const DAY_MS = 86_400_000;

/** A list's time: "09:05" today, "Fri" this week, "12 Oct" this year, "12 Oct 2025" before. */
export function listTime(iso: string, locale: string, now: Date = new Date()): string {
  const date = new Date(iso);
  const sameDay = date.toDateString() === now.toDateString();
  if (sameDay) {
    return new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" }).format(date);
  }
  if (now.getTime() - date.getTime() < 6 * DAY_MS && date < now) {
    return new Intl.DateTimeFormat(locale, { weekday: "short" }).format(date);
  }
  return new Intl.DateTimeFormat(locale, {
    day: "numeric",
    month: "short",
    ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  }).format(date);
}

/** A message's time: "Fri 17:42" this week, "12 Oct, 17:42" before. */
export function messageTime(iso: string, locale: string, now: Date = new Date()): string {
  const date = new Date(iso);
  const recent = now.getTime() - date.getTime() < 6 * DAY_MS;
  return new Intl.DateTimeFormat(locale, {
    ...(recent ? { weekday: "short" } : { day: "numeric", month: "short" }),
    ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
    hour: "2-digit",
    minute: "2-digit",
  }).format(date);
}

/** How an address reads: its display name, or the address itself. */
export function displayName(address: { name?: string | null; address: string } | null | undefined) {
  if (address === null || address === undefined) {
    return "";
  }
  const name = address.name?.trim() ?? "";
  return name === "" ? address.address : name;
}

/**
 * The address to show after the sender's name, or `undefined` when the name
 * is missing or is that address (it already shows once).
 */
export function senderAddress(
  address: { name?: string | null; address: string } | null | undefined,
): string | undefined {
  const value = address?.address.trim() ?? "";
  const name = address?.name?.trim() ?? "";
  const once = value === "" || name === "" || name.toLowerCase() === value.toLowerCase();
  return once ? undefined : value;
}

/** An address's domain, lower-cased ("" without one). */
function domainOf(address: string): string {
  const at = address.lastIndexOf("@");
  return at === -1
    ? ""
    : address
        .slice(at + 1)
        .trim()
        .toLowerCase()
        .replace(/\.$/u, "");
}

/** One domain is the other, or a subdomain of it. */
function sameDomain(a: string, b: string): boolean {
  return a === b || a.endsWith(`.${b}`) || b.endsWith(`.${a}`);
}

/**
 * The Reply-To addresses, when one of them is on another domain than the
 * sender's (neither domain is the other or a subdomain of it); none
 * otherwise. Without the Public Suffix List, sibling subdomains of one
 * organisation count as elsewhere: the line then shows a true fact.
 */
export function replyElsewhere(message: Pick<MessageView, "from" | "reply_to">): string[] {
  const from = domainOf(message.from.address);
  const replyTo = message.reply_to
    .map((reply) => reply.address.trim())
    .filter((reply) => reply !== "");
  const elsewhere = replyTo.some((reply) => {
    const domain = domainOf(reply);
    return domain !== "" && !sameDomain(domain, from);
  });
  return elsewhere ? replyTo : [];
}

/** Machines and bulk senders get the squircle avatar: anything not sorted (or suggested) as Primary. */
export function avatarKind(conversation: ConversationSummary): "person" | "service" {
  const stream = conversation.suggestion?.stream ?? conversation.stream;
  return stream === "primary" ? "person" : "service";
}

/** "To Sam Rivera, cc Leo Brandt". */
export function recipientsLine(t: Translate, message: MessageView, locale: string): string {
  const list = new Intl.ListFormat(locale, { type: "conjunction" });
  const to = message.to.map((a) => displayName(a));
  const cc = message.cc.map((a) => displayName(a));
  const parts = [];
  if (to.length > 0) {
    parts.push(t("reader.to", { names: list.format(to) }));
  }
  if (cc.length > 0) {
    parts.push(t("reader.cc", { names: list.format(cc) }));
  }
  return parts.join(", ");
}

/**
 * Who a message of yours went to: "→ Marta Silva", or "→ Marta Silva and 2
 * others" (To first, then cc).
 */
export function addresseeLine(t: Translate, message: MessageView): string {
  const everyone = [...message.to, ...message.cc];
  const first = everyone[0];
  if (first === undefined) {
    return "";
  }
  const name = displayName(first);
  const others = everyone.length - 1;
  return others === 0
    ? t("reader.toName", { name })
    : t("reader.toNameOthers", { name, count: others });
}

export function streamName(t: Translate, stream: Stream): string {
  return t(`streams.${stream}`);
}

/** A stream's name, or a view's ("Sent", "Trash"). */
export function placeName(t: Translate, place: Place): string {
  return isView(place) || place === "drafts" ? t(`views.${place}`) : streamName(t, place);
}

/**
 * A Sent row's lead: who the inbox's latest message went to. "To Marta
 * Ferreira", "To Marta Ferreira and 2 others".
 */
export function sentToLine(t: Translate, summary: ConversationSummary): string {
  const [first, ...others] = summary.sent_to;
  if (first === undefined) {
    return t("list.toHidden");
  }
  const name = displayName(first);
  return others.length === 0
    ? t("list.to", { name })
    : t("list.toOthers", { name, count: others.length });
}

/**
 * A move between places, each with its Undo: Done and Move to Inbox, Delete
 * and Restore, Report spam and Not spam.
 */
export type Move = "archive" | "unarchive" | "trash" | "untrash" | "spam" | "not_spam";

/** Each move's inverse. */
const INVERSE: Record<Move, Move> = {
  archive: "unarchive",
  unarchive: "archive",
  trash: "untrash",
  untrash: "trash",
  spam: "not_spam",
  not_spam: "spam",
};

/**
 * What Undo runs after `move` on `summary`, in order, to put it back exactly
 * where it was. Not spam always puts received mail in the inbox, so undoing
 * Report spam on an archived conversation archives it again.
 */
export function undoMoves(summary: ConversationSummary, move: Move): Move[] {
  if (move === "spam" && summary.archived && !summary.trashed) {
    return ["not_spam", "archive"];
  }
  // The trash clears the spam mark: Restore alone would leave it out of spam.
  if (move === "trash" && summary.spam) {
    return ["untrash", "spam"];
  }
  return [INVERSE[move]];
}

/** E: Done while in the inbox, Move to Inbox once archived; nothing in spam or the trash. */
export function archiveMove(summary: ConversationSummary): Move | undefined {
  if (summary.trashed) {
    return undefined;
  }
  return summary.archived ? "unarchive" : "archive";
}

/**
 * #: Delete, or Restore what is in the trash (back where it was); nothing in
 * spam, whose only way out is Not spam (moving it to the trash would clear
 * its spam mark, and its Undo with it).
 */
export function trashMove(summary: ConversationSummary): Move | undefined {
  if (summary.spam) {
    return undefined;
  }
  return summary.trashed ? "untrash" : "trash";
}

/** !: Report spam, or Not spam for what is in spam; nothing in the trash. */
export function spamMove(summary: ConversationSummary): Move | undefined {
  if (summary.spam) {
    return "not_spam";
  }
  return summary.trashed ? undefined : "spam";
}

/** A row leaving the list on screen, kept in place while it folds away. */
export interface LeavingRow {
  /** The conversation as it was listed. */
  conversation: ConversationSummary;
  /** The row it sat above (`undefined`: the last), which may be leaving too. */
  before: string | undefined;
  /** Where it was, for when that row is gone. */
  at: number;
}

/**
 * The list with its leaving rows back in their places, each above the row it
 * sat above (placed first when that one is leaving too), else where it was.
 * One back on the list (Undo while it folded) is itself again.
 */
export function withLeaving(
  listed: readonly ConversationSummary[],
  leaving: readonly LeavingRow[],
): ConversationSummary[] {
  const shown = [...listed];
  const has = (id: string | undefined) => shown.some((conversation) => conversation.id === id);
  let pending = leaving.filter((row) => !has(row.conversation.id));
  while (pending.length > 0) {
    const placeable = pending.filter((row) => row.before === undefined || has(row.before));
    // The rows they sat above are gone: back where they were.
    const batch = placeable.length > 0 ? placeable : pending;
    for (const row of batch) {
      const above = shown.findIndex((conversation) => conversation.id === row.before);
      const at =
        row.before === undefined
          ? shown.length
          : above === -1
            ? Math.min(row.at, shown.length)
            : above;
      shown.splice(at, 0, row.conversation);
    }
    pending = pending.filter((row) => !batch.includes(row));
  }
  return shown;
}

/** One stored reason, as a sentence in the reader's language. */
export function reasonText(
  t: Translate,
  exists: (key: string) => boolean,
  reason: ReasonView,
): string {
  const key = `reasons.${reason.rule}`;
  return exists(key)
    ? t(key, { evidence: reason.evidence })
    : t("reasons.other", { rule: reason.rule, evidence: reason.evidence });
}

/** Questions whose "yes" the note mentions, with their phrase and "Why?" label. */
const FLAGS = [
  { question: "needs_reply", phrase: "scout.needsReply" },
  { question: "asks_action", phrase: "scout.asksAction" },
  { question: "has_deadline", phrase: "scout.hasDeadline" },
  { question: "urgency", phrase: "scout.urgent" },
  { question: "suspicious", phrase: "scout.suspicious" },
] as const;

/** Urgency is a level from 0 (no hurry) to 2 (today): 2 counts as urgent. */
const URGENT_LEVEL = 2;

function holds(decision: DecisionView): boolean {
  return decision.question === "urgency"
    ? typeof decision.value === "number" && decision.value >= URGENT_LEVEL
    : decision.value === true;
}

/** The yes answers among `decisions`, in asking order. */
function flagsOf(decisions: readonly DecisionView[]) {
  return FLAGS.flatMap((flag) => {
    const decision = decisions.find((d) => d.question === flag.question);
    return decision !== undefined && holds(decision) ? [{ ...flag, decision }] : [];
  });
}

/**
 * When the member last wrote after the newest inbound message, or `null`:
 * the decide answers are about that inbound message, so a reply since has
 * answered what they asked of the member, as a reply clears a Reply or Do
 * need.
 */
export function repliedSince(messages: readonly MessageView[]): string | null {
  const time = (message: MessageView) => new Date(message.sent_at).getTime();
  const inbound = messages.filter((message) => message.direction === "inbound");
  if (inbound.length === 0) {
    return null;
  }
  const newestInbound = Math.max(...inbound.map(time));
  const replies = messages.filter(
    (message) => message.direction === "outbound" && time(message) > newestInbound,
  );
  return replies.length === 0
    ? null
    : replies.reduce((newest, message) => (time(message) > time(newest) ? message : newest))
        .sent_at;
}

/** The yes answers the note still says once the member replied: only a warning stands. */
function standing(decisions: readonly DecisionView[], replied: string | null) {
  const flags = flagsOf(decisions);
  return replied === null ? flags : flags.filter((flag) => flag.question === "suspicious");
}

/**
 * Whether the decide pass thinks the conversation needs a reply (the note
 * then offers Reply): never once the member `replied` since.
 */
export function suggestsReply(
  decisions: readonly DecisionView[],
  replied: string | null = null,
): boolean {
  return standing(decisions, replied).some((flag) => flag.question === "needs_reply");
}

/**
 * The note's sentence: what the decide pass thinks, said as suggestions;
 * once the member `replied` since the message it read, that they did, and
 * only a warning of what it thought.
 */
export function noteSentence(
  t: Translate,
  decisions: readonly DecisionView[],
  locale: string,
  replied: string | null = null,
): string {
  const flags = standing(decisions, replied);
  const list = new Intl.ListFormat(locale, { type: "conjunction" });
  const read = t("scout.read", { list: list.format(flags.map((flag) => t(flag.phrase))) });
  if (replied !== null) {
    const date = new Intl.DateTimeFormat(locale, { day: "numeric", month: "short" }).format(
      new Date(replied),
    );
    const said = t("scout.replied", { date });
    return flags.length === 0 ? said : `${said} ${read}`;
  }
  return flags.length === 0 ? t("scout.nothing") : read;
}

/** The note's footer line: where the conversation is and who put it there, in words. */
export function placementLine(t: Translate, conversation: ConversationSummary): string {
  const stream = streamName(t, conversation.stream);
  const suggestion = conversation.suggestion;
  if (suggestion !== null && suggestion !== undefined) {
    return t("scout.suggestion", { stream: streamName(t, suggestion.stream) });
  }
  switch (conversation.stream_source) {
    case "member": {
      return t("scout.sortedMember", { stream });
    }
    case "model": {
      return t("scout.sortedModel", { stream });
    }
    case "rules": {
      return t("scout.sortedRule", { stream });
    }
    case "taught": {
      return t("scout.sortedTaught", { stream });
    }
    case "default": {
      return t("scout.sortedDefault", { stream });
    }
  }
}

/** Older messages fold; the newest (and any unread) stay open. */
export function openByDefault(messages: readonly MessageView[]): Set<string> {
  const open = new Set<string>();
  const newest = messages.at(-1);
  if (newest !== undefined) {
    open.add(newest.id);
  }
  for (const message of messages) {
    if (!message.read) {
      open.add(message.id);
    }
  }
  return open;
}

/** One entry of the thread as the reader shows it: a message, or several folded into one line. */
export type ThreadEntry =
  { kind: "message"; message: MessageView } | { kind: "more"; ids: string[] };

/**
 * The thread newest first with its middle folded. The newest two, the first,
 * every unread one and every one in `shown` (opened, or revealed) stay;
 * two or more of the rest in a row become one "N more messages" entry, and a
 * single one stays as itself. Threads of four or fewer never fold.
 */
export function threadLayout(
  messages: readonly MessageView[],
  shown: ReadonlySet<string>,
): ThreadEntry[] {
  const oldest = messages.length - 1;
  const entries: ThreadEntry[] = [];
  let hidden: MessageView[] = [];
  const flush = () => {
    if (hidden.length >= 2) {
      entries.push({ kind: "more", ids: hidden.map((message) => message.id) });
    } else {
      entries.push(...hidden.map((message) => ({ kind: "message" as const, message })));
    }
    hidden = [];
  };
  for (const [position, message] of messages.toReversed().entries()) {
    const kept = position < 2 || position === oldest || !message.read || shown.has(message.id);
    if (kept) {
      flush();
      entries.push({ kind: "message", message });
    } else {
      hidden.push(message);
    }
  }
  flush();
  return entries;
}

/**
 * A plain-text body split before its trailing quote: the run of lines
 * starting with `>` at its end (with the blank lines among and before them),
 * when something of its own comes first. Read from the lines' shape only,
 * never their words: no attribution line is looked for.
 */
export function splitQuoted(text: string): { own: string; quoted: string | undefined } {
  const lines = text.split("\n");
  let start = lines.length;
  let quotedLines = 0;
  while (start > 0) {
    const line = (lines[start - 1] ?? "").trim();
    if (line.startsWith(">")) {
      quotedLines += 1;
    } else if (line !== "") {
      break;
    }
    start -= 1;
  }
  const own = lines.slice(0, start).join("\n").trimEnd();
  return quotedLines === 0 || own.trim() === ""
    ? { own: text, quoted: undefined }
    : { own, quoted: lines.slice(start).join("\n").trim() };
}

/** Raster images: decoded by an `<img>` and nothing else (the server's list). */
const RASTER_IMAGES = new Set([
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/avif",
  "image/bmp",
]);

/** A media type without parameters, lower-cased: `IMAGE/PNG; name=a` → `image/png`. */
function essence(contentType: string): string {
  return (contentType.split(";", 1)[0] ?? "").trim().toLowerCase();
}

/**
 * What an attachment can be shown as: a raster image or a PDF has a preview;
 * everything else (HTML and SVG included) is only downloaded.
 */
export function attachmentKind(contentType: string): "image" | "pdf" | "file" {
  const type = essence(contentType);
  if (RASTER_IMAGES.has(type)) {
    return "image";
  }
  return type === "application/pdf" ? "pdf" : "file";
}

/** The image type to show a preview as, from the client's own list only. */
export function previewType(contentType: string): string | undefined {
  const type = essence(contentType);
  return RASTER_IMAGES.has(type) ? type : undefined;
}

/**
 * A file name as the app shows and saves it: no control characters,
 * bidirectional controls (`invoice‮fdp.exe` would read as
 * `invoiceexe.pdf`) or path separators, and `attachment` when nothing is
 * left.
 */
export function cleanFileName(name: string): string {
  const cleaned = name
    .replaceAll(/[\p{Cc}‎‏‪-‮⁦-⁩/\\]/gu, "")
    .trim()
    .replace(/^\.+/u, "")
    .trim();
  return cleaned === "" ? "attachment" : cleaned;
}
