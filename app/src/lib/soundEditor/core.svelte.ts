// 音色エディタの状態・履歴・音のつなぎ。
//
// - 楽器の画面(editors/*.ts)は「音色の値 d」を持ち、つまみや絵を動かすと d を書き換えて描き直す。
//   離したときに pushHist(言葉) を呼ぶと、確定した値との差を Command(set_param など)にして 1 件の編集として当てる。
// - ドラッグ中は d と確定した値の差を preview_edit で音にだけ当てる(履歴には残さない)。
// - 取り消しはトラックごと: いちばん新しい編集がこのトラックのものなら普通の取り消し、そうでなければ
//   「この変更だけ取り消す」(revert)で戻す。AI がこのトラックの音色を変えたときも同じ並びに積む。
// - A(作り込む前)を聴いている間は、開いたときの音源を試聴に当て、画面もその値に固定して編集させない。
// - 画面だけの設定(UI_KEYS: どれを調整しているか・音域・道具など)は音色に入れず、取り消しでも戻さない。
import * as api from "../api";
import { tr } from "../i18n.svelte";
import { soundEditorStore } from "../selection.svelte";
import { showToast } from "../toast.svelte";
import type { EntrySummary, ParamView, Project, Track } from "../types";
import { clone } from "./dom";

export type Data = Record<string, any>;

/** つまみの今の値(get_track_params の current。書いていないつまみは既定値) */
export type Params = Record<string, any>;

export interface Loaded {
  params: Params;
  /** つまみの定義(範囲・選択肢・説明)。画面を定義から組み立てる楽器で使う */
  specs: ParamView[];
  track: Track;
  project: Project;
}

/** 楽器ごとの画面 */
export interface Editor {
  /** 内蔵の音源の名前(fm4 など)か、device の種類(sampler / sfz) */
  kind: string;
  title: () => string;
  /** 音色の値を、つまみの今の値(と device)から作る。画面だけの設定は入れない */
  load(l: Loaded): Data | Promise<Data>;
  /** 画面だけの設定の初期値(初めて開いたとき) */
  uiInit?(): Data;
  /** 音色の値 → つまみの値(set_param する物。名前 → 値) */
  params(d: Data): Params;
  /** つまみ以外に当てる Command(device の差し替えなど)。prev → next */
  extraCommands?(trackId: string, prev: Data, next: Data): unknown[];
  /** つまみ以外の中身の印(ウェーブテーブルの作り方の手順など)。変わったら commit で当てる */
  signature?(d: Data): string;
  /** 印が変わったときの確定(つまみの差 cmds も一緒に 1 件の編集にする)。entry_id と、確定した値へ足す物を返す */
  commit?(cmds: unknown[], label: string, next: Data): Promise<{ entry_id: string; patch?: Data }>;
  /** 印が変わっている間の試聴に足す Command(仮のテーブルなど) */
  previewExtra?(next: Data): Promise<unknown[]>;
  /** 変更をすぐ曲へ反映せず試作にため、「適用」で 1 件の編集に束ねて確定する画面か */
  staged?: boolean;
  /** 「LFO・エンベロープも動かす」を切ったときに試聴で 0 にするつまみ */
  staticParams?: Params;
  render(body: HTMLElement): void;
  draw(): void;
  refresh(): void;
  onKey?(m: number, on: boolean): void;
  onDelete?(): boolean;
  help: () => [string, string][];
  /** 開いたとき・読み直したときに、絵の材料を取り直す(素材の波形など) */
  reload?(): void;
  [k: string]: any;
}

export const EDITORS: Record<string, Editor> = {};
export function register(e: Editor) {
  EDITORS[e.kind] = e;
}

/** 画面だけの設定: 音色を変えず、見え方や「どれを調整するか」だけを変える。取り消しの対象にせず、A / B を切り替えても今のまま */
export const UI_KEYS = ["sel", "selSlice", "selCut", "playing", "hit", "specT", "previewNote", "previewHi", "onlyLo", "showShelf", "tool", "selOp", "selKey", "preset", "cam3d", "show3d"];
export const soundOf = (d: Data): Data => {
  const o = { ...d };
  UI_KEYS.forEach((k) => delete o[k]);
  return o;
};
export const uiOf = (d: Data): Data => Object.fromEntries(UI_KEYS.filter((k) => k in d).map((k) => [k, d[k]]));

export const state = {
  /** 作り込んでいるトラック */
  track: "",
  trackName: "",
  /** 楽器(EDITORS の鍵) */
  inst: "",
  ab: "now" as "now" | "before",
  /** トラックごと: 開いたときの音色の値と device(A の音) */
  initial: {} as Record<string, Data>,
  initialDevice: {} as Record<string, unknown>,
  /** トラックごと: 今の値(画面だけの設定を含む) */
  data: {} as Record<string, Data>,
  /** トラックごと: 確定した音色の値(曲に当たっている値) */
  committed: {} as Record<string, Data>,
  abStash: null as Data | null,
  project: null as Project | null,
};

/** 見出しの帯(Svelte)に見せる状態 */
export const view = $state({
  open: false,
  sel: null as string | null,
  ab: "now" as "now" | "before",
  canUndo: false,
  canRedo: false,
  /** 変更をためて「適用」で 1 件にまとめて確定する画面か */
  staged: false,
  /** 曲にまだ反映していない変更の数(パラメータ単位) */
  pendingCount: 0,
  /** 未確定の変更の要約(ツールチップ用) */
  pendingSummary: "",
  loading: false,
  error: null as string | null,
  title: "",
});

export const cur = (): Data => state.data[state.track];
/** 今見せている値(A を聴いている間は作り込む前の値) */
export const shown = cur;
export const ed = (): Editor => EDITORS[state.inst];

/** 画面だけの状態(履歴に入れない): 欄ごとの道具・目盛りの長さ・描き直す欄・ドラッグ */
export const ui: {
  tool: Record<string, string>;
  panes: { draw: () => void }[];
  envT: Record<string, number>;
  envPickNeed: Record<string, number>;
  drag: { snap: string; target: Element; id: number } | null;
  dragCancelled: boolean;
} = { tool: {}, panes: [], envT: {}, envPickNeed: {}, drag: null, dragCancelled: false };

export const toolOf = (id: string, def = "view") => ui.tool[`${state.track}:${id}`] ?? def;
export const setTool = (id: string, t: string) => {
  ui.tool[`${state.track}:${id}`] = t;
  rerender();
};
export const toast = (t: string) => showToast("ok", t);
export const canEdit = () => {
  if (state.ab === "before") {
    showToast("warn", tr("A(作り込む前)を聴いている間は調整できません", "You can't edit while listening to A (before)"));
    return false;
  }
  return true;
};
/** 欄の絵を描き直す(つまみを動かしたときなど) */
export const drawPanes = () => ui.panes.forEach((p) => p.draw());
export function setSel(label: string | null) {
  view.sel = label;
}

// ---- 画面の組み立て ----
let body: HTMLElement | null = null;
let rootEl: HTMLElement | null = null;
export function mountBody(b: HTMLElement | null, root: HTMLElement | null) {
  body = b;
  rootEl = root;
}
/** 楽器の画面を作り直す(押している間の音を止め、A のときは入力を押せなくし、絵の高さをそろえて描く) */
export function rerender() {
  if (!body || !state.inst || !cur()) return;
  stopHeld();
  ui.panes = [];
  ed().render(body);
  if (state.ab === "before")
    body.querySelectorAll<HTMLInputElement | HTMLSelectElement>(".col.center input, .col.right input, .col.right select:not(.trackpick), .col.left input").forEach((i) => {
      if ((i as HTMLInputElement).type === "text") return;
      i.disabled = true;
      i.title = tr("A(作り込む前)を聴いている間は調整できません", "You can't edit while listening to A (before)");
    });
  // 先に描いて絵の下の文(マウスの下の値・説明)を入れてから高さをそろえ、そろえた大きさでもう一度描く
  // (文が後から伸びると、下のつまみが欄からはみ出していた)
  requestAnimationFrame(() => {
    draw();
    alignPaneCanvases();
    draw();
    renderListeners.forEach((f) => f());
  });
}
/** 画面を作り直した(絵が新しくなった)ときの知らせ */
export const renderListeners = new Set<() => void>();
/** 後から届いた物(素材の波形)で作り直す。続けて届く分は 1 回にまとめる。ドラッグ中・押して鳴らしている間は、
 *  終わってから(作り直すと、つまんでいる部品が消えて確定されず、押している音も止まっていた) */
let rerenderPending = false;
let rerenderTimer: ReturnType<typeof setTimeout> | undefined;
export function rerenderWhenIdle() {
  rerenderTimer ??= setTimeout(() => {
    rerenderTimer = undefined;
    if (ui.drag || held.size) rerenderPending = true;
    else rerender();
  }, 50);
}
function flushRerender() {
  if (!rerenderPending || ui.drag || held.size) return;
  rerenderPending = false;
  requestAnimationFrame(() => rerender());
}
/** 絵を描き直す(値が変わったら試聴にも当てる) */
export function draw() {
  if (!state.inst || !EDITORS[state.inst] || !cur()) return;
  ed().draw();
  syncPreview();
}

/** 音域の選択欄の後ろの文: 見出しの行に入るか測って、入らなければ「を表示」→「で弾いたとき」の順に省く */
export function fitRangePick() {
  rootEl?.querySelectorAll<HTMLElement>(".edithead").forEach((h) => {
    const rp = h.querySelector(".rangepick");
    if (!rp) return;
    rp.classList.remove("no-tail", "no-say");
    const need = () => {
      h.style.width = "max-content";
      const w = h.scrollWidth;
      h.style.width = "";
      return w;
    };
    if (need() > h.clientWidth) rp.classList.add("no-tail");
    if (need() > h.clientWidth) rp.classList.add("no-say");
  });
}
/** 下の枠の中で隣り合う欄の見出しの高さと絵の上下をそろえる(道具の行の数が欄ごとに違っても、絵の上下がそろう) */
export function alignPaneCanvases() {
  fitRangePick();
  rootEl?.querySelectorAll(".editpanes").forEach((ep) => {
    const hs = [...ep.querySelectorAll<HTMLElement>(":scope > .pane > .panehead")];
    hs.forEach((h) => {
      h.style.minHeight = h.dataset.reserve ? `${h.dataset.reserve}px` : "";
    });
    const mx = Math.max(0, ...hs.map((h) => h.getBoundingClientRect().height));
    if (hs.length > 1)
      hs.forEach((h) => {
        h.style.minHeight = `${mx}px`;
      });
  });
  rootEl?.querySelectorAll(".editpanes").forEach((ep) => {
    const cs = [...ep.querySelectorAll<HTMLCanvasElement>(":scope > .pane > canvas.fill")];
    if (cs.length < 2) return;
    cs.forEach((c) => {
      c.style.flex = "";
      c.style.marginTop = "";
      c.style.height = "";
    });
    const rs = cs.map((c) => c.getBoundingClientRect());
    const top = Math.max(...rs.map((r) => r.top)),
      bot = Math.min(...rs.map((r) => r.bottom));
    if (bot - top < 48) return;
    cs.forEach((c, i) => {
      c.style.flex = "none";
      c.style.marginTop = `${top - rs[i].top}px`;
      c.style.height = `${bot - top}px`;
    });
  });
}

// ---- 音色の値 ↔ Command ----
const near = (a: unknown, b: unknown) =>
  typeof a === "number" && typeof b === "number" ? Math.abs(a - b) <= Math.max(1e-6, Math.abs(b) * 1e-6) : JSON.stringify(a) === JSON.stringify(b);

/** 確定した値 → 今の値 の差の Command */
export function toCommands(prev: Data, next: Data): unknown[] {
  const e = ed();
  const a = e.params(prev),
    b = e.params(next);
  const out: unknown[] = [];
  for (const [k, v] of Object.entries(b)) {
    if (!near(a[k], v)) out.push({ op: "set_param", track: state.track, path: `device/${k}`, value: v });
  }
  out.push(...(e.extraCommands?.(state.track, prev, next) ?? []));
  return out;
}

// ---- 取り消しの並び(トラックごと) ----
type Undone = { orig: string; mode: "undo" | "revert"; revert?: string; label: string };
const stacks: Record<string, { done: { id: string; label: string }[]; undone: Undone[] }> = {};
const stack = () => (stacks[state.track] ??= { done: [], undone: [] });
/** まとめて確定する画面の、まだ曲へ当てていない試作の並び(トラックごと) */
type DraftStep = { before: Data; after: Data; label: string };
const drafts: Record<string, { head: Data; done: DraftStep[]; undone: DraftStep[] }> = {};
const draftOf = (tid = state.track) => {
  if (!drafts[tid]) drafts[tid] = { head: clone(state.committed[tid] ?? {}), done: [], undone: [] };
  return drafts[tid];
};
function clearDraft(tid = state.track) {
  delete drafts[tid];
}
/** 試作中の画面で、未確定の変更の数と要約を更新する */
function refreshPending() {
  const e = state.inst ? EDITORS[state.inst] : undefined;
  const isStaged = !!e?.staged;
  view.staged = isStaged;
  if (!isStaged || !state.track || !state.committed[state.track]) {
    view.pendingCount = 0;
    view.pendingSummary = "";
    return;
  }
  const active = state.ab === "before" ? state.abStash : cur();
  if (!active) {
    view.pendingCount = 0;
    view.pendingSummary = "";
    return;
  }
  const cmds = toCommands(state.committed[state.track], soundOf(active));
  view.pendingCount = cmds.length;
  if (!cmds.length) {
    view.pendingSummary = "";
    return;
  }
  const names = [...new Set((drafts[state.track]?.done ?? []).map((s) => s.label))];
  view.pendingSummary = names.slice(-5).join(" / ");
}
/** エディタが作った履歴の項目(取り消し・やり直しも)。AI の変更を拾うときに除く */
const ownIds = new Set<string>();
/** もう見た履歴の項目(開いたとき以前の物は積まない) */
const seenIds = new Set<string>();
let queue: Promise<unknown> = Promise.resolve();
function refreshUndo() {
  const s = stack();
  const d = state.inst && EDITORS[state.inst]?.staged ? drafts[state.track] : undefined;
  view.canUndo = s.done.length > 0 || (d?.done.length ?? 0) > 0;
  view.canRedo = (d?.undone.length ?? 0) > 0 || (s.undone.length > 0 && (d?.done.length ?? 0) === 0);
}

/** 離したとき: 確定した値との差を 1 件の編集として当てる(staged な画面では曲へ当てず、試作にためて試聴だけ行う) */
export function pushHist(label: string) {
  if (state.ab === "before" || ui.dragCancelled) return;
  const e = ed();
  const next = soundOf(cur());
  if (e.staged) {
    const d = draftOf();
    if (!toCommands(d.head, next).length) {
      refreshPending();
      refreshUndo();
      return;
    }
    d.done.push({ before: clone(d.head), after: clone(next), label });
    d.head = clone(next);
    d.undone = [];
    refreshPending();
    refreshUndo();
    syncPreview();
    return;
  }
  const prev = state.committed[state.track];
  const cmds = toCommands(prev, next);
  const custom = !!e.commit && !!e.signature && e.signature(prev) !== e.signature(next);
  if (!cmds.length && !custom) return;
  state.committed[state.track] = clone(next);
  // 当てるとエンジンは曲の値に戻る(試聴の差は無くなる)
  lastPreview = "[]";
  const tid = state.track,
    name = state.trackName,
    gen = songGen;
  queue = queue.then(async () => {
    if (gen !== songGen) return;
    try {
      const r = custom ? await e.commit!(cmds, `${name}: ${label}`, next) : await api.applyEdit(cmds, `${name}: ${label}`);
      if (gen !== songGen) return;
      const patch = (r as { patch?: Data }).patch;
      if (patch) {
        Object.assign(state.committed[tid] ?? {}, patch);
        if (state.data[tid]) Object.assign(state.data[tid], patch);
      }
      ownIds.add(r.entry_id);
      seenIds.add(r.entry_id);
      const s = (stacks[tid] ??= { done: [], undone: [] });
      // 履歴の知らせが先に届いて「ほかからの変更」として積まれていたら、言葉だけ差し替える(2 回積まない)
      const dup = s.done.find((x) => x.id === r.entry_id);
      if (dup) dup.label = label;
      else s.done.push({ id: r.entry_id, label });
      s.undone = [];
      refreshUndo();
    } catch {
      // 当てられなかった(applyEdit が知らせる)。曲の値で読み直す
      await reloadFromTrack(true);
    }
  });
  syncPreview();
}

/** 試作にためた変更を 1 件のアクションに束ねて曲へ確定する */
export function commitStaged() {
  if (!canEdit() || !state.track || !cur()) return;
  const e = ed();
  if (!e?.staged) return;
  const next = soundOf(cur());
  const prev = state.committed[state.track];
  const cmds = toCommands(prev, next);
  if (!cmds.length) {
    clearDraft();
    refreshPending();
    refreshUndo();
    return;
  }
  const steps = drafts[state.track]?.done ?? [];
  const uniqLabels = [...new Set(steps.map((s) => s.label))];
  const label =
    uniqLabels.length === 1
      ? uniqLabels[0]
      : cmds.length === 1 && uniqLabels.length > 0
        ? uniqLabels[uniqLabels.length - 1]
        : tr(`音色・配置を調整(${cmds.length} 項目)`, `Apply sound & studio adjustments (${cmds.length} changes)`);
  state.committed[state.track] = clone(next);
  clearDraft();
  lastPreview = "[]";
  refreshPending();
  refreshUndo();
  const tid = state.track,
    name = state.trackName,
    gen = songGen;
  queue = queue.then(async () => {
    if (gen !== songGen) return;
    try {
      const r = await api.applyEdit(cmds, `${name}: ${label}`);
      if (gen !== songGen) return;
      ownIds.add(r.entry_id);
      seenIds.add(r.entry_id);
      const s = (stacks[tid] ??= { done: [], undone: [] });
      const dup = s.done.find((x) => x.id === r.entry_id);
      if (dup) dup.label = label;
      else s.done.push({ id: r.entry_id, label });
      s.undone = [];
      refreshUndo();
      toast(tr(`曲へ適用しました: ${label}`, `Applied to song: ${label}`));
    } catch {
      await reloadFromTrack(true);
    }
  });
  syncPreview();
}

/** 試作にためた変更をすべて捨てて、確定済みの音へ戻す */
export function discardStaged(silent = false) {
  if (!state.track || !state.committed[state.track]) return;
  if (!silent && !canEdit()) return;
  stopAllSounds();
  clearDraft();
  state.data[state.track] = { ...clone(state.committed[state.track]), ...uiOf(cur() ?? {}) };
  refreshPending();
  refreshUndo();
  ed()?.reload?.();
  ed()?.refresh();
  syncPreview();
  if (!silent) toast(tr("未確定の変更を破棄しました", "Discarded uncommitted changes"));
}

/** 取り消し・やり直しの順番待ち(連打で並行に走ると、並びと曲の状態が食い違っていた) */
let histQueue: Promise<unknown> = Promise.resolve();
export function undo() {
  if (state.ab === "before") return showToast("warn", tr("A(作り込む前)を聴いている間は取り消せません", "You can't undo while listening to A (before)"));
  const d = ed()?.staged ? drafts[state.track] : undefined;
  if (d && d.done.length > 0) {
    stopAllSounds();
    const step = d.done.pop()!;
    d.undone.push(step);
    d.head = clone(step.before);
    state.data[state.track] = { ...clone(step.before), ...uiOf(cur()) };
    ed().refresh();
    refreshPending();
    refreshUndo();
    syncPreview();
    toast(tr(`試作を 1 つ戻す: ${step.label}`, `Undo draft: ${step.label}`));
    return;
  }
  histQueue = histQueue.then(doUndo, doUndo);
  return histQueue;
}
export function redo() {
  if (state.ab === "before") return showToast("warn", tr("A(作り込む前)を聴いている間はやり直せません", "You can't redo while listening to A (before)"));
  const d = ed()?.staged ? drafts[state.track] : undefined;
  if (d && d.undone.length > 0) {
    stopAllSounds();
    const step = d.undone.pop()!;
    d.done.push(step);
    d.head = clone(step.after);
    state.data[state.track] = { ...clone(step.after), ...uiOf(cur()) };
    ed().refresh();
    refreshPending();
    refreshUndo();
    syncPreview();
    toast(tr(`試作を 1 つ進める: ${step.label}`, `Redo draft: ${step.label}`));
    return;
  }
  histQueue = histQueue.then(doRedo, doRedo);
  return histQueue;
}
/** 曲の履歴に無くなった項目(エディタの外で取り消された・捨てられた)。並びから外して次へ進む */
const isGone = (e: unknown) => /entry not found/i.test(String(e));
async function doUndo(): Promise<void> {
  await queue;
  const s = stack();
  const h = s.done.pop();
  if (!h) return;
  stopAllSounds();
  try {
    const hist = await api.getHistory(1);
    if (hist.entries[hist.entries.length - 1]?.id === h.id) {
      await api.undo();
      s.undone.push({ orig: h.id, mode: "undo", label: h.label });
    } else {
      const r = await api.revertEntry(h.id);
      ownIds.add(r.entry_id);
      seenIds.add(r.entry_id);
      s.undone.push({ orig: h.id, mode: "revert", revert: r.entry_id, label: h.label });
    }
    toast(tr(`取り消し: ${h.label}`, `Undo: ${h.label}`));
  } catch (e) {
    if (isGone(e)) {
      // 全体の取り消しなどで、もう曲の履歴に無い。外して、次の項目を取り消す
      refreshUndo();
      return s.done.length ? doUndo() : undefined;
    }
    s.done.push(h);
    showToast("error", tr(`取り消せませんでした: ${e}`, `Couldn't undo: ${e}`));
  }
  refreshUndo();
}

async function doRedo(): Promise<void> {
  await queue;
  const s = stack();
  const u = s.undone.pop();
  if (!u) return;
  stopAllSounds();
  try {
    if (u.mode === "undo") {
      const hist = await api.getHistory(1);
      if (hist.redoable[0]?.id !== u.orig) {
        s.undone = [];
        refreshUndo();
        return showToast("warn", tr("取り消した後にほかの編集が入ったので、やり直せません", "Another edit came after the undo, so it can't be redone"));
      }
      await api.redo();
      s.done.push({ id: u.orig, label: u.label });
    } else {
      const r = await api.revertEntry(u.revert!);
      ownIds.add(r.entry_id);
      seenIds.add(r.entry_id);
      s.done.push({ id: r.entry_id, label: u.label });
    }
    toast(tr(`やり直し: ${u.label}`, `Redo: ${u.label}`));
  } catch (e) {
    if (isGone(e)) {
      s.undone = [];
      refreshUndo();
      return showToast("warn", tr("取り消した後にほかの編集が入ったので、やり直せません", "Another edit came after the undo, so it can't be redone"));
    }
    s.undone.push(u);
    showToast("error", tr(`やり直せませんでした: ${e}`, `Couldn't redo: ${e}`));
  }
  refreshUndo();
}

/** 開く直前の履歴を「見た」ことにする(開く前の編集〈トラックを足した編集など〉を取り消しの並びに積まない。
 *  積むと、取り消しを続けたときにトラックそのものまで消えていた) */
export function primeHistory(entries: EntrySummary[]) {
  for (const e of entries) seenIds.add(e.id);
}

/** 履歴に入った、このトラックの音色の変更(AI・ほかの画面)を取り消しの並びに積む */
export function noteHistory(entries: EntrySummary[]) {
  if (primeNext) {
    // 曲を切り替えた直後の履歴は、開く前からあったもの
    primeNext = false;
    primeHistory(entries);
    return refreshUndo();
  }
  trimIds(seenIds);
  trimIds(ownIds);
  for (const e of entries) {
    if (seenIds.has(e.id)) continue;
    seenIds.add(e.id);
    if (!view.open || ownIds.has(e.id) || e.reverts) continue;
    const mine = e.targets.some((t) => t.kind === "track" && t.id === state.track);
    const clipOrNote = e.targets.some((t) => t.kind === "clip" || t.kind === "note");
    if (!mine || clipOrNote) continue;
    const s = stack();
    if (s.done.some((x) => x.id === e.id)) continue;
    s.done.push({ id: e.id, label: e.label });
    s.undone = [];
  }
  refreshUndo();
}

// ---- 試聴(ドラッグ中の値・A の音・このトラックだけ) ----
let lastPreview = "[]";
let previewRaf = 0;
let previewSeq = 0;
/** 「このトラックだけ」(ほかのトラックを止めて聴く。曲には残さない) */
export const listen = $state({ solo: false, chord: false, moveMod: true });
export function syncPreview() {
  if (previewRaf) return;
  previewRaf = requestAnimationFrame(async () => {
    previewRaf = 0;
    // 閉じた・楽器を切り替えた後に届いた予約は捨てる
    if (!state.track || !cur() || !EDITORS[state.inst] || !view.open) return;
    const seq = ++previewSeq;
    const e = ed();
    const cmds: unknown[] = [];
    if (state.ab === "before") cmds.push({ op: "set_device", track: state.track, device: state.initialDevice[state.track] });
    else {
      cmds.push(...toCommands(state.committed[state.track], soundOf(cur())));
      // 作り方の手順が変わっている間は、仮のテーブルなどを当てる(作るのに時間がかかるので、後から来た物だけ使う)
      if (e.previewExtra && e.signature && e.signature(state.committed[state.track]) !== e.signature(cur())) {
        const sig0 = e.signature(cur());
        if (sig0 === lastExtraSig) cmds.push(...lastExtra);
        else if (extraBusy) {
          // 作っている最中(描きながらだと毎フレーム要求が積み重なっていた)。終わったら最新の値で作り直す
          // この回は無かったことにする(作っている最中の結果は捨てずに使う)
          previewSeq = seq - 1;
          extraAgain = true;
          return;
        } else {
          extraBusy = true;
          try {
            const extra = await e.previewExtra(soundOf(cur()));
            if (seq !== previewSeq) return;
            lastExtraSig = sig0;
            lastExtra = extra;
            cmds.push(...extra);
          } catch {
            // 作れない手順(試聴しない)
          } finally {
            extraBusy = false;
            if (extraAgain) {
              extraAgain = false;
              requestAnimationFrame(() => syncPreview());
            }
          }
        }
      }
    }
    if (listen.solo) cmds.push({ op: "set_track_prop", id: state.track, prop: "solo", value: true });
    // 「LFO・エンベロープも動かす」を切ったとき: 音色を動かすつまみを 0 にして鳴らす(曲には残さない)
    if (!listen.moveMod) for (const [k, v] of Object.entries(e.staticParams ?? {})) cmds.push({ op: "set_param", track: state.track, path: `device/${k}`, value: v });
    const sig = JSON.stringify(cmds);
    if (sig === lastPreview) return;
    lastPreview = sig;
    api.previewEdit(cmds);
  });
}
let lastExtraSig = "";
let lastExtra: unknown[] = [];
let extraBusy = false;
let extraAgain = false;
/** 曲が変わった後(エンジンが曲の値に戻った)に、試聴をもう一度当てる。前に送った差が空なら、
 *  今の差も空のときは送らない(曲が変わるたびに空の試聴を送っていた) */
function resendPreview() {
  if (lastPreview !== "[]") lastPreview = "";
  syncPreview();
}

// ---- 鳴らす(エンジンのライブの列。押している間だけ鳴る) ----
export interface Voice {
  stop(): void;
  update?(): void;
}
const keyVoices = new Map<number, Voice>();
/** 絵(鍵盤・帯など)を押している間鳴らす音。画面の作り直し・楽器の切り替え・取り消しで必ず止める */
const held = new Set<Voice>();
export function holdVoice(v: Voice) {
  held.add(v);
  return v;
}
export function releaseVoice(v: Voice | null | undefined) {
  if (v && held.delete(v)) v.stop();
  flushRerender();
}
export function stopHeld() {
  held.forEach((v) => v.stop());
  held.clear();
}
/** 音を鳴らす(離すまで)。和音のときは +4・+7 も */
export function playNotes(notes: number[], vel = 100): Voice {
  const tid = state.track;
  playListeners.forEach((f) => f());
  const ms = [...new Set(notes.map((m) => Math.max(0, Math.min(127, Math.round(m)))))];
  // 押す(async。曲の取り出しを待つ)より、離す(同期)が先に届くと、離した後に鳴り始めて止まらなかった
  const on = Promise.allSettled(ms.map((m) => api.liveNoteOn(tid, m, vel)));
  pendingOn.add(on);
  void on.then(() => pendingOn.delete(on));
  ms.forEach((m) => sounding.set(m, (sounding.get(m) ?? 0) + 1));
  let stopped = false;
  return {
    stop() {
      if (stopped) return;
      stopped = true;
      void on.then(() =>
        ms.forEach((m) => {
          // 同じ高さを別の鳴らし方(和音・絵の鍵盤)でも鳴らしているなら、最後の 1 つで離す(エンジンは高さで離す)
          const n = (sounding.get(m) ?? 1) - 1;
          if (n > 0) return void sounding.set(m, n);
          sounding.delete(m);
          api.liveNoteOff(m).catch(() => undefined);
        }),
      );
    },
  };
}
/** 音を鳴らし始めたときの知らせ(「鳴っている音」の絵を動かし始める) */
export const playListeners = new Set<() => void>();
/** 押す要求の届き待ち(すべて止めるときも、届いてから止める) */
const pendingOn = new Set<Promise<unknown>>();
/** 高さごとに、いま鳴らしている数 */
const sounding = new Map<number, number>();
export const keyListeners = new Set<(m: number, on: boolean) => void>();
export function noteOn(m: number) {
  if (keyVoices.has(m) || !state.track || !view.open) return;
  keyVoices.set(m, playNotes(listen.chord ? [m, m + 4, m + 7] : [m]));
  keyListeners.forEach((f) => f(m, true));
  // 読み込み中(値がまだ無い)は鳴らすだけ
  if (cur()) ed()?.onKey?.(m, true);
}
export function noteOff(m: number) {
  const v = keyVoices.get(m);
  if (!v) return;
  v.stop();
  keyVoices.delete(m);
  keyListeners.forEach((f) => f(m, false));
  if (cur()) ed()?.onKey?.(m, false);
}
/** 鳴っている音をすべて止める(下の鍵盤・押している間の音) */
export function stopAllSounds() {
  [...keyVoices.keys()].forEach((m) => noteOff(m));
  stopHeld();
  sounding.clear();
  // 届いていない押す要求があれば、届いてからも止める
  void Promise.allSettled([...pendingOn]).then(() => api.liveAllOff().catch(() => undefined));
  api.liveAllOff().catch(() => undefined);
}
export const isSounding = () => keyVoices.size > 0 || held.size > 0;

// ---- 開く・閉じる・読み込み ----
async function loadTrack(): Promise<Data | null> {
  const p = state.project;
  const tid = state.track,
    inst = state.inst;
  const t = p?.tracks.find((x) => x.id === tid);
  if (!p || !t || !EDITORS[inst]) return null;
  const e = ed();
  const tp = await api.getTrackParams(tid);
  if (state.track !== tid || state.inst !== inst) return null;
  const params: Params = Object.fromEntries(tp.params.map((x) => [x.name, x.current]));
  const d = await e.load({ params, specs: tp.params, track: t, project: p });
  // 待っている間に別のトラック・楽器へ切り替えた(この結果を入れると、別のトラックに前の値が書き込まれる)
  return state.track === tid && state.inst === inst ? d : null;
}
let loadSeq = 0;

// ---- 曲を切り替えたとき ----
/** 曲の通し番号。前の曲で頼んだ物(波形など)が後から届いたら、これが変わっているので捨てる */
export let songGen = 0;
/** 楽器の画面ごとの、曲に結び付いた控え(素材の波形など)を捨てる処理 */
const forgetters: (() => void)[] = [];
export const onForgetSong = (f: () => void) => void forgetters.push(f);
/** 曲を切り替えた直後に、開いているエディタを開き直すか・履歴を「見た」ことにするか */
let reopen = false;
let primeNext = false;

/** 前の曲の控えをすべて捨てる(曲の写しはトラックの ID が同じことがあり、前の曲の音色・取り消しの並びが出てしまう) */
export function forgetSong() {
  stopAllSounds();
  songGen++;
  loadSeq++;
  for (const r of [state.initial, state.initialDevice, state.data, state.committed, stacks, drafts]) for (const k of Object.keys(r)) delete r[k];
  state.ab = view.ab = "now";
  view.staged = false;
  view.pendingCount = 0;
  view.pendingSummary = "";
  state.abStash = null;
  ui.tool = {};
  ui.drag = null;
  ownIds.clear();
  seenIds.clear();
  lastExtraSig = "";
  lastExtra = [];
  forgetters.forEach((f) => f());
  // 開いたままで、次の曲にも同じトラックがあれば開き直す(無ければ onProjectChanged が閉じる)
  reopen = primeNext = view.open;
}

/** 覚えておくトラックの数の上限(作り込む前の音・画面の設定・取り消しの並び。古く開いた順に捨てる) */
const MAX_TRACKS = 64;
function trimTracks() {
  const ids = Object.keys(state.initial);
  for (const id of ids.slice(0, Math.max(0, ids.length - MAX_TRACKS))) {
    if (id === state.track) continue;
    for (const r of [state.initial, state.initialDevice, state.data, state.committed, stacks, drafts]) delete r[id];
  }
}
/** 覚えた履歴の ID が増え続けないように、古いものから捨てる */
function trimIds(s: Set<string>, max = 5000) {
  for (const id of s) {
    if (s.size <= max) break;
    s.delete(id);
  }
}

/** 音源の種類から、エディタの鍵(無ければ null) */
export function editorKindOf(t: Track | undefined | null): string | null {
  const d = t?.device;
  if (!d) return null;
  const k = !d.type || d.type === "builtin" ? (d.name ?? "") : d.type;
  return EDITORS[k] ? k : null;
}

/** トラックを開く(初めてなら、今の音を「作り込む前」として覚える) */
export async function openTrack(project: Project, trackId: string) {
  if (state.ab === "before") setAB("now");
  // 前のトラックに未確定の試作があれば、勝手に曲へ反映せず破棄して切り替える
  if (state.track && state.track !== trackId && view.pendingCount > 0) {
    clearDraft(state.track);
    if (state.committed[state.track]) state.data[state.track] = { ...clone(state.committed[state.track]), ...uiOf(state.data[state.track] ?? {}) };
    toast(tr("前のトラックの未確定の変更は破棄しました", "Discarded uncommitted changes on the previous track"));
  }
  stopAllSounds();
  const t = project.tracks.find((x) => x.id === trackId);
  const kind = editorKindOf(t);
  if (!t || !kind) return closeGone();
  const seq = ++loadSeq;
  lastDevice = JSON.stringify(t.device);
  state.project = project;
  state.track = trackId;
  state.trackName = t.name;
  state.inst = kind;
  view.open = true;
  view.title = ed().title();
  view.loading = true;
  view.error = null;
  setSel(null);
  try {
    const d = await loadTrack();
    if (!d || seq !== loadSeq || state.track !== trackId || !view.open) return;
    if (!state.initial[trackId]) {
      state.initial[trackId] = clone(d);
      state.initialDevice[trackId] = clone(t.device);
      trimTracks();
    }
    state.data[trackId] = { ...(ed().uiInit?.() ?? {}), ...(state.data[trackId] ? uiOf(state.data[trackId]) : {}), ...d };
    state.committed[trackId] = clone(soundOf(state.data[trackId]));
    clearDraft(trackId);
  } catch (e) {
    view.error = String(e);
  } finally {
    view.loading = false;
  }
  if (seq !== loadSeq || state.track !== trackId || !view.open) return;
  refreshPending();
  refreshUndo();
  ed().reload?.();
  if (lastPreview !== "[]") lastPreview = "";
  rerender();
}

/** 曲が変わったら(AI・取り消し・ほかの画面)、音色の値が確定した値と違えば読み直す(画面だけの設定は今のまま) */
export async function onProjectChanged(project: Project) {
  state.project = project;
  if (!view.open || !state.track) return;
  const t = project.tracks.find((x) => x.id === state.track);
  // トラックが消えた・エディタの無い音源に替わった(AI・取り消し・曲の切り替え)
  if (!t || !editorKindOf(t)) return closeGone();
  if (editorKindOf(t) !== state.inst) {
    // 音源を差し替えた: 開き直す(作り込む前は今の音)
    delete state.initial[state.track];
    reopen = false;
    return openTrack(project, state.track);
  }
  if (reopen) {
    // 曲を切り替えたが、同じトラックがある(曲の写し): 新しい曲のトラックとして開き直す
    reopen = false;
    return openTrack(project, state.track);
  }
  state.trackName = t.name;
  // ほかのトラックの編集では読み直さない(エンジンは曲の値に戻るので、試聴だけ当て直す)
  const dev = JSON.stringify(t.device);
  if (dev !== lastDevice) {
    lastDevice = dev;
    await reloadFromTrack(false);
  }
  // エンジンが曲の値に戻ったので、試聴(A・このトラックだけ)を当て直す
  resendPreview();
}

/** 開いているトラックの音源(曲の値)。変わったときだけ読み直す */
let lastDevice = "";
async function reloadFromTrack(force: boolean) {
  await queue;
  const seq = ++loadSeq;
  const d = await loadTrack().catch(() => null);
  // 後から始めた読み込みがあれば、そちらに任せる(古い応答で新しい値を上書きしない)
  if (!d || seq !== loadSeq) return;
  const committed = state.committed[state.track];
  const e = ed();
  const same =
    committed &&
    JSON.stringify(e.params(d)) === JSON.stringify(e.params(committed)) &&
    JSON.stringify(e.extraCommands?.(state.track, committed, d) ?? []) === "[]" &&
    (!e.signature || e.signature(d) === e.signature(committed));
  if (same && !force) return;
  state.committed[state.track] = clone(soundOf(d));
  clearDraft(state.track);
  if (state.ab === "before") {
    state.abStash = { ...d };
    refreshPending();
    refreshUndo();
    return;
  }
  state.data[state.track] = { ...d, ...uiOf(cur() ?? {}) };
  refreshPending();
  refreshUndo();
  ed().reload?.();
  ed().refresh();
}

/** トラックが消えた・エディタの無い音源になった: 閉じて、パネルも下ろす */
function closeGone() {
  if (!view.open && !state.track) return;
  close();
  soundEditorStore.trackId = null;
  soundEditorStore.sel = null;
  showToast("warn", tr("開いていたトラックが消えたか、音色エディタの無い音源になったので、音色エディタを閉じました", "The track was removed or now uses a sound source without an editor, so the sound editor was closed"));
}

export function close() {
  const hadPending = view.pendingCount > 0;
  if (state.ab === "before") setAB("now");
  if (state.track && hadPending) {
    clearDraft(state.track);
    if (state.committed[state.track]) state.data[state.track] = { ...clone(state.committed[state.track]), ...uiOf(state.data[state.track] ?? {}) };
  }
  stopAllSounds();
  view.open = false;
  view.staged = false;
  view.pendingCount = 0;
  view.pendingSummary = "";
  state.inst = "";
  state.track = "";
  reopen = primeNext = false;
  loadSeq++;
  if (listen.solo || lastPreview !== "[]") api.previewEdit([]);
  listen.solo = false;
  lastPreview = "[]";
  if (hadPending) toast(tr("未確定の変更は曲に反映せず破棄しました", "Closed without applying uncommitted changes"));
}

// ---- A / B ----
/** A: 今の値を取っておき、作り込む前の値の写しを見せて鳴らす(画面だけの設定は持ち越す)。B: 取っておいた値に戻す */
export function setAB(ab: "now" | "before") {
  if (state.ab === ab) return;
  stopAllSounds();
  if (ab === "before") {
    state.abStash = cur();
    state.data[state.track] = { ...clone(state.initial[state.track]), ...uiOf(cur()) };
  } else if (state.abStash) {
    state.data[state.track] = { ...state.abStash, ...uiOf(cur()) };
    state.abStash = null;
  }
  state.ab = ab;
  view.ab = ab;
  ed().reload?.();
  rerender();
  syncPreview();
}

/** 作り込む前(開いたとき)の音に戻す(戻したことも履歴に残る) */
export function revertAll() {
  if (!canEdit()) return;
  const dev = state.initialDevice[state.track];
  const label = tr("音色を作り込む前に戻す", "Revert the sound to before editing");
  const tid = state.track,
    name = state.trackName,
    gen = songGen;
  state.data[state.track] = { ...clone(state.initial[state.track]), ...uiOf(cur()) };
  state.committed[state.track] = clone(soundOf(cur()));
  clearDraft(state.track);
  lastPreview = "[]";
  refreshPending();
  refreshUndo();
  queue = queue.then(async () => {
    if (gen !== songGen) return;
    try {
      const r = await api.applyEdit([{ op: "set_device", track: tid, device: dev }], `${name}: ${label}`);
      if (gen !== songGen) return;
      ownIds.add(r.entry_id);
      seenIds.add(r.entry_id);
      const s = (stacks[tid] ??= { done: [], undone: [] });
      if (!s.done.some((x) => x.id === r.entry_id)) s.done.push({ id: r.entry_id, label });
      s.undone = [];
      refreshUndo();
    } catch {
      await reloadFromTrack(true);
    }
  });
  ed().reload?.();
  ed().refresh();
}

// ---- ドラッグ: Ctrl+Z / Esc で「そのドラッグをやめて、つまむ前の値に戻す」。ウィンドウから外れたら「離した」として扱う ----
export function dragStart(ev: PointerEvent) {
  if (ev.button !== 0 || !(ev.target as Element).closest?.(".ed-body canvas, .ed-body .kn input, .ed-body .grip")) return;
  ui.drag = { snap: JSON.stringify(cur()), target: ev.target as Element, id: ev.pointerId };
  ui.dragCancelled = false;
}
export function dragEnd() {
  ui.drag = null;
  flushRerender();
}
/** 取り消したドラッグの「離した」が終わってから元に戻す */
export function afterPointerUp() {
  ui.dragCancelled = false;
}
export function cancelDrag(): boolean {
  if (!ui.drag) return false;
  const d0 = JSON.parse(ui.drag.snap);
  ui.drag = null;
  ui.dragCancelled = true;
  state.data[state.track] = { ...d0, ...uiOf(cur()) };
  stopHeld();
  ed().tbl = null;
  ed().refresh();
  syncPreview();
  toast(tr("ドラッグをやめて、つまむ前に戻しました", "Cancelled the drag and restored the value from before"));
  return true;
}
export function endDrag() {
  if (!ui.drag) return;
  const t = ui.drag.target;
  ui.drag = null;
  if (t && t.isConnected) t.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, pointerId: 1 }));
}
