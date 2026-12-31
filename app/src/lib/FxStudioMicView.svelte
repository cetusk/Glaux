<script lang="ts">
  // studio_mic エフェクトの 3D 配置: 音源(モニタースピーカーの形)とマイクを部屋に置いた絵。
  // 青い点をつかんで距離と角度を動かす。絵は音色エディタの 3D のスタジオと同じ物(soundEditor/acoustic3d)。
  // 開いている間だけ作られる(閉じていれば何も描かない)
  import { onDestroy, onMount } from "svelte";
  import { tr } from "./i18n.svelte";
  import { buildAcousticScene, type MicId, type MikingId, type PolarId, type RoomId } from "./soundEditor/acoustic3d";
  import type { ShowFlags } from "./soundEditor/acoustic3d/look";
  import { StudioView, type CameraState, type StudioPatch } from "./soundEditor/acoustic3d/view";
  import type { GraphEdit, ParamChange } from "./graphEdit.svelte";
  import type { EffectView, ParamView } from "./types";

  let {
    fx,
    target,
    edit,
    valueOf,
  }: {
    fx: EffectView;
    /** 履歴のラベル用の対象名(トラック名・マスター) */
    target: string;
    edit: GraphEdit;
    /** つまみの今の表示の値(動かしている間はその値) */
    valueOf: (p: ParamView) => number;
  } = $props();

  const byName = $derived(new Map(fx.params.map((p) => [p.name, p])));
  const choice = (name: string) => String(byName.get(name)?.current ?? "");
  const num = (name: string, or: number) => {
    const p = byName.get(name);
    return p ? valueOf(p) : or;
  };
  const scene = $derived(
    buildAcousticScene({
      // 楽器は描かない(中心の 1 点を録る)。形の名前は寸法を引くためだけ
      source: "center",
      model: "grand_piano",
      room: choice("room") as RoomId,
      miking: choice("miking") as MikingId,
      mic: choice("mic") as MicId,
      polar: choice("polar") as PolarId,
      distance_m: num("distance_m", 0.5),
      angle_deg: num("angle_deg", 0),
      room_mic: num("room_mic", 0),
    }),
  );

  let show = $state<ShowFlags>({ room: true, polar: true, rays: true, points: true });
  let camera = $state<CameraState>({ preset: "perspective", cam: null, key: "" });
  const SHOWS: [keyof ShowFlags, () => string, () => string][] = [
    ["room", () => tr("部屋", "Room"), () => tr("壁・床・目盛り(1 マス 50cm)", "Walls, floor and scale (50 cm squares)")],
    ["polar", () => tr("指向性", "Polar"), () => tr("マイクがどの向きをどれだけ拾うか(緑 = 正相、赤 = 逆相)", "How much each mic hears in each direction (teal = in phase, red = inverted)")],
    ["rays", () => tr("反射", "Reflections"), () => tr("壁・床・天井に 1 回当たってマイクへ届く道", "Paths that reach the mic after one bounce")],
  ];

  let canvas = $state<HTMLCanvasElement | undefined>();
  let view: StudioView | null = null;
  const me = {};
  /** 曲にまだ反映していない変更(パラメータ名 → 値)。「適用」を押すまで試聴だけ行う */
  let draft = $state<Map<string, ParamChange>>(new Map());
  /** 1 回のドラッグを始める前の試作(ドラッグ中の Esc でその操作だけ戻す) */
  let dragSnap: Map<string, ParamChange> | null = null;
  const draftCount = $derived(draft.size);

  function syncDraftPreview(next: Map<string, ParamChange>) {
    draft = next;
    if (next.size > 0) edit.previewDraft([...next.values()]);
    else edit.cancel();
  }

  function onDrag(patch: StudioPatch) {
    if (!dragSnap) {
      if (draft.size === 0) edit.begin(me);
      dragSnap = new Map(draft);
    }
    const next = new Map(draft);
    for (const [name, raw] of Object.entries(patch)) {
      const p = byName.get(name);
      if (!p || (p.range.kind !== "float" && p.range.kind !== "int")) continue;
      const value = Math.min(p.range.max, Math.max(p.range.min, raw as number));
      if (Math.abs(Number(p.current) - value) <= 1e-4) next.delete(name);
      else next.set(name, { p, value });
    }
    syncDraftPreview(next);
  }
  function onDrop() {
    // 離しただけでは曲へ反映せず、試作にためて試聴を続ける
    dragSnap = null;
  }
  function applyDraft() {
    const changes = [...draft.values()];
    if (!changes.length) return;
    draft = new Map();
    dragSnap = null;
    const what =
      changes.length > 1
        ? tr("配置", "placement")
        : changes[0].p.name === "angle_deg"
          ? tr("角度", "angle")
          : tr("距離", "distance");
    edit.commit(changes, tr(`${target} の ${fx.name} のマイクの${what}を変更`, `Change ${fx.name} mic ${what} on ${target}`));
  }
  function discardDraft() {
    if (!draft.size && !dragSnap) return;
    draft = new Map();
    dragSnap = null;
    edit.cancel();
  }

  onMount(() => {
    if (!canvas) return;
    const v = new StudioView(canvas, {
      scene: () => scene,
      show: () => show,
      camera: () => camera,
      overlay: () => ({ compact: true }),
      grab: () => true,
      drag: (_, patch) => onDrag(patch),
      drop: onDrop,
      cancel: () => {
        const snap = dragSnap;
        dragSnap = null;
        if (snap) syncDraftPreview(snap);
      },
      wheel: "focus",
    });
    view = v;
    const ro = new ResizeObserver(() => v.draw());
    ro.observe(canvas);
    // つかんでいる間の Esc は、この絵が先に受ける(パネルを閉じる・ほかの取り消しに渡さない)
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !v.isDragging) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      v.cancel();
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      ro.disconnect();
      v.destroy();
    };
  });
  onDestroy(() => edit.release(me));
  let prevCurrent: Record<string, number> = {};
  $effect(() => {
    const nextCur: Record<string, number> = {};
    const externalChanged: string[] = [];
    for (const p of fx.params) {
      const v = Number(p.current);
      nextCur[p.name] = v;
      if (p.name in prevCurrent && prevCurrent[p.name] !== v && draft.has(p.name)) externalChanged.push(p.name);
    }
    prevCurrent = nextCur;
    if (externalChanged.length) {
      const next = new Map(draft);
      for (const name of externalChanged) next.delete(name);
      syncDraftPreview(next);
    }
  });
  $effect(() => {
    void scene;
    void show.room;
    void show.polar;
    void show.rays;
    view?.draw();
  });
</script>

<div class="studio">
  <div class="bar">
    {#each SHOWS as [k, name, tip] (k)}
      <button class="chip" class:on={show[k]} aria-pressed={show[k]} title={tip()} onclick={() => (show[k] = !show[k])}>{name()}</button>
    {/each}
    <span class="grow"></span>
    <button
      class="chip"
      title={tr("真上からと斜めからを切り替える", "Switch between the top view and the angled view")}
      onclick={() => view?.setPreset(camera.preset === "top" ? "perspective" : "top")}>{camera.preset === "top" ? tr("斜め", "3D") : tr("上面", "Top")}</button
    >
    <button class="chip" title={tr("視点をはじめの位置に戻す(絵のダブルクリックでも)", "Back to the starting view (or double-click the picture)")} disabled={!camera.cam} onclick={() => view?.reset()}>{tr("戻す", "Reset")}</button>
  </div>
  <div class="bar action-bar">
    <span class="status">{draftCount > 0 ? tr(`未確定 ${draftCount} 項目（試聴中）`, `${draftCount} pending (preview)`) : tr("動かしても試聴のみ", "Preview only until applied")}</span>
    <span class="grow"></span>
    <button
      class="chip apply"
      disabled={draftCount === 0}
      title={tr("動かしたマイクの距離・角度を 1 件の編集として曲へ確定する", "Apply mic distance and angle edits together as one history entry")}
      onclick={applyDraft}>{draftCount > 0 ? tr(`適用 (${draftCount})`, `Apply (${draftCount})`) : tr("適用", "Apply")}</button
    >
    <button
      class="chip"
      disabled={draftCount === 0}
      title={tr("確定していない変更を破棄して元の位置へ戻す", "Discard uncommitted placement changes")}
      onclick={discardDraft}>{tr("破棄", "Discard")}</button
    >
  </div>
  <canvas
    bind:this={canvas}
    title={tr(
      "青い点をつかんでマイクの距離と角度を試聴。「適用」でまとめて曲へ確定、「破棄」で元に戻す。余白ドラッグで回す、クリック後のホイールで寄り引き",
      "Drag blue dots to preview mic distance and angle. Click Apply to commit together or Discard to reset. Drag empty space to orbit; click, then wheel to zoom",
    )}
    aria-label={tr("マイクの配置の 3D の絵(同じ値は下のつまみでも変えられる)", "3D view of the mic placement (the knobs below change the same values)")}
  ></canvas>
</div>

<style>
  .studio {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
  }

  .grow {
    flex: 1;
  }

  .chip {
    padding: 1px 7px;
    font-size: 11px;
    color: var(--text-dim);
    background: transparent;
    border: 1px solid var(--border);
    border-radius: 4px;
    cursor: pointer;
  }

  .chip.on {
    color: var(--accent);
    border-color: var(--accent);
  }

  .chip.apply:not(:disabled) {
    color: var(--bg);
    background: var(--accent);
    border-color: var(--accent);
    font-weight: 600;
  }

  .action-bar {
    padding: 0 2px;
  }

  .status {
    font-size: 10.5px;
    color: var(--text-dim);
  }

  .chip:disabled {
    opacity: 0.4;
    cursor: default;
  }

  canvas {
    display: block;
    width: 100%;
    height: 220px;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
</style>
