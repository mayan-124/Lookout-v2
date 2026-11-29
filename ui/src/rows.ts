// What each kind of result does on each key, in one place: Enter, Shift+Enter,
// the actions list (Right arrow or right-click), Ctrl+C, Ctrl+Shift+C, Ctrl+E,
// Ctrl+D and Delete. No DOM, so node can test it.
import { isFileRow } from "./dragout.ts";

export interface RowItem {
  kind: string | { custom: string };
  source: string;
  uri: string | null;
  metadata?: Record<string, unknown>;
}

export interface Keys {
  /** Ctrl+C */
  copy?: { action: string; label: string };
  /** Ctrl+Shift+C */
  copyFile?: string;
  /** Pastes a clip or a note into the app that was in front. */
  paste?: string;
  /** Pastes a clip without its styling. */
  plain?: string;
  /** Ctrl+Enter or Ctrl+E */
  reveal?: string;
  /** "Rename…" on a folder, which asks for a pattern (actions list only). */
  rename?: boolean;
  /** The folder it sits in (actions list only). */
  openFolder?: string;
  /** Ctrl+D: pins to Home, or takes it off again. */
  pin?: { action: string; label: string };
  /** An open window's other actions (actions list only). */
  window?: { action: string; label: string }[];
  /** Delete. Every one of these can be undone. */
  remove?: { action: string; label: string };
}

const kindOf = (i: RowItem) => (typeof i.kind === "string" ? i.kind : i.kind.custom);

/** Kinds whose copy is their own text. */
const ANSWERS = ["date_answer", "time_answer", "calculator", "conversion", "url"];

/** The full id of an action an add-on result offers, or null. */
export function addonAction(i: RowItem, name: string): string | null {
  const m = i.metadata;
  const also = Array.isArray(m?.plugin_also) ? (m.plugin_also as unknown[]) : [];
  return typeof m?.plugin === "string" && (m.plugin_action === name || also.includes(name))
    ? `plugin/${m.plugin}/${name}`
    : null;
}

/** "plugin/<add-on>/paste_clip" and "paste_clip" are the same verb. */
export const verbOf = (action: string) => action.slice(action.lastIndexOf("/") + 1);

const ON_DISK = /^([a-z]:[\\/]|\\\\)/i;
/** What can be pinned: never an add-on's result, a web search or a window. */
const PINNABLE = ["file", "folder", "app", "url", "system"];

export const UNPIN = { action: "saved_remove", label: "★ Unpin" };
const PIN = { action: "saved_add", label: "☆ Pin to Home" };

/** `pinned`: the result is on the pinned list already. */
export function rowKeys(i: RowItem, pinned = false): Keys {
  const kind = kindOf(i);
  // A row of the pinned list itself, where Delete unpins.
  const listed = i.source === "saved";
  const pinnable = PINNABLE.includes(kind) && !i.source.startsWith("plugin:") && i.source !== "websearch" && !!i.uri;
  const pin: Keys = pinnable ? { pin: pinned || listed ? UNPIN : PIN, ...(listed ? { remove: UNPIN } : {}) } : {};
  const copyPath = { action: "copy_path", label: "Copy path" };
  if (isFileRow(kind, i.source, i.uri)) {
    const folder: Keys = kind === "folder" ? { rename: true } : {};
    return { openFolder: "open_folder", copy: copyPath, copyFile: "copy_file", reveal: "reveal", ...folder, ...pin };
  }
  if (kind === "app" && pinnable) {
    // A Store app has no file to point at.
    return ON_DISK.test(i.uri!) ? { openFolder: "open_folder", copy: copyPath, reveal: "reveal", ...pin } : pin;
  }
  if (kind === "bookmark") {
    return {
      copy: { action: "bookmark_copy", label: "Copy address" },
      pin: { action: "bookmark_pin", label: PIN.label },
    };
  }
  if (kind === "window") {
    return {
      window: [
        { action: "window_minimize", label: "Minimize" },
        { action: "window_close", label: "Close" },
      ],
    };
  }
  if (kind === "note") {
    return {
      paste: "note_paste",
      copy: { action: "note_copy", label: "Copy" },
      remove: { action: "note_delete", label: "Delete" },
    };
  }
  if (kind === "timer") return { remove: { action: "timer_cancel", label: "Cancel timer" } };
  if (kind === "clipboard") {
    const copy = addonAction(i, "copy_clip");
    const remove = addonAction(i, "delete_clip");
    const unpinClip = addonAction(i, "unpin_clip");
    const pinClip = addonAction(i, "pin_clip");
    return {
      plain: addonAction(i, "paste_plain") ?? undefined,
      pin: unpinClip ? { action: unpinClip, label: "Unpin" } : pinClip ? { action: pinClip, label: "Pin" } : undefined,
      paste: addonAction(i, "paste_clip") ?? undefined,
      copy: copy ? { action: copy, label: "Copy" } : undefined,
      remove: remove ? { action: remove, label: "Delete" } : undefined,
    };
  }
  if (ANSWERS.includes(kind)) return { copy: { action: "answer_copy", label: "Copy" }, ...pin };
  return pin;
}

/**
 * What a click or Enter starts: a clip or a note is pasted while "Clicking a
 * clip pastes it" is on; everything else keeps the action it came with.
 */
export const mainAction = (i: RowItem, own: string, pasteOnClick: boolean): string =>
  (pasteOnClick ? rowKeys(i).paste : undefined) ?? own;

/** Shift+Enter: the other one of copy and paste. */
export function shiftAction(keys: Keys, main: string | null): { action: string; label: string } | undefined {
  if (!keys.paste) return undefined;
  return main === keys.paste ? keys.copy : { action: keys.paste, label: "Paste" };
}

const PASTES = ["paste_clip", "paste_plain", "note_paste"];
const COPIES = ["copy_path", "copy_file", "copy_clip", "copy_pretty", "answer_copy", "note_copy", "bookmark_copy"];
const KEEPS = ["note_save", "saved_add", "bookmark_pin"];
/** A copy, a save or a pin: each is told in a small notice. */
const copiesOrSaves = (verb: string) => COPIES.includes(verb) || KEEPS.includes(verb) || verb.startsWith("txt_");

/**
 * Whether a finished action puts the bar away: a paste always (a notice says if
 * the keys could not be sent), a copy, save or pin while "Hide the bar after
 * copy or save" is on.
 */
export function hidesBar(action: string, hideAfterCopy: boolean): boolean {
  const verb = verbOf(action);
  if (PASTES.includes(verb)) return true;
  // Locked, asleep, leaving or in another window: the next show starts clean.
  const leaves = ["system_lock", "system_sleep", "system_restart", "system_sign_out", "window_focus"];
  if (leaves.includes(verb)) return true;
  return hideAfterCopy && copiesOrSaves(verb);
}

/**
 * Whether the notice window tells the result (see toast.rs), so no result card
 * is needed.
 */
export const noticed = (action: string, undoable: boolean) => undoable || copiesOrSaves(verbOf(action));

export interface RowButton {
  icon: "open" | "folder" | "clipboard" | "pin" | "copy" | "more";
  label: string;
  /** "" runs the row's own action; "more" opens the row's small menu. */
  action: string;
  /** Shown greyed: it cannot be used on this row. */
  off?: boolean;
  /** A pin that is set. */
  on?: boolean;
}

/** The small buttons a clip, file, folder or app row shows under the pointer. */
export function rowButtons(i: RowItem, pinned = false, pasteOnClick = true): RowButton[] {
  const kind = kindOf(i);
  if (kind === "clipboard") {
    const keys = rowKeys(i);
    if (!keys.copy) return [];
    return [
      { icon: "copy", label: pasteOnClick && keys.paste ? "Copy (Shift+Enter)" : "Copy (Enter)", action: keys.copy.action },
      keys.pin
        ? { icon: "pin", label: `${keys.pin.label} (Ctrl+D)`, action: keys.pin.action, on: keys.pin.label === "Unpin" }
        : { icon: "pin", label: "Pictures are kept for 24 hours and cannot be pinned", action: "", off: true },
      { icon: "more", label: "More", action: "more" },
    ];
  }
  if (!isFileRow(kind, i.source, i.uri) && kind !== "app") return [];
  const keys = rowKeys(i, pinned);
  return [
    { icon: "open" as const, label: "Open", action: "" },
    ...(keys.reveal ? [{ icon: "folder" as const, label: "Show in folder", action: keys.reveal }] : []),
    ...(keys.copy ? [{ icon: "clipboard" as const, label: keys.copy.label, action: keys.copy.action }] : []),
    ...(keys.pin ? [{ icon: "pin" as const, label: keys.pin.label.slice(2), action: keys.pin.action }] : []),
  ];
}

/** Actions after which the list on screen is out of date. */
export const changesList = (action: string) =>
  [
    "note_save",
    "note_delete",
    "timer_cancel",
    "delete_clip",
    "pin_clip",
    "unpin_clip",
    "saved_remove",
    "window_minimize",
    "window_close",
  ].includes(verbOf(action));

/** Actions that change the pinned list, so Home's lists are asked for again. */
export const changesPins = (action: string) =>
  ["saved_add", "saved_remove", "pin_up", "pin_down", "bookmark_pin"].includes(action);

/** Actions that say nothing when they work: what changed is on screen. */
export const isQuiet = (action: string) =>
  ["saved_add", "bookmark_pin", "pin_up", "pin_down", "window_minimize", "window_close", "pin_clip", "unpin_clip"].includes(
    verbOf(action),
  );

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/** How long ago, as the right side of a row says it. `now` and `ts` are seconds. */
export function ageLabel(ts: number, now: number): string {
  const secs = Math.max(0, now - ts);
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)} min ago`;
  const midnight = (s: number) => new Date(s * 1000).setHours(0, 0, 0, 0);
  const days = Math.round((midnight(now) - midnight(ts)) / 86_400_000);
  if (days <= 0) return `${Math.floor(secs / 3600)} h ago`;
  if (days === 1) return "Yesterday";
  const d = new Date(ts * 1000);
  if (days < 7) return WEEKDAYS[d.getDay()];
  return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}
