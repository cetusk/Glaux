<script lang="ts">
  // トラックのマクロ(1 つの値で複数のつまみを動かす)。ドラッグ中から音に反映し、離したときに 1 回だけ履歴に載せる。
  // 感覚のマクロ(set_character)は 50 が「作ったときの音」
  import * as api from "./api";
  import { closeAutomationLane, openAutomationLane } from "./automationLanes.svelte";
  import { tr } from "./i18n.svelte";
  import Icon from "./Icon.svelte";
  import { axisDesc, axisOfMacro, macroLabel } from "./senseAxes";
  import type { Macro, Track } from "./types";

  let { track }: { track: Track } = $props();

  const macros = $derived(track.macros ?? []);
  const pathOf = (i: number) => `macro/${i + 1}`;
  const automated = $derived(new Set(track.automation.filter((l) => l.points.length > 0).map((l) => l.target)));
  /** ドラッグ中の値(マクロの番号 → 0〜1) */
  let drag = $state<Record<number, number>>({});

  const command = (i: number, v: number) => ({ op: "set_param", track: track.id, path: pathOf(i), value: v });

  function onInput(i: number, v: number) {
    drag[i] = v;
    api.previewEdit([command(i, v)]);
  }

  async function onChange(i: number, m: Macro, v: number) {
    try {
      await api.applyEdit(
        [command(i, v)],
        tr(`${track.name} の「${m.name}」を ${Math.round(v * 100)} に`, `Set ${macroLabel(m.name)} on ${track.name} to ${Math.round(v * 100)}`),
      );
    } catch {
      // 失敗は applyEdit がトーストで知らせる
    } finally {
      delete drag[i];
    }
  }

  function removeAll() {
    const id = track.id;
    const paths = macros.map((_, i) => pathOf(i));
    const lanes = track.automation.filter((l) => l.target.startsWith("macro/"));
    api
      .applyEdit(
        [
          { op: "set_track_prop", id: track.id, prop: "macros", value: [] },
          ...lanes.map((l) => ({ op: "set_automation_points", track: track.id, target: l.target, points: [] })),
        ],
        tr(`${track.name} のマクロを外す`, `Remove macros from ${track.name}`),
      )
      // 開いているレーンは、行き先が無くなるので閉じる
      .then(() => paths.forEach((p) => closeAutomationLane(id, p)))
      .catch(() => {});
  }

  function tip(m: Macro): string {
    const a = axisOfMacro(m.name);
    const what = a ? `${axisDesc(a)}\n${tr("50 = 作ったときの音", "50 = the sound when it was made")}\n` : "";
    return what + tr(`${m.targets.length} 個のつまみを動かす`, `Moves ${m.targets.length} knob${m.targets.length === 1 ? "" : "s"}`);
  }
</script>

<div class="macros">
  {#each macros as m, i (i)}
    {@const v = drag[i] ?? m.value}
    {@const auto = automated.has(pathOf(i))}
    <div class="macro" title={tip(m)}>
      <span class="nm">{macroLabel(m.name)}</span>
      <input
        type="range"
        min="0"
        max="1"
        step="0.01"
        value={v}
        data-macro={i + 1}
        aria-label={macroLabel(m.name)}
        aria-valuetext={String(Math.round(v * 100))}
        oninput={(e) => onInput(i, Number(e.currentTarget.value))}
        onchange={(e) => onChange(i, m, Number(e.currentTarget.value))}
      />
      <span class="val">{Math.round(v * 100)}</span>
      <button
        class="auto"
        class:on={auto}
        onclick={() => openAutomationLane(track.id, pathOf(i))}
        title={auto
          ? tr("時間で動かしている(レーンがつまみより優先)。クリックでタイムラインのレーンを開く", "Automated (the lane overrides this knob). Click to open its lane in the timeline")
          : tr("時間で動かす: タイムラインにこのマクロのレーンを開く", "Automate: open a lane for this macro in the timeline")}
        aria-label={tr(`${macroLabel(m.name)} のオートメーション`, `Automate ${macroLabel(m.name)}`)}><Icon name="spline" size={11} /></button
      >
    </div>
  {/each}
  <div class="foot">
    <span class="hint"
      >{tr("ドラッグ中から音が変わります。マクロが受け持つつまみは、下のつまみより優先されます", "You hear changes while dragging. Macros override the knobs below that they control")}</span
    >
    <button
      class="btn sm ghost remove"
      onclick={removeAll}
      title={tr("マクロを全部外す。受け持っていたつまみは元の値に戻る(Ctrl+Z で戻せます)", "Remove all macros. The knobs they controlled go back to their own values (Ctrl+Z to undo)")}
      ><Icon name="trash-2" />{tr("外す", "Remove")}</button
    >
  </div>
</div>

<style>
  .macros {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 2px 12px 10px;
  }

  .macro {
    display: grid;
    grid-template-columns: 74px 1fr 26px 14px;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
  }

  .nm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .macro input {
    width: 100%;
    height: 14px;
    margin: 0;
    accent-color: var(--accent);
  }

  .val {
    text-align: right;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
  }

  .auto {
    display: inline-flex;
    padding: 0 1px;
    border: 0;
    background: none;
    color: var(--text-dim);
  }

  .auto.on,
  .auto:hover:not(:disabled) {
    border: 0;
    color: var(--accent);
  }

  .foot {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 2px;
  }

  .hint {
    flex: 1;
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
  }
</style>
