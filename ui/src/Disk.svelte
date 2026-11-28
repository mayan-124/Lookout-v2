<script lang="ts" module>
  /** What the search row shows while the Disk view is open. */
  export interface DiskHead {
    title: string;
    /** The path under the title; a part with `go` can be clicked. */
    trail: { name: string; go?: () => void }[];
  }
</script>

<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { onDestroy, onMount, tick } from "svelte";
  import Chart, { type ChartData, type Detail } from "./Chart.svelte";
  import Icon from "./Icon.svelte";
  import { hidesBar } from "./rows";
  import { ui } from "./uistate.svelte";
  import Cleanup from "./Cleanup.svelte";
  import Duplicates from "./Duplicates.svelte";
  import Preview, { type Source } from "./Preview.svelte";
  import { pv } from "./previewui.svelte";
  import { prune, type CNode } from "./chartlayout";
  import { COLOUR_MODES, type ColourMode } from "./chartcolors";
  import { human } from "./chartdraw";
  import { listPath } from "./chartsync";
  import { plain, plain as errorText } from "./errors";

  interface Location {
    label: string;
    path: string;
  }
  interface Progress {
    state: "idle" | "scanning" | "done" | "cancelled" | "failed";
    files: number;
    folders: number;
    bytes: number;
    unreadable: number;
    paused: boolean;
    current: string;
    message: string;
    root: string;
    saved_at: number | null;
  }
  interface Row {
    id: number;
    name: string;
    kind: "folder" | "file" | "others";
    size_disk: number;
    logical: number;
    items: number;
    modified: number;
    percent: number;
    unreadable: boolean;
    link: boolean;
    limited: boolean;
    partial: boolean;
    has_children: boolean;
  }
  interface Stats {
    files: number;
    folders: number;
    unreadable: number;
    folded_folders: number;
    links_skipped: number;
    cloud_folders: number;
    cloud_files: number;
    hard_links: number;
    hard_link_bytes: number;
    volume_used: number;
  }
  interface FileRow {
    idx: number;
    name: string;
    folder: string;
    size_disk: number;
    logical: number;
    modified: number;
  }
  type Tab = "tree" | "largest" | "old";
  interface View {
    node: number;
    crumbs: { id: number; name: string }[];
    rows: Row[];
    total_disk: number;
    total_logical: number;
    items: number;
    stats: Stats;
    scanned_at: number;
  }
  interface Prepared {
    ticket: string;
    action_id: string;
    label: string;
    risk: "safe" | "confirm" | "dangerous";
    preview: { from: string | null; title: string; lines: string[]; warnings: string[] };
  }
  interface Done {
    message: string;
  }
  interface Flat {
    row: Row;
    depth: number;
  }

  let {
    onclose,
    onhide,
    head = $bindable(),
  }: { onclose: () => void; onhide: () => void; head?: DiskHead } = $props();

  let locations: Location[] = $state([]);
  let chosen = $state("");
  // Low impact: one thread held to the Balanced duty (the slower, gentler scan).
  let lowImpact = $state(false);
  // Whether Fast scan (NTFS file table, asks Windows for permission) works for the chosen place.
  let fast = $state<{ available: boolean; reason: string }>({ available: false, reason: "" });
  $effect(() => {
    const p = chosen;
    if (!p) {
      fast = { available: false, reason: "Choose a place first." };
      return;
    }
    invoke<{ available: boolean; reason: string }>("disk_fast_info", { path: p })
      .then((i) => (fast = i))
      .catch(() => (fast = { available: false, reason: "Fast scan is not available." }));
  });
  let tab = $state<Tab>("tree");
  // Which page of the disk view: the scan, the clean-up list or the duplicate finder.
  let page = $state<"disk" | "cleanup" | "dupes">("disk");
  // The last chart looked at is remembered on this PC.
  const CHART_KEY = "lookout.diskchart";
  function lastChart(): "ring" | "treemap" {
    try {
      return localStorage.getItem(CHART_KEY) === "treemap" ? "treemap" : "ring";
    } catch {
      return "ring";
    }
  }
  let chartMode = $state(lastChart());
  // The choices in "More". All off each time the view opens.
  let filterOn = $state(false);
  let fullLegend = $state(false);
  let detailed = $state(false);
  // An item picked in the chart that has no row in the list on screen.
  let chartSel = $state.raw<number[] | null>(null);
  // Raw: the chart tree is replaced whole, never changed in place.
  let chart = $state.raw<ChartData | null>(null);
  let chartLoading = $state(false);
  let colours = $state<ColourMode>("folder");
  let chartQuery = $state("");
  let detail = $state.raw<Detail | null>(null);
  // An item picked in the chart while the list is still opening its folders.
  let picking = $state.raw<number[] | null>(null);
  let minMb = $state(100);
  let olderDays = $state(365);
  let files = $state<{ rows: FileRow[]; note: string }>({ rows: [], note: "" });
  let fileSel = $state(0);
  let removedHits = $state(new Set<number>());
  let progress = $state<Progress | null>(null);
  let view = $state<View | null>(null);
  let focus = $state(0);
  let kids = $state(new Map<number, Row[]>());
  let expanded = $state(new Set<number>());
  let removed = $state(new Set<number>());
  let sort = $state("size");
  let descending = $state(true);
  let selected = $state(-1);
  let notice = $state("");
  let saved: { root: string; saved_at: number } | null = $state(null);
  // The open "Tools" or "More" menu, and the button that opened it.
  let drop = $state.raw<{ kind: "tools" | "more"; back: HTMLElement } | null>(null);
  // `target` and `back` are set by the chart's menu; the list's menu acts on the selected row.
  let menu: { x: number; y: number; target?: Target; back?: HTMLElement } | null = $state.raw(null);
  let menuEl: HTMLElement | undefined = $state();
  let card: { prepared: Prepared; node: number; hit: number; presented: boolean; busy: boolean; error: string } | null =
    $state(null);
  let confirmButton: HTMLButtonElement | undefined = $state();
  let cancelButton: HTMLButtonElement | undefined = $state();
  let listEl: HTMLElement | undefined = $state();
  let timer: ReturnType<typeof setInterval> | undefined;
  // Per-chart expand: one pane at a time grows in place over the content area.
  let exp = $state(false);
  let chartW = $state(300);
  const previewSource = $derived.by<Source | null>(() => {
    if (!finished) return null;
    if (tab === "tree") {
      const node = targetId();
      return node === null ? null : { node };
    }
    const f = shownFiles[fileSel];
    return f ? { hit: f.idx } : null;
  });

  const setExp = (v: boolean) => (exp = v);
  // The page scrolls on a short screen; a card or the expanded chart covers its top.
  let pageEl: HTMLElement | undefined = $state();
  $effect(() => {
    if ((card || exp) && pageEl) pageEl.scrollTop = 0;
  });
  // Drag the divider between the tree and the chart.
  function dragSplit(e: PointerEvent) {
    e.preventDefault();
    const startX = e.clientX;
    const start = chartW;
    const move = (m: PointerEvent) => {
      chartW = Math.min(window.innerWidth - 360, Math.max(240, start - (m.clientX - startX)));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  const scanning = $derived(progress?.state === "scanning");
  const finished = $derived(progress?.state === "done" && view !== null);

  const when = (s: number) => (s ? new Date(s * 1000).toLocaleDateString() : "");

  const flat = $derived.by<Flat[]>(() => {
    const out: Flat[] = [];
    const walk = (id: number, depth: number) => {
      for (const row of kids.get(id) ?? []) {
        if (removed.has(row.id)) continue;
        out.push({ row, depth });
        if (row.kind === "folder" && expanded.has(row.id)) walk(row.id, depth + 1);
      }
    };
    walk(focus, 0);
    return out;
  });

  /** The folder's ten biggest folders: the plain list. */
  const biggest = $derived.by<Flat[]>(() =>
    (kids.get(focus) ?? [])
      .filter((r) => r.kind === "folder" && !removed.has(r.id))
      .sort((a, b) => b.size_disk - a.size_disk)
      .slice(0, 10)
      .map((row) => ({ row, depth: 0 })),
  );
  /** The rows on screen: keys, the chart and the preview follow these. */
  const list = $derived(detailed ? flat : biggest);
  /** What keys and the preview act on: the item picked in the chart, else the list's row. */
  function targetId(): number | null {
    if (chartSel) return chartSel[chartSel.length - 1];
    const r = list[selected]?.row;
    return r && r.kind !== "others" ? r.id : null;
  }

  async function load(node: number) {
    const v = await invoke<View>("disk_view", { node, sort, descending });
    kids.set(node, v.rows);
    kids = new Map(kids);
    return v;
  }

  async function reloadAll() {
    const ids = [focus, ...expanded];
    kids = new Map();
    for (const id of ids) {
      try {
        await load(id);
      } catch (e) {
        expanded.delete(id);
        if (id === focus) notice = errorText(e);
      }
    }
    expanded = new Set(expanded);
  }

  async function show(node: number) {
    cancelPick();
    let next: View;
    try {
      next = await invoke<View>("disk_view", { node, sort, descending });
    } catch (e) {
      notice = errorText(e); // the folder on screen stays
      return;
    }
    focus = node;
    expanded = new Set();
    kids = new Map([[node, next.rows]]);
    view = next;
    chartSel = null;
    selected = list.length ? 0 : -1;
    loadChart();
  }

  let chartSeq = 0;
  async function loadChart() {
    const mine = ++chartSeq;
    const crumbs = view?.crumbs ?? [];
    chartLoading = true;
    try {
      const root = await invoke<CNode>("disk_chart", { node: focus, levels: chartMode === "ring" ? 4 : 2 });
      if (mine === chartSeq) chart = { root, crumbs };
    } catch {
      if (mine === chartSeq) chart = null;
    } finally {
      if (mine === chartSeq) chartLoading = false;
    }
  }

  function setChartMode(mode: "ring" | "treemap") {
    chartMode = mode;
    try {
      localStorage.setItem(CHART_KEY, mode);
    } catch {
      // Not remembered; the chart still changes.
    }
    loadChart();
  }

  function setDetailed(on: boolean) {
    cancelPick();
    detailed = on;
    chartSel = null;
    selected = list.length ? 0 : -1;
  }

  function setColours(mode: ColourMode) {
    colours = mode;
    invoke("set_chart_colors", { mode }).catch((e) => (notice = errorText(e)));
  }

  // What was moved to the Recycle Bin leaves the chart too.
  const shownChart = $derived(chart && { root: prune(chart.root, removed), crumbs: chart.crumbs });
  const selectedPath = $derived(picking ?? chartSel ?? listPath(list, selected));

  // ------------------------------------------------------------ selection sync
  let pickSeq = 0;
  function cancelPick() {
    pickSeq++;
    picking = null;
  }
  const scrollToSelected = () =>
    tick().then(() => listEl?.querySelector<HTMLElement>(`[data-i="${selected}"]`)?.scrollIntoView({ block: "nearest" }));
  function selectRow(i: number) {
    cancelPick();
    chartSel = null;
    selected = i;
  }
  // The chart picked an item: open the folders above it in the list, select it, scroll to it.
  async function selectPath(path: number[]) {
    chartSel = null;
    if (!detailed) {
      // The plain list does not open folders: other items are held by themselves.
      cancelPick();
      selected = path.length === 1 ? list.findIndex((f) => f.row.id === path[0]) : -1;
      if (selected < 0) chartSel = path;
      else scrollToSelected();
      return;
    }
    const mine = ++pickSeq;
    picking = path;
    // Nothing else is selected meanwhile, so no action can hit the wrong row.
    selected = -1;
    for (const id of path.slice(0, -1)) {
      try {
        if (!kids.has(id)) await load(id);
      } catch {
        break;
      }
      if (mine !== pickSeq) return;
      expanded.add(id);
    }
    expanded = new Set(expanded);
    selected = flat.findIndex((f) => f.row.id === path[path.length - 1]);
    picking = null;
    scrollToSelected();
  }

  async function loadFiles() {
    if (tab === "tree") return;
    try {
      files = await invoke("disk_files", { kind: tab, minMb, olderDays });
      fileSel = files.rows.length ? 0 : -1;
    } catch (e) {
      notice = errorText(e);
    }
  }

  function setTab(t: Tab) {
    tab = t;
    menu = null;
    exp = false;
    loadFiles();
  }

  const shownFiles = $derived(files.rows.filter((f) => !removedHits.has(f.idx)));
  const crumbTitle = $derived.by(() => {
    const c = view?.crumbs[view.crumbs.length - 1]?.name ?? "";
    return c.split("\\").filter(Boolean).pop() ?? c;
  });
  // What the totals leave out, so they are not mistaken for the whole drive.
  const skipNote = $derived.by(() => {
    const s = view?.stats;
    if (!s) return "";
    const parts: string[] = [];
    if (s.unreadable) parts.push(`${s.unreadable.toLocaleString()} folder(s) can't be read without admin (Fast scan can read them)`);
    if (s.links_skipped) parts.push(`${s.links_skipped.toLocaleString()} folder link(s) not followed`);
    if (s.cloud_folders) parts.push(`${s.cloud_folders.toLocaleString()} cloud-only folder(s) not opened`);
    if (s.cloud_files) parts.push(`${s.cloud_files.toLocaleString()} cloud-only file(s) take no space on this disk`);
    if (s.hard_links) parts.push(`${s.hard_links.toLocaleString()} file(s) that appear in more than one place are counted once (${human(s.hard_link_bytes)} is not counted twice)`);
    const note = "A file that appears in more than one place (a hard link) has its bytes under one path only, the first one found.";
    return parts.length
      ? `Totals cover what Lookout could read, not necessarily everything on the drive: ${parts.join("; ")}. ${note}`
      : note;
  });
  // Whole-drive scans: what Windows counts as used but the tree does not show.
  const systemLine = $derived.by(() => {
    const s = view?.stats;
    if (!s || view?.node !== 0 || !s.volume_used || s.volume_used <= view.total_disk) return "";
    const gap = human(s.volume_used - view.total_disk);
    if (s.unreadable)
      return `Not readable without admin: ${gap} (folders Lookout can't open, plus system files and metadata). Use Fast scan to include them.`;
    return `System files and metadata: ${gap} (not shown in the tree)`;
  });

  async function poll() {
    try {
      progress = await invoke<Progress | null>("disk_progress");
    } catch {
      return;
    }
    if (progress?.state === "done" && !view) {
      try {
        await show(0);
      } catch (e) {
        notice = errorText(e);
      }
    }
    if (progress && progress.state !== "scanning") stopTimer();
  }
  // The scan runs in the backend either way; the status poll runs only while
  // the window is visible, and catches up once when it is shown again.
  let polling = false;
  const clearTimer = () => {
    if (timer) clearInterval(timer);
    timer = undefined;
  };
  const stopTimer = () => {
    polling = false;
    clearTimer();
  };
  const startTimer = () => {
    clearTimer();
    polling = true;
    if (document.visibilityState === "visible") timer = setInterval(poll, 300);
  };
  function onVisibility() {
    if (!polling) return;
    if (document.visibilityState === "visible") {
      startTimer();
      poll();
    } else {
      clearTimer();
    }
  }

  async function scan(path: string, fastMode = false) {
    if (!path) return;
    notice = "";
    try {
      if (fastMode) await invoke("disk_start_fast", { path });
      else await invoke("disk_start", { path, lowImpact });
    } catch (e) {
      notice = errorText(e); // an earlier result stays on screen
      return;
    }
    view = null;
    chart = null;
    chartSel = null;
    removed = new Set();
    chosen = path;
    startTimer();
    poll();
  }

  async function pickFolder() {
    try {
      const p = await invoke<string | null>("pick_folder");
      if (p) chosen = p;
    } catch (e) {
      notice = errorText(e);
    }
  }

  async function cancel() {
    await invoke("disk_cancel").catch((e) => (notice = errorText(e)));
    startTimer();
  }

  async function save() {
    try {
      await invoke("disk_save");
      saved = await invoke("disk_saved_info");
      notice = "Saved (encrypted). “Delete my data” in Settings deletes it.";
    } catch (e) {
      notice = errorText(e);
    }
  }

  async function loadSaved() {
    try {
      await invoke("disk_load_saved");
      view = null;
      chart = null;
      removed = new Set();
      poll();
    } catch (e) {
      notice = errorText(e);
    }
  }

  async function forgetSaved() {
    try {
      await invoke("disk_delete_saved");
      saved = null;
    } catch (e) {
      notice = errorText(e);
    }
  }

  async function setSort(col: string) {
    if (sort === col) descending = !descending;
    else {
      sort = col;
      descending = col !== "name";
    }
    await reloadAll();
  }

  async function toggle(row: Row) {
    if (row.kind !== "folder" || !row.has_children) return;
    if (expanded.has(row.id)) expanded.delete(row.id);
    else {
      try {
        if (!kids.has(row.id)) await load(row.id);
      } catch (e) {
        notice = errorText(e);
        return;
      }
      expanded.add(row.id);
    }
    expanded = new Set(expanded);
  }

  const current = () => (!chartSel && selected >= 0 ? list[selected]?.row : undefined);

  // ------------------------------------------------------------ actions
  // Every action goes through the backend gate: prepare -> present -> run/confirm.
  const nextFrame = () => new Promise<void>((r) => requestAnimationFrame(() => r()));

  type Target = { node?: number; hit?: number };
  function currentTarget(): Target | undefined {
    if (tab === "tree") {
      const node = targetId();
      return node === null ? undefined : { node };
    }
    const f = shownFiles[fileSel];
    return f ? { hit: f.idx } : undefined;
  }

  async function act(action: string, target: Target | undefined = currentTarget()) {
    if (!target || card) return;
    menu = null;
    notice = "";
    let prepared: Prepared;
    try {
      prepared =
        target.node !== undefined
          ? await invoke<Prepared>("disk_prepare", { action, node: target.node })
          : await invoke<Prepared>("disk_prepare_file", { action, hit: target.hit });
    } catch (e) {
      notice = errorText(e);
      return;
    }
    if (prepared.risk === "safe") {
      try {
        const d = await invoke<Done>("run_action", { ticket: prepared.ticket });
        notice = d.message;
        if (hidesBar(action, ui.hide_after_copy)) onhide();
      } catch (e) {
        notice = errorText(e);
      }
      return;
    }
    card = { prepared, node: target.node ?? -1, hit: target.hit ?? -1, presented: false, busy: false, error: "" };
    await tick();
    await nextFrame();
    try {
      await invoke("present_action", { ticket: prepared.ticket });
    } catch (e) {
      card = null;
      notice = errorText(e);
      return;
    }
    if (card && card.prepared.ticket === prepared.ticket) {
      card.presented = true;
      await tick();
      cancelButton?.focus(); // a stray Enter cannot confirm a deletion
    }
  }

  async function confirm(e: Event) {
    if (!e.isTrusted || !card || !card.presented || card.busy) return;
    const { ticket, action_id } = card.prepared;
    const { node, hit } = card;
    card.busy = true;
    try {
      const d = await invoke<Done>("confirm_action", { ticket });
      notice = d.message;
      if (action_id === "recycle") {
        if (node >= 0) {
          if (chartSel?.includes(node)) chartSel = null;
          removed.add(node);
          removed = new Set(removed);
        }
        if (hit >= 0) {
          removedHits.add(hit);
          removedHits = new Set(removedHits);
        }
      }
      card = null;
    } catch (err) {
      const message = errorText(err);
      if (message.includes("too quickly") && card) {
        card.busy = false;
        card.error = message;
      } else {
        card = null;
        notice = message;
      }
    }
  }

  function dismissCard() {
    if (card) invoke("cancel_action", { ticket: card.prepared.ticket });
    card = null;
  }

  // ------------------------------------------------------------ keyboard
  async function up() {
    if (!view || focus === 0) return;
    const crumbs = view.crumbs;
    await show(crumbs.length >= 2 ? crumbs[crumbs.length - 2].id : 0);
  }

  const PAGES = { disk: "Disk analyzer", cleanup: "Clean up", dupes: "Duplicates" } as const;
  const LISTS = { largest: "Largest 100 files", old: "Old big files" } as const;
  $effect(() => {
    const crumbs = page === "disk" && finished ? (view?.crumbs ?? []) : [];
    head = {
      title: PAGES[page],
      trail:
        crumbs.length && tab !== "tree"
          ? [{ name: LISTS[tab] }]
          : crumbs.map((c, i) => ({ name: c.name, go: i < crumbs.length - 1 ? () => show(c.id) : undefined })),
    };
  });

  /** One step back: an open question or chart, another page or list, a folder up, then Home. */
  export function back() {
    if (card) dismissCard();
    else if (exp) exp = false;
    else if (page !== "disk") page = "disk";
    else if (tab !== "tree") setTab("tree");
    else if (finished && focus !== 0) up();
    else onclose();
  }

  function select(delta: number) {
    if (list.length === 0) return;
    selectRow(Math.min(list.length - 1, Math.max(0, selected + delta)));
    scrollToSelected();
  }

  function onKeydown(e: KeyboardEvent) {
    if (card) {
      if (e.key === "Escape") {
        e.preventDefault();
        dismissCard();
      }
      return;
    }
    const target = e.target as HTMLElement | null;
    const tag = target?.tagName;
    // The treemap's name filter uses Esc itself; it stops the event.
    if (e.key === "Escape") {
      e.preventDefault();
      if (pv.overlay) pv.overlay = false;
      else if (menu) menu = null;
      else if (drop) closeDrop();
      else if (exp) exp = false;
      else if (scanning) cancel();
      else back();
      return;
    }
    if (tag === "SELECT" || tag === "INPUT") return;
    // The other two pages have no list keys; a focused button keeps Enter.
    if (!finished || page !== "disk") return;
    if (e.key === "Enter" && tag === "BUTTON") return;
    if (e.ctrlKey && e.key.toLowerCase() === "e") {
      e.preventDefault();
      act("reveal");
      return;
    }
    if (e.ctrlKey && e.key.toLowerCase() === "c") {
      if (!e.shiftKey && String(window.getSelection())) return; // selected text is copied as text
      e.preventDefault();
      act(e.shiftKey ? "copy_file" : "copy_path");
      return;
    }
    if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
      e.preventDefault();
      const at = tab === "tree" ? `[data-i="${selected}"]` : `[data-f="${fileSel}"]`;
      const r = pageEl?.querySelector(at)?.getBoundingClientRect();
      const target = currentTarget();
      if (r && target) openMenuFor(target, r.left + 48, r.bottom - 8);
      return;
    }
    if (e.key === "Enter" && !e.ctrlKey) {
      e.preventDefault();
      if (!e.repeat) act("open");
      return;
    }
    if (e.key === "Delete" && !e.repeat) {
      e.preventDefault();
      act("recycle");
      return;
    }
    if (e.key === "F5") {
      e.preventDefault();
      scan(progress?.root || chosen);
      return;
    }
    if (tab !== "tree") {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        fileSel = Math.min(shownFiles.length - 1, Math.max(0, fileSel + (e.key === "ArrowDown" ? 1 : -1)));
        tick().then(() => document.querySelector(`[data-f="${fileSel}"]`)?.scrollIntoView({ block: "nearest" }));
      }
      return;
    }
    const row = current();
    if (e.ctrlKey && e.key === "Enter") {
      e.preventDefault();
      if (row?.kind === "folder") show(row.id);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      select(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      select(-1);
    } else if (e.key === "ArrowRight" && row) {
      e.preventDefault();
      if (!detailed) {
        if (row.has_children) show(row.id);
      } else if (row.kind === "folder" && !expanded.has(row.id)) toggle(row);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      if (!detailed) up();
      else if (row && expanded.has(row.id)) toggle(row);
    } else if (e.key === "Backspace") {
      e.preventDefault();
      up();
    }
  }

  // The divider moves with the arrow keys too.
  function splitKey(e: KeyboardEvent) {
    const step = e.key === "ArrowLeft" ? 20 : e.key === "ArrowRight" ? -20 : 0;
    if (!step) return;
    e.preventDefault();
    e.stopPropagation();
    chartW = Math.min(window.innerWidth - 360, Math.max(240, chartW + step));
  }

  async function openDrop(kind: "tools" | "more", e: MouseEvent) {
    e.stopPropagation();
    menu = null;
    if (drop?.kind === kind) {
      drop = null;
      return;
    }
    drop = { kind, back: e.currentTarget as HTMLElement };
    await tick();
    menuEl?.querySelector<HTMLElement>("button:not(:disabled)")?.focus({ preventScroll: true });
  }
  function closeDrop() {
    drop?.back.focus();
    drop = null;
  }
  /** A menu item was chosen. */
  function choose(run: () => void) {
    closeDrop();
    run();
  }

  function openMenuAt(e: MouseEvent) {
    e.preventDefault();
    drop = null;
    menu = { x: Math.min(e.clientX, window.innerWidth - 190), y: Math.min(e.clientY, window.innerHeight - 190) };
  }

  function openMenu(e: MouseEvent, i: number) {
    e.preventDefault();
    drop = null;
    selectRow(i);
    menu = { x: Math.min(e.clientX, window.innerWidth - 190), y: Math.min(e.clientY, window.innerHeight - 190) };
  }

  /** The menu with the keyboard in it; closing it gives the focus back. */
  async function openMenuFor(target: Target, x: number, y: number) {
    drop = null;
    menu = {
      x: Math.min(x, window.innerWidth - 190),
      y: Math.min(y, window.innerHeight - 190),
      target,
      back: document.activeElement as HTMLElement,
    };
    await tick();
    menuEl?.querySelector("button")?.focus({ preventScroll: true });
  }
  const openChartMenu = (path: number[], x: number, y: number) =>
    openMenuFor({ node: path[path.length - 1] }, x, y);

  function menuKey(e: KeyboardEvent) {
    const items = [...(menuEl?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? [])];
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      items[(at + (e.key === "ArrowDown" ? 1 : items.length - 1)) % items.length]?.focus();
    } else if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      menu?.back?.focus();
      menu = null;
      if (drop) closeDrop();
    } else if (e.key !== "Enter" && e.key !== " ") return;
    // Enter and Space press the focused item; the view's own keys stay out.
    e.stopPropagation();
  }

  let scanButton: HTMLButtonElement | undefined = $state();

  onMount(async () => {
    try {
      locations = await invoke<Location[]>("disk_locations");
      chosen = locations[0]?.path ?? "";
      saved = await invoke("disk_saved_info");
      progress = await invoke<Progress | null>("disk_progress");
    } catch {
      /* the view still opens; Scan reports the error */
    }
    // Opened to scan: Enter starts it. Results already on screen keep their keys.
    await tick();
    if (!finished) scanButton?.focus();
    invoke<ColourMode>("get_chart_colors")
      .then((m) => (colours = m))
      .catch(() => {});
  });

  // Closing the view frees the scan; nothing is kept unless it was saved.
  onDestroy(() => {
    stopTimer();
    invoke("disk_close").catch(() => {});
  });

  const arrow = (c: string) => (sort === c ? (descending ? " ▼" : " ▲") : "");

  // The long help, kept as tooltips.
  const KEYS =
    "Space preview · ↑↓ move · → go into or expand · Enter open · Ctrl+Enter go into · Backspace up · Ctrl+E show in folder · Ctrl+C copy path · Ctrl+Shift+C copy file · Del Recycle Bin · right-click for a menu";
  const CHART_HELP =
    "Click a folder to go into it (or scroll the wheel forward); Backspace or scroll back to go up. Right-click for a menu.";
  const FAST_HELP = "Fast scan reads the drive's file table. Windows will ask for permission.";
  const totalsTip = $derived.by(() => {
    if (!view) return "";
    const folded = view.stats.folded_folders
      ? `Very large scan: ${view.stats.folded_folders.toLocaleString()} folders have no row of their own (their sizes are still counted in the folder above).`
      : "";
    return [`${human(view.total_logical)} file size · ${view.items.toLocaleString()} items.`, folded, skipNote]
      .filter(Boolean)
      .join(" ");
  });
</script>

<svelte:window onkeydown={onKeydown} onclick={() => (menu = drop = null)} />
<svelte:document onvisibilitychange={onVisibility} />

{#snippet theChart(big: boolean)}
  <Chart
    data={shownChart}
    mode={chartMode}
    {colours}
    selected={selectedPath}
    loading={chartLoading}
    {big}
    {filterOn}
    {fullLegend}
    bind:query={chartQuery}
    ondrill={(id) => show(id)}
    onup={up}
    onselect={selectPath}
    onmenu={openChartMenu}
    onhover={(d) => (detail = d)}
  />
{/snippet}

{#snippet detailLine()}
  <p class="keys detail" title={detail?.path}>
    {#if detail}
      <strong>{detail.name}</strong> · {human(detail.size)} · {detail.share.toFixed(detail.share < 10 ? 1 : 0)}% ·
      {detail.items.toLocaleString()} item{detail.items === 1 ? "" : "s"}{detail.modified ? ` · modified ${when(detail.modified)}` : ""}
    {/if}
  </p>
{/snippet}

{#snippet chartToggle()}
  <div class="toggle" role="group" aria-label="Chart type" title={CHART_HELP}>
    <button class:on={chartMode === "ring"} aria-pressed={chartMode === "ring"} onclick={() => setChartMode("ring")}>Ring</button>
    <button class:on={chartMode === "treemap"} aria-pressed={chartMode === "treemap"} onclick={() => setChartMode("treemap")}>Treemap</button>
  </div>
{/snippet}

{#snippet item(label: string, run: () => void, checked?: boolean, disabled?: boolean, tip?: string)}
  <button
    type="button"
    role={checked === undefined ? "menuitem" : "menuitemcheckbox"}
    aria-checked={checked}
    {disabled}
    title={tip}
    onclick={() => choose(run)}><span class="tick" aria-hidden="true">{checked ? "✓" : ""}</span>{label}</button
  >
{/snippet}

{#snippet expandBtn()}
  <button class="xbtn" type="button" data-no-drag aria-label="Expand chart" title="Expand chart" onclick={(e) => { e.stopPropagation(); exp = true; }}>
    <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 6V2h4M14 10v4h-4M10 2h4v4M6 14H2v-4" /></svg>
  </button>
{/snippet}

<section class="disk" class:covered={!!card || exp} aria-label="Disk analyzer" bind:this={pageEl}>
  <div class="controls">
    {#if page === "disk"}
      <select bind:value={chosen} disabled={scanning} aria-label="Location">
        {#each locations as l}<option value={l.path}>{l.label} — {l.path}</option>{/each}
        {#if chosen && !locations.some((l) => l.path === chosen)}<option value={chosen}>{chosen}</option>{/if}
      </select>
      <button class="ibtn" type="button" title="Choose folder…" aria-label="Choose folder" onclick={pickFolder} disabled={scanning}>
        <Icon name="folder" />
      </button>
      {#if scanning}
        <button class="btn" onclick={cancel}>Cancel</button>
      {:else}
        <button
          bind:this={scanButton}
          class="btn primary"
          title="Scans only when you press this (F5). Closing this view frees the data."
          onclick={() => scan(chosen)}
          disabled={!chosen}>{finished && chosen === progress?.root ? "Rescan" : "Scan"}</button
        >
      {/if}
    {/if}
    {#if page === "disk" && scanning && progress}
      <span class="status progress" role="status" title={progress.current}>
        {progress.paused ? "Paused until Lookout is resumed ·" : "Scanning…"}
        {progress.files.toLocaleString()} files · {human(progress.bytes)}
        {#if progress.unreadable}· {progress.unreadable.toLocaleString()} can't read{/if}
      </span>
    {:else}
      <span class="progress"></span>
    {/if}
    <button class="btn small" type="button" aria-haspopup="menu" aria-expanded={drop?.kind === "tools"} onclick={(e) => openDrop("tools", e)}>Tools ▾</button>
    {#if page === "disk"}
      <button class="btn small" type="button" aria-haspopup="menu" aria-expanded={drop?.kind === "more"} onclick={(e) => openDrop("more", e)}>More ▾</button>
    {/if}
  </div>

  {#if drop}
    <div class="ctxmenu drop" role="menu" tabindex="-1" bind:this={menuEl} onkeydown={menuKey}>
      {#if drop.kind === "tools"}
        {#each Object.entries(PAGES) as [id, name]}
          {@render item(name, () => (page = id as typeof page), page === id)}
        {/each}
      {:else}
        {@render item("Fast scan (admin)", () => scan(chosen, true), undefined, scanning || !chosen || !fast.available, fast.available ? FAST_HELP : fast.reason)}
        {@render item("Low impact", () => (lowImpact = !lowImpact), lowImpact, scanning, "Slower, but lighter on your PC")}
        <hr />
        {#each COLOUR_MODES as m}
          {@render item(`Colour by ${m.label.toLowerCase()}`, () => setColours(m.id), colours === m.id)}
        {/each}
        {@render item("Detailed legend", () => (fullLegend = !fullLegend), fullLegend, colours !== "type", "Every file type, when colouring by type")}
        {@render item("Filter by name", () => { filterOn = !filterOn; chartQuery = ""; }, filterOn, chartMode !== "treemap", "Filters the treemap")}
        <hr />
        {@render item("All files and folders", () => { setTab("tree"); setDetailed(!detailed); }, detailed, !finished, "The detailed list, with sorting and folders that open in place")}
        {@render item("Largest 100 files", () => setTab(tab === "largest" ? "tree" : "largest"), tab === "largest", !finished)}
        {@render item("Old big files", () => setTab(tab === "old" ? "tree" : "old"), tab === "old", !finished)}
        <hr />
        {@render item("Save this scan", save, undefined, !finished || !!progress?.saved_at, "Kept encrypted on this PC")}
        {#if saved}
          {@render item(`Open saved scan (${when(saved.saved_at)})`, loadSaved, undefined, scanning, saved.root)}
          {@render item("Delete saved scan", forgetSaved, undefined, scanning)}
        {/if}
      {/if}
    </div>
  {/if}

  {#if page === "disk"}

  {#if lowImpact}<p class="status one">Low impact is on: scans are slower and lighter.</p>{/if}
  {#if progress?.state === "cancelled"}
    <p class="status">Scan cancelled and nothing was kept. Press Scan to start again.</p>
  {:else if progress?.state === "failed"}
    <p class="status warn" role="alert">{progress.message ? plain(progress.message) : "That location could not be scanned. Choose another one."}</p>
  {/if}
  {#if notice}<p class="status" role="status">{notice}</p>{/if}

  {#if finished && view}
    {#if progress?.saved_at}
      <p class="status one">Saved scan from {when(progress.saved_at)}. Scan again for current sizes.</p>
    {/if}
    {#if systemLine && tab === "tree"}<p class="warning one" role="note" title={systemLine}>{systemLine}</p>{/if}

    {#if tab === "old"}
      <div class="picker">
        <label class="low">Larger than
          <select bind:value={minMb} onchange={loadFiles}>
            <option value={10}>10 MB</option><option value={50}>50 MB</option><option value={100}>100 MB</option>
            <option value={500}>500 MB</option><option value={1024}>1 GB</option><option value={5120}>5 GB</option>
          </select>
        </label>
        <label class="low">not modified for
          <select bind:value={olderDays} onchange={loadFiles}>
            <option value={30}>1 month</option><option value={90}>3 months</option><option value={180}>6 months</option>
            <option value={365}>1 year</option><option value={730}>2 years</option><option value={1825}>5 years</option>
          </select>
        </label>
      </div>
    {/if}

    {#if tab !== "tree"}
      {#if files.note}<p class="warning" role="note">{files.note}</p>{/if}
      <div class="split" style:grid-template-columns={`minmax(0, 1fr) 6px ${chartW}px`}>
      <div class="left">
      <div class="head files" role="row" title={KEYS}>
        <span>Name</span><span>Folder</span><span class="c-size">Space used</span><span class="c-mod">Modified</span>
      </div>
      <ul class="rows" role="listbox" aria-label="Files">
        {#each shownFiles as f, i (f.idx)}
          <li
            role="option"
            aria-selected={i === fileSel}
            class="filerow tablerow"
            class:selected={i === fileSel}
            data-f={i}
            onclick={() => (fileSel = i)}
            oncontextmenu={(e) => { fileSel = i; openMenuAt(e); }}
            onkeydown={() => {}}
          >
            <span class="c-name"><span class="icon"><Icon name="file" /></span><span class="nm">{f.name}</span></span>
            <span class="nm dim" title={f.folder}>{f.folder}</span>
            <span class="c-size">{human(f.size_disk)}</span>
            <span class="c-mod">{when(f.modified)}</span>
          </li>
        {/each}
        {#if shownFiles.length === 0}<li class="none">{tab === "old" ? "No files match. Choose a smaller size or a shorter time." : "No large files here. Scan another place."}</li>{/if}
      </ul>
      </div>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <div class="grip" role="separator" tabindex="0" aria-orientation="vertical" aria-label="Resize with the Left and Right keys" aria-valuenow={chartW} onpointerdown={dragSplit} onkeydown={splitKey}></div>
      <aside class="chartpane"><Preview source={previewSource} /></aside>
      </div>
    {:else}
    <div class="split" style:grid-template-columns={`minmax(0, 1fr) 6px ${chartW}px`}>
    <div class="left">
    <div class="bighead" title={KEYS}>
      <span class="label-caps">{detailed ? "All files and folders" : "Biggest folders"}</span>
      <span class="total" title={totalsTip}>{human(view.total_disk)} used</span>
    </div>
    {#if !detailed}
      <ul class="rows" role="listbox" aria-label="Biggest folders" bind:this={listEl}>
        {#each biggest as f, i (f.row.id)}
          <li
            role="option"
            class="bigrow tablerow"
            aria-selected={i === selected}
            class:selected={i === selected}
            data-i={i}
            onclick={(e) => {
              selectRow(i);
              // The second click of a double click would land in the next folder.
              if (e.detail < 2 && f.row.has_children) show(f.row.id);
            }}
            oncontextmenu={(e) => openMenu(e, i)}
            onkeydown={() => {}}
          >
            <span class="c-name"><span class="icon"><Icon name="folder" /></span><span class="nm">{f.row.name}</span></span>
            <span class="bar"><span class="fill" style:width={`${f.row.percent}%`}></span></span>
            <span class="c-size">
              {#if f.row.unreadable}<em class="bad">can't read</em>
              {:else if f.row.link}<em>not scanned</em>
              {:else}{f.row.partial ? "≥ " : ""}{human(f.row.size_disk)}{/if}
            </span>
          </li>
        {/each}
        {#if biggest.length === 0}<li class="none">No folders in here. Press Backspace to go up, or turn on "All files and folders" in More.</li>{/if}
      </ul>
    {:else}
    <div class="head" role="row">
      <button class="c-name" onclick={() => setSort("name")}>Name{arrow("name")}</button>
      <span class="c-bar">Share of folder</span>
      <button class="c-size" onclick={() => setSort("size")}>Space used{arrow("size")}</button>
      <button class="c-items" onclick={() => setSort("items")}>Items{arrow("items")}</button>
      <button class="c-mod" onclick={() => setSort("modified")}>Modified{arrow("modified")}</button>
    </div>
    <ul class="rows" role="tree" bind:this={listEl}>
      {#each flat as f, i (f.row.id)}
        <li
          role="treeitem"
          class="tablerow"
          aria-selected={i === selected}
          aria-expanded={f.row.kind === "folder" && f.row.has_children ? expanded.has(f.row.id) : undefined}
          class:selected={i === selected}
          data-i={i}
          onclick={() => selectRow(i)}
          ondblclick={() => f.row.kind === "folder" && show(f.row.id)}
          oncontextmenu={(e) => openMenu(e, i)}
          onkeydown={() => {}}
        >
          <span class="c-name" style:padding-left={`${f.depth * 16}px`}>
            {#if f.row.kind === "folder" && f.row.has_children}
              <button class="chev" aria-label="Expand" onclick={(e) => { e.stopPropagation(); toggle(f.row); }}>
                {expanded.has(f.row.id) ? "▾" : "▸"}
              </button>
            {:else}<span class="chev"></span>{/if}
            {#if f.row.kind !== "others"}<span class="icon"><Icon name={f.row.kind} /></span>{/if}
            <span class="nm" class:dim={f.row.kind === "others"}>{f.row.name}</span>
            {#if f.row.link}<em>link, not followed</em>{/if}
            {#if f.row.limited}<em title="Part of what is inside is counted but not listed">partly listed</em>{/if}
          </span>
          <span class="c-bar">
            <span class="bar"><span class="fill" style:width={`${f.row.percent}%`}></span></span>
            <span class="pct">{f.row.unreadable ? "" : `${f.row.percent.toFixed(f.row.percent < 10 ? 1 : 0)}%`}</span>
          </span>
          <span class="c-size">
            {#if f.row.unreadable}<em class="bad">can't read</em>
            {:else if f.row.link}<em>not scanned</em>
            {:else}{f.row.partial ? "≥ " : ""}{human(f.row.size_disk)}{/if}
          </span>
          <span class="c-items">{f.row.unreadable || f.row.link ? "" : f.row.items.toLocaleString()}</span>
          <span class="c-mod">{when(f.row.modified)}</span>
        </li>
      {/each}
      {#if flat.length === 0}<li class="none">This folder is empty. Press Backspace to go up.</li>{/if}
    </ul>
    {/if}
    </div>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <div class="grip" role="separator" tabindex="0" aria-orientation="vertical" aria-label="Resize with the Left and Right keys" aria-valuenow={chartW} onpointerdown={dragSplit} onkeydown={splitKey}></div>
    <aside class="chartpane" aria-label="Chart">
      <div class="pbar" data-tauri-drag-region>
        {@render chartToggle()}
        {@render expandBtn()}
      </div>
      <!-- One chart at a time: none stays behind the expanded one. -->
      {#if !exp}
        {@render theChart(false)}
        {@render detailLine()}
      {/if}
      <!-- The plain view keeps only the large preview that Space opens. -->
      <Preview source={previewSource} quiet={!detailed} />
    </aside>
    </div>
    {/if}
  {/if}

  {#if exp && tab === "tree" && finished}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="lbback" onclick={() => (exp = false)}>
      <div class="lbox" role="dialog" tabindex="-1" aria-label="Chart" onclick={(e) => { e.stopPropagation(); menu = null; }}>
        <div class="lbbar">
          {@render chartToggle()}
          <span class="lbtitle">{crumbTitle}</span>
          <button class="xbtn" type="button" data-no-drag aria-label="Close" title="Close (Esc)" onclick={() => (exp = false)}>
            <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M3.5 3.5l9 9M12.5 3.5l-9 9" /></svg>
          </button>
        </div>
        <div class="lbbody">
          <div class="lbchart">{@render theChart(true)}</div>
          <div class="lbside">{@render detailLine()}<Preview source={previewSource} /></div>
        </div>
      </div>
    </div>
  {/if}

  {#if menu}
    {@const target = menu.target}
    <div class="ctxmenu" role="menu" tabindex="-1" bind:this={menuEl} onkeydown={menuKey} style:left={`${menu.x}px`} style:top={`${menu.y}px`}>
      <button role="menuitem" onclick={() => act("open", target)}>Open</button>
      <button role="menuitem" onclick={() => act("copy_path", target)}>Copy path</button>
      <button role="menuitem" onclick={() => act("copy_file", target)}>Copy file</button>
      <button role="menuitem" onclick={() => act("reveal", target)}>Show in folder</button>
      <button role="menuitem" onclick={() => act("recycle", target)}>Move to Recycle Bin…</button>
    </div>
  {/if}

  {:else if page === "cleanup"}
    <Cleanup gentle={lowImpact} />
  {:else}
    <Duplicates {locations} bind:chosen {pickFolder} gentle={lowImpact} />
  {/if}

  {#if card}
    {@const p = card.prepared}
    <div class="scrim">
      <div class="card" role="alertdialog" aria-labelledby="dk-title">
        <span class="label-caps">Needs confirmation</span>
        <h3 id="dk-title">{p.preview.title}</h3>
        {#each p.preview.lines as line}<p class="line">{line}</p>{/each}
        {#each p.preview.warnings as w}<p class="warning">{w}</p>{/each}
        {#if card.error}<p class="warning" role="alert">{card.error}</p>{/if}
        <div class="buttons">
          <button class="btn" bind:this={cancelButton} onclick={dismissCard}>Cancel <kbd>Esc</kbd></button>
          <button class="btn primary" bind:this={confirmButton} disabled={!card.presented || card.busy} onclick={confirm}>
            {p.label}
          </button>
        </div>
      </div>
    </div>
  {/if}
</section>

<style>
  .disk {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 16px;
    overflow: auto;
    flex: 1;
    min-height: 0;
    font-size: 14px;
  }
  .disk.covered {
    overflow: hidden;
  }
  .controls {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .controls select {
    flex: 0 1 280px;
    min-width: 120px;
  }
  .progress {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .ibtn {
    all: unset;
    box-sizing: border-box;
    flex: none;
    width: 30px;
    height: 30px;
    display: grid;
    place-items: center;
    border-radius: 8px;
    border: 1px solid var(--glass-border);
    background: var(--field-bg);
    color: var(--text-soft);
    cursor: pointer;
  }
  .ibtn:hover {
    color: var(--text);
    border-color: var(--hover-border);
  }
  .ibtn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .ibtn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .ctxmenu.drop {
    position: absolute;
    top: 48px;
    right: 16px;
    left: auto;
    max-height: calc(100% - 56px);
    overflow-y: auto;
    z-index: 30;
  }
  .drop button {
    flex: none;
  }
  .drop button:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .drop hr {
    width: 100%;
    margin: 3px 0;
    border: 0;
    border-top: 1px solid var(--border);
  }
  .tick {
    display: inline-block;
    width: 16px;
  }
  .one {
    flex: none;
    margin: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .bighead {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 8px;
  }
  li.bigrow {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 110px 84px;
    align-items: center;
    gap: 10px;
    padding: 6px 8px;
    cursor: pointer;
  }
  li.bigrow:hover {
    background: var(--accent-soft);
  }
  li.bigrow .bar {
    flex: none;
  }
  .picker {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    align-items: center;
  }
  select {
    flex: 1;
    min-width: 180px;
  }
  .low {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--text-soft);
  }
  .toggle {
    display: flex;
    gap: 6px;
  }
  .toggle button {
    all: unset;
    box-sizing: border-box;
    cursor: pointer;
    padding: 5px 16px;
    border-radius: 999px;
    border: 1px solid var(--glass-border);
    background: var(--field-bg);
    color: var(--text-soft);
    font-size: 13px;
  }
  .toggle button:hover {
    color: var(--text);
    border-color: var(--hover-border);
  }
  .toggle button.on {
    background: var(--accent-bg);
    border-color: var(--accent-bg);
    color: var(--accent-on);
    font-weight: 600;
  }
  .toggle button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .split {
    display: grid;
    grid-template-rows: minmax(0, 1fr);
    gap: 14px;
    flex: 1 0 180px; /* the list never shrinks to nothing */
    min-height: 0;
  }
  .left {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
  }
  .grip {
    cursor: col-resize;
    border-radius: 3px;
    background: var(--border);
    opacity: 0.5;
  }
  .grip:hover,
  .grip:focus-visible {
    background: var(--accent);
    opacity: 1;
  }
  .split {
    position: relative;
    overflow: hidden;
  }
  .left { grid-column: 1; }
  .grip { grid-column: 2; }
  .chartpane { grid-column: 3; }
  .pbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    min-height: 30px;
    flex: none;
  }
  .xbtn {
    all: unset;
    box-sizing: border-box;
    margin-left: auto;
    width: 26px;
    height: 26px;
    display: grid;
    place-items: center;
    border-radius: 8px;
    cursor: pointer;
    color: var(--text-soft);
    border: 1px solid var(--glass-border);
    background: var(--field-bg);
  }
  .xbtn:hover {
    color: var(--text);
    border-color: var(--hover-border);
  }
  .xbtn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .detail {
    min-height: 1.5em;
    overflow-wrap: anywhere;
  }
  .detail strong {
    color: var(--text);
  }
  .lbback {
    position: absolute;
    inset: 0;
    z-index: 20;
    padding: 16px;
    display: flex;
    background: var(--lightbox-scrim);
    animation: fadein 160ms ease-out;
  }
  .lbox {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px;
    border-radius: 14px;
    border: 1px solid var(--glass-border);
    background: var(--base);
    animation: pop 160ms ease-out;
  }
  .lbbar {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .lbtitle {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--text-soft);
  }
  .lbbody {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 14px;
  }
  .lbchart {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .lbside {
    flex: none;
    width: 280px;
    min-height: 0;
    overflow-y: auto;
  }
  @keyframes fadein {
    from { opacity: 0; }
    to { opacity: 1; }
  }
  @keyframes pop {
    from { opacity: 0; transform: scale(0.97); }
    to { opacity: 1; transform: none; }
  }
  @media (prefers-reduced-motion: reduce) {
    .lbback,
    .lbox { animation: none; }
  }
  .chartpane {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 0;
    min-width: 0;
    overflow-y: auto;
  }
  .head.files,
  li.filerow {
    display: grid;
    grid-template-columns: minmax(120px, 2fr) minmax(140px, 3fr) 92px 86px;
    gap: 8px;
    align-items: center;
  }
  li.filerow {
    padding: 4px 8px;
  }
  .status {
    margin: 0;
    color: var(--text-soft);
    font-size: 13px;
  }
  .status.warn {
    color: var(--danger);
  }
  .total {
    color: var(--text-soft);
    font-family: var(--font-code);
    font-size: 12px;
  }
  .head,
  li[role="treeitem"] {
    display: grid;
    grid-template-columns: minmax(150px, 3fr) minmax(90px, 1.4fr) 92px 70px 86px;
    align-items: center;
    gap: 8px;
  }
  .head {
    color: var(--muted);
    font-size: 12px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    border-bottom: 1px solid var(--border);
    padding: 4px 8px;
  }
  .head button {
    all: unset;
    cursor: pointer;
  }
  .head button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .c-size,
  .c-items {
    text-align: right;
  }
  .c-size,
  .c-items,
  .c-mod {
    font-family: var(--font-code);
    font-size: 13px;
  }
  .head .c-size,
  .head .c-items,
  .head .c-mod {
    font-family: inherit;
    font-size: 12px;
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    flex: 1;
    min-height: 0;
  }
  li[role="treeitem"] {
    padding: 4px 8px;
    cursor: default;
  }
  li[role="treeitem"]:hover {
    background: var(--accent-soft);
  }
  .c-name {
    display: flex;
    align-items: center;
    min-width: 0;
    gap: 4px;
  }
  .nm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chev {
    all: unset;
    width: 16px;
    flex: none;
    text-align: center;
    cursor: pointer;
    color: var(--text-soft);
  }
  .chev:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  em {
    color: var(--muted);
    font-size: 12px;
    font-style: normal;
    white-space: nowrap;
  }
  em.bad {
    color: var(--danger);
  }
  .c-bar {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .bar {
    flex: 1;
    height: 8px;
    border-radius: 4px;
    background: var(--border);
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--c0);
  }
  .pct {
    width: 38px;
    text-align: right;
    font-family: var(--font-code);
    font-size: 12px;
    color: var(--text-soft);
  }
  .none {
    color: var(--muted);
    padding: 8px;
  }
  .keys {
    margin: 0;
    color: var(--muted);
    font-size: 12px;
  }
  .scrim {
    position: absolute;
    inset: 0;
    background: var(--scrim);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 20;
  }
  .card {
    background: var(--panel);
    border: 1px solid var(--border-strong);
    border-radius: 10px;
    padding: 16px 18px;
    max-width: 460px;
  }
  .card h3 {
    margin: 6px 0 10px;
    font-size: 20px;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .line {
    margin: 3px 0;
    color: var(--text-soft);
    font-family: var(--font-code);
    font-size: 13px;
    word-break: break-all;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 14px;
  }
</style>
