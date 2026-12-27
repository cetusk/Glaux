// 開いているオートメーションのレーン(トラック ID → つまみのパスの並び。マスターは MASTER_FOCUS_ID)。
// タイムラインが並べて出し、見出しのボタン・レーンの「+」・インスペクターのつまみから開く。
// ミキサーなどへ切り替えても残るように、タイムラインの外に置く(曲を切り替えたら songCaches.ts が捨てる)。
import { pianoRollStore, soundEditorStore, viewStore } from "./selection.svelte";
import type { AutomationLane } from "./types";

export const automationLanes = $state<{
  open: Record<string, string[]>;
  /** 開いた所を見せてほしいレーン(出てきたレーンが、見える所まで送って光らせ、null に戻す) */
  reveal: { trackId: string; path: string } | null;
}>({ open: {}, reveal: null });

function put(trackId: string, paths: string[]) {
  const next = { ...automationLanes.open };
  if (paths.length > 0) next[trackId] = paths;
  else delete next[trackId];
  automationLanes.open = next;
}

/** レーンを開く(もう開いていればそのまま) */
export function addAutomationLane(trackId: string, path: string): void {
  const cur = automationLanes.open[trackId] ?? [];
  if (!cur.includes(path)) put(trackId, [...cur, path]);
}

/** そのレーンだけ閉じる */
export function closeAutomationLane(trackId: string, path: string): void {
  put(
    trackId,
    (automationLanes.open[trackId] ?? []).filter((p) => p !== path),
  );
}

/** レーンの対象を変える(変えた先がもう開いていれば、1 本にまとめる) */
export function retargetAutomationLane(trackId: string, from: string, to: string): void {
  const cur = automationLanes.open[trackId] ?? [];
  put(trackId, cur.includes(to) ? cur.filter((p) => p !== from || p === to) : cur.map((p) => (p === from ? to : p)));
}

/** 見出しのボタン: 開いていれば全部閉じ、閉じていれば描かれているレーンを全部開く(無ければ音量) */
export function toggleAutomationLanes(trackId: string, lanes: AutomationLane[]): void {
  if (automationLanes.open[trackId]) return put(trackId, []);
  const drawn = lanes.filter((l) => l.points.length > 0).map((l) => l.target);
  put(trackId, drawn.length > 0 ? [...new Set(drawn)] : ["track/volume_db"]);
}

/** つまみのレーンをタイムラインに出して、そこを見せる(ほかの画面・ピアノロール・音色エディタに覆われていれば退ける) */
export function openAutomationLane(trackId: string, paramPath: string): void {
  addAutomationLane(trackId, paramPath);
  automationLanes.reveal = { trackId, path: paramPath };
  soundEditorStore.trackId = null;
  pianoRollStore.focus = null;
  pianoRollStore.second = null;
  pianoRollStore.active = "main";
  viewStore.main = "timeline";
}

export function clearAutomationLanes(): void {
  automationLanes.open = {};
  automationLanes.reveal = null;
}
