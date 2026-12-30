<script lang="ts">
  // 「かんたん音色」: 裏側が内蔵の音源でも SoundFont でもプラグインでも、同じ見た目・同じ操作で音を作る。
  // ① 欲しい音の言葉から、入っている素材の全部を比べて選ぶ ② 聞こえ方の 16 の軸で動かす(鳴らして測り、同じ数で同じだけ変わる)
  // ③ その軸を、ドラッグしながら聴けるマクロにする。どれも 1 回の編集なので Ctrl+Z で戻せる。
  // トラックごとに作り直される({#key})ので、動かしかけの値や結果が別のトラックに残らない
  import { onDestroy } from "svelte";
  import * as api from "./api";
  import { easyPrefs, easySound, runEasyJob, saveEasyPrefs } from "./easySound.svelte";
  import { fxKindName } from "./fx";
  import { tr } from "./i18n.svelte";
  import Icon from "./Icon.svelte";
  import { axisDesc, axisLabel, axisName, BASIC_AXES, groupLabel, SENSE_AXES, type SenseAxis, type SenseGroup } from "./senseAxes";
  import { showToast } from "./toast.svelte";
  import type { ShapedSound, SoundCandidate, Track } from "./types";

  let {
    track,
    knobName,
    onDetails,
  }: {
    track: Track;
    /** つまみのパスから、詳細のつまみと同じ表示名へ(分からなければ undefined) */
    knobName: (path: string) => string | undefined;
    onDetails: () => void;
  } = $props();

  const busy = $derived(easySound.job !== null);
  const working = (kind: string) => easySound.job?.kind === kind && easySound.job.trackId === track.id;
  /** 閉じた・別のトラックに切り替えた後に終わった仕事は、パネルの中ではなくトーストで知らせる */
  let gone = false;
  onDestroy(() => (gone = true));

  // ---- ① イメージから音色を探す ----
  let intent = $state("");
  /** 今出ている候補を探した言葉(入力欄を書き換えても、組み立てるのはこの言葉の候補) */
  let found = $state.raw<{ intent: string; list: SoundCandidate[]; note: string | null } | null>(null);
  /** 使った候補の番号 */
  let used = $state<number | null>(null);
  /** 組み立てている候補の番号 */
  let building = $state<number | null>(null);

  const CHIPS: { ja: string; en: string; wordsJa: string; wordsEn: string }[] = [
    { ja: "ベース", en: "Bass", wordsJa: "太いシンセベース", wordsEn: "fat synth bass" },
    { ja: "リード", en: "Lead", wordsJa: "明るいシンセリード", wordsEn: "bright synth lead" },
    { ja: "パッド", en: "Pad", wordsJa: "広くて暖かいパッド", wordsEn: "wide warm pad" },
    { ja: "ピアノ", en: "Piano", wordsJa: "温かいアコースティックピアノ", wordsEn: "warm acoustic piano" },
    { ja: "金属打撃", en: "Metal hit", wordsJa: "インダストリアルな金属打撃", wordsEn: "industrial metal hit" },
  ];

  async function find(words: string) {
    const text = words.trim();
    if (!text || busy) return;
    intent = text;
    const r = await runEasyJob("find", track.id, tr("音色を探せませんでした", "Couldn't look for sounds"), () =>
      api.recommendTrackSound(text, { trackId: track.id }),
    );
    if (!r) return;
    found = { intent: text, list: r.candidates, note: r.note ?? null };
    used = null;
  }

  async function use(c: SoundCandidate) {
    if (!found || busy) return;
    const { intent: text } = found;
    const name = track.name;
    building = c.pick;
    const r = await runEasyJob("use", track.id, tr("この音にできませんでした", "Couldn't use this sound"), () =>
      api.applyRecommendedSound(track.id, text, c.pick, easyPrefs.withKnobs),
    );
    building = null;
    if (!r) return;
    used = r.applied.pick;
    const undo = tr("(Ctrl+Z で戻せます)", " (Ctrl+Z to undo)");
    if (r.applied.pick === c.pick) {
      showToast("ok", tr(`「${name}」を「${r.applied.name}」にしました${undo}`, `"${name}" now uses "${r.applied.name}"${undo}`));
    } else {
      const why = r.skipped?.[0]?.reason;
      showToast(
        "warn",
        tr(
          `「${c.name}」は使えなかったので、「${r.applied.name}」にしました${undo}${why ? `\n${why}` : ""}`,
          `"${c.name}" couldn't be used, so "${r.applied.name}" was chosen${undo}${why ? `\n${why}` : ""}`,
        ),
        { ms: 8000 },
      );
    }
    for (const n of r.notes ?? []) showToast("warn", n, { ms: 8000 });
  }

  /** つながりのエフェクトの名前(内蔵は今の表示の言語で。外部のものはその名前) */
  const fxName = (f: { name: string; plugin_id?: string }) => (f.plugin_id ? f.name : (fxKindName(f.name) ?? f.name));
  const chainOf = (c: SoundCandidate): string[] => [...(c.own_effects ?? []).map((n) => fxName({ name: n })), ...c.fx.map(fxName)];
  const chainTitle = (c: SoundCandidate) => c.fx.map((f) => `${fxName(f)}: ${f.why}`).join("\n");

  // ---- ② 16 の軸 ----
  type View = "basic" | SenseGroup | "all";
  const VIEWS: View[] = ["basic", "tone", "texture", "envelope", "space_motion", "all"];
  let view = $state<View>("basic");
  /** 軸 → 動かす量(%)。0 のものは持たない */
  let deltas = $state<Record<string, number>>({});
  const touched = $derived(Object.keys(deltas).length > 0);

  const viewLabel = (v: View) => (v === "basic" ? tr("よく使う 8", "Main 8") : v === "all" ? tr("すべて 16", "All 16") : groupLabel(v));
  const viewAxes = (v: View): SenseAxis[] =>
    v === "all" ? SENSE_AXES : SENSE_AXES.filter((a) => (v === "basic" ? BASIC_AXES.includes(a.key) : a.group === v));
  const shown = $derived(viewAxes(view));
  const movedIn = (v: View) => viewAxes(v).some((a) => deltas[a.key]);
  const pct = (v: number) => {
    const n = Math.round(v);
    return `${n > 0 ? "+" : n < 0 ? "−" : ""}${Math.abs(n)}%`;
  };

  function setDelta(key: string, v: number) {
    if (v === 0) delete deltas[key];
    else deltas[key] = v;
  }

  let result = $state.raw<ShapedSound | null>(null);

  async function shape() {
    if (!touched || busy) return;
    const goal = Object.fromEntries(Object.entries(deltas).map(([k, v]) => [k, v / 100]));
    const name = track.name;
    result = null;
    const r = await runEasyJob("shape", track.id, tr("音を変えられませんでした", "Couldn't change the sound"), () =>
      api.shapeTrackSound(track.id, goal, easyPrefs.autoFx),
    );
    if (!r) return;
    deltas = {};
    result = r;
    if (gone) showToast(r.entry_id ? "ok" : "warn", `${name}: ${summary(r)}`);
  }

  /** 「明るさ +29%・空間 −18%(目標 −40%) を反映しました」 */
  function summary(r: ShapedSound): string {
    if (!r.entry_id) return tr("この音で動かせるつまみが無く、音は変えていません", "Nothing in this sound can change that, so it was left as is");
    const list = Object.entries(r.results).map(([k, x]) => {
      const goal = r.short?.includes(k) ? tr(`(目標 ${pct(x.goal * 100)})`, ` (goal ${pct(x.goal * 100)})`) : "";
      return `${axisName(k)} ${pct(x.got * 100)}${goal}`;
    });
    return tr(`${list.join("・")} を反映しました`, `Applied: ${list.join(", ")}`);
  }

  const signedDb = (v: number) => `${v > 0 ? "+" : "−"}${Math.abs(v)} dB`;

  const num = (v: unknown) => (typeof v === "number" ? String(Number(v.toPrecision(3))) : String(v));

  // ---- ③ マクロにする ----
  async function makeKnobs() {
    if (busy) return;
    const keys = shown.map((a) => a.key);
    const r = await runEasyJob("knobs", track.id, tr("マクロを作れませんでした", "Couldn't create the macros"), () =>
      api.setupTrackCharacter(track.id, keys, true),
    );
    if (!r) return;
    const missing = (r.missing ?? []).map(axisName).join(tr("・", ", "));
    const left = missing
      ? tr(`(${missing}は、この音で動かせるつまみが無いので作っていません)`, ` (not made: ${missing}; nothing in this sound can change them)`)
      : "";
    if (r.made.length === 0) {
      showToast("warn", tr(`作れるマクロがありませんでした${left}`, `No macros could be made${left}`), { ms: 7000 });
    } else if (!r.entry_id) {
      showToast("ok", tr(`マクロはもう今の音に合っています${left}`, `The macros already match the current sound${left}`));
    } else {
      const how = r.calibrated
        ? ""
        : tr("。音を測れなかったので、決まった幅で作っています", ". The sound couldn't be measured, so preset ranges are used");
      showToast(
        r.calibrated ? "ok" : "warn",
        tr(
          `感覚マクロを ${r.made.length} 個作りました。すぐ下の「マクロ」で、聴きながら動かせます${left}${how}`,
          `Made ${r.made.length} macros. Drag them under Macros just below while listening${left}${how}`,
        ),
        { ms: 7000 },
      );
    }
  }
</script>

<div class="easy" aria-busy={busy}>
  <!-- ① イメージから音色を探す -->
  <div class="t"><Icon name="sparkles" size={13} />{tr("イメージから音色を探す", "Find a sound by describing it")}</div>
  <div class="row">
    <input
      class="grow"
      type="search"
      bind:value={intent}
      placeholder={tr("例: 重くて鋭いワブルベース", "e.g. heavy, sharp wobble bass")}
      aria-label={tr("欲しい音のイメージ", "Describe the sound you want")}
      onkeydown={(e) => {
        if (e.key === "Enter" && !e.isComposing) {
          e.preventDefault();
          find(intent);
        }
      }}
    />
    <button
      class="btn sm primary find"
      disabled={busy || !intent.trim()}
      onclick={() => find(intent)}
      title={tr("内蔵・SoundFont・プラグインとそのプリセットを全部比べて、合う順に出す", "Compares built-in sounds, SoundFonts, plugins and their presets, best match first")}
      ><Icon name="search" />{tr("探す", "Find")}</button
    >
  </div>
  <div class="chips" role="group" aria-label={tr("よくある音", "Common sounds")}>
    {#each CHIPS as c (c.en)}
      <button class="chip" disabled={busy} onclick={() => find(tr(c.wordsJa, c.wordsEn))} title={tr(`「${c.wordsJa}」で探す`, `Find "${c.wordsEn}"`)}
        >{tr(c.ja, c.en)}</button
      >
    {/each}
  </div>
  {#if working("find")}
    <div class="wait" role="status">
      <span class="spin"><Icon name="loader-circle" size={13} /></span>{tr("入っている音源から探しています…(初めては少しかかります)", "Looking through your sounds… (the first time takes a while)")}
    </div>
  {/if}
  {#if found}
    <div class="found-h">
      <span class="grow">{tr(`「${found.intent}」に合う音`, `Matches for "${found.intent}"`)}</span>
      <button class="btn sm icon ghost" onclick={() => (found = null)} title={tr("候補を閉じる", "Close the list")} aria-label={tr("候補を閉じる", "Close the list")}
        ><Icon name="x" /></button
      >
    </div>
    {#if found.note}<div class="hint">{found.note}</div>{/if}
    <ul class="found">
      {#each found.list as c (c.pick)}
        {@const chain = chainOf(c)}
        <li class="cand" class:used={used === c.pick}>
          <div class="cand-h">
            <b title={c.title}>{c.name}</b>
            <button
              class="btn sm"
              disabled={busy}
              onclick={() => use(c)}
              title={tr("このトラックの音源とエフェクトを、この音に置き換える(Ctrl+Z で戻せます)", "Replace this track's instrument and effects with this sound (Ctrl+Z to undo)")}
              aria-label={tr(`「${c.name}」を使う`, `Use "${c.name}"`)}
            >
              {#if building === c.pick}<span class="spin"><Icon name="loader-circle" /></span>{tr("準備中…", "Preparing…")}
              {:else}{#if used === c.pick}<Icon name="check" />{/if}{tr("この音を使う", "Use this")}{/if}
            </button>
          </div>
          <div class="why" title={c.why}>{c.why}</div>
          <div class="cand-f">
            <span class="chain" title={chainTitle(c)}>{#if chain.length > 0}{tr("エフェクト: ", "Effects: ")}{chain.join(" → ")}{/if}</span>
            <span class="from" title={tr(`どこの音か: ${c.origin}`, `Where it comes from: ${c.origin}`)}>{c.origin}</span>
          </div>
        </li>
      {:else}
        <li class="hint">{tr("合う音が見つかりませんでした。別の言葉で試してください", "No matches. Try other words")}</li>
      {/each}
    </ul>
    <label
      class="check"
      title={tr("選んだ音を測って、よく使う 8 つの感覚マクロも作る(少し時間がかかります)", "Also measures the sound and makes the main 8 macros (takes a little longer)")}
      ><input type="checkbox" bind:checked={easyPrefs.withKnobs} onchange={saveEasyPrefs} />{tr("かんたん調整マクロも一緒に作る", "Also make easy macros")}</label
    >
  {/if}

  <!-- ② 聞こえ方の 16 の軸 -->
  <div class="t second"><Icon name="sliders-horizontal" size={13} />{tr("聞こえ方で調整する", "Adjust how it sounds")}</div>
  <div class="views" role="group" aria-label={tr("表示する軸", "Which controls to show")}>
    {#each VIEWS as v (v)}
      <button class="view" class:on={view === v} aria-pressed={view === v} onclick={() => (view = v)}
        >{viewLabel(v)}{#if movedIn(v) && view !== v}<span class="moved" title={tr("動かした軸がある", "Has changes")}></span>{/if}</button
      >
    {/each}
  </div>
  <div class="axes">
    {#each shown as a, i (a.key)}
      {@const v = deltas[a.key] ?? 0}
      {#if view === "all" && shown[i - 1]?.group !== a.group}<div class="grp">{groupLabel(a.group)}</div>{/if}
      <div class="axis" title={`${axisLabel(a)}: ${axisDesc(a)}\n${tr("ダブルクリックで 0 に戻す", "Double-click to reset to 0")}`}>
        <span class="nm">{axisLabel(a)}</span>
        <input
          type="range"
          min="-100"
          max="100"
          step="5"
          value={v}
          disabled={working("shape")}
          data-axis={a.key}
          style="--from:{50 + Math.min(v, 0) / 2}%;--to:{50 + Math.max(v, 0) / 2}%"
          aria-label={axisLabel(a)}
          aria-valuetext={pct(v)}
          oninput={(e) => setDelta(a.key, Number(e.currentTarget.value))}
          ondblclick={() => setDelta(a.key, 0)}
        />
        <span class="val" class:on={v !== 0}>{pct(v)}</span>
      </div>
    {/each}
  </div>
  <label class="check" title={tr("今の音のつまみで届かない軸があれば、内蔵のエフェクトを足して近づける", "If the current knobs can't get there, add built-in effects to close the gap")}
    ><input type="checkbox" bind:checked={easyPrefs.autoFx} onchange={saveEasyPrefs} />{tr("足りない軸はエフェクトで補う", "Fill the gaps with effects")}</label
  >
  <div class="row">
    <button
      class="btn sm primary grow apply"
      disabled={!touched || busy}
      onclick={shape}
      title={tr(
        "音を鳴らして測りながら、つまみを決める。どの音源でも同じ数で同じだけ変わる(Ctrl+Z で戻せます)",
        "Plays and measures the sound to set the knobs, so the same number means the same change on any instrument (Ctrl+Z to undo)",
      )}
    >
      {#if working("shape")}<span class="spin"><Icon name="loader-circle" /></span>{tr("音を測っています…", "Measuring…")}
      {:else}<Icon name="check" />{tr("適用(実測合わせ)", "Apply (measured)")}{/if}
    </button>
    <button class="btn sm reset" disabled={!touched || busy} onclick={() => (deltas = {})} title={tr("動かした軸を全部 0 に戻す", "Set every control back to 0")}
      ><Icon name="rotate-ccw" />{tr("リセット", "Reset")}</button
    >
  </div>
  {#if result}
    {@const count = result.changed.length + (result.added_fx?.length ?? 0)}
    <div class="result" class:none={!result.entry_id} role="status">
      <div>{summary(result)}</div>
      {#if (!result.entry_id || result.short) && !easyPrefs.autoFx}
        <div class="hint">{tr("「足りない軸はエフェクトで補う」を入れると、もっと近づけられます", "Turn on “Fill the gaps with effects” to get closer")}</div>
      {/if}
      {#if Math.abs(result.level_change_db) >= 2}
        <div class="hint">{tr(`音量も ${signedDb(result.level_change_db)} 変わっています`, `The level also changed by ${signedDb(result.level_change_db)}`)}</div>
      {/if}
      {#if result.entry_id}
        <details>
          <summary>{tr(`動いたつまみ(${count})`, `What changed (${count})`)}</summary>
          {#each result.changed as m (m.path)}
            <div class="mv"><span class="grow">{knobName(m.path) ?? m.name}</span><span class="n">{num(m.from)} → {num(m.to)}</span></div>
          {/each}
          {#each result.added_fx ?? [] as f (f.id)}
            <div class="mv"><span class="grow">{fxName(f)}</span><span class="n">{tr("追加", "added")}</span></div>
          {/each}
          {#if result.side_effects}
            <div class="hint">
              {tr("一緒に動いた軸: ", "Also moved: ")}{Object.entries(result.side_effects)
                .map(([k, x]) => `${axisName(k)} ${pct(x * 100)}`)
                .join(tr("・", ", "))}
            </div>
          {/if}
        </details>
      {/if}
    </div>
  {/if}

  <!-- ③ マクロにする -->
  <button
    class="btn sm knobs"
    disabled={busy}
    onclick={makeKnobs}
    title={tr(
      "上に出ている軸を、今の音を 50 とするマクロにする。ドラッグしながら聴けて、オートメーションでも動かせる。もうあるものは今の音に合わせて作り直す",
      "Turns the controls shown above into macros centered on the current sound (50). Drag them while listening, or automate them. Existing ones are re-made to fit the current sound",
    )}
  >
    {#if working("knobs")}<span class="spin"><Icon name="loader-circle" /></span>{tr("音を測っています…", "Measuring…")}
    {:else}<Icon name="wand-sparkles" />{tr(`リアルタイム感覚マクロを作成(${viewLabel(view)})`, `Make real-time macros (${viewLabel(view)})`)}{/if}
  </button>
  <button class="more" onclick={onDetails} title={tr("音源・エフェクトのつまみやプラグインの画面を直接さわる", "Go to the instrument, effect and plugin controls")}
    >{tr("細かいつまみを直接さわる", "Go to the detailed knobs")}<Icon name="chevron-down" size={12} /></button
  >
</div>

<style>
  .easy {
    display: flex;
    flex-direction: column;
    gap: 7px;
    padding: 2px 12px 10px;
    font-size: var(--fs-sm);
  }

  .t {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .t.second {
    margin-top: 5px;
    padding-top: 9px;
    border-top: 1px solid var(--border);
  }

  .row {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  input[type="search"] {
    height: 24px;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    background: var(--bg-inset);
    color: var(--text);
    font-size: var(--fs-sm);
  }

  .chips,
  .views {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }

  .chip,
  .view {
    position: relative;
    height: 20px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: var(--r-lg);
    background: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    white-space: nowrap;
  }

  .view {
    padding: 0 6px;
    border-radius: var(--r-sm);
  }

  .chip:hover:not(:disabled),
  .view:hover:not(:disabled) {
    border-color: var(--border-strong);
    color: var(--text);
  }

  .view.on {
    border-color: var(--accent-dim);
    background: color-mix(in srgb, var(--accent) 14%, var(--bg-panel));
    color: var(--accent);
  }

  /* 隠れている所に動かした軸があることの印 */
  .moved {
    position: absolute;
    top: -2px;
    right: -2px;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent);
  }

  .wait {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .spin {
    display: inline-flex;
    animation: easy-spin 1s linear infinite;
  }

  @keyframes easy-spin {
    to {
      transform: rotate(360deg);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .spin {
      animation: none;
    }
  }

  .found-h {
    display: flex;
    align-items: center;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .found-h .grow {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .found {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .cand {
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--r-md);
    background: var(--bg-raised);
  }

  .cand.used {
    border-color: var(--accent-dim);
  }

  .cand-h {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .cand-h b {
    flex: 1 1 auto;
    min-width: 60px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-md);
  }

  .cand-h .btn {
    flex: none;
  }

  /* どこの音かは控えめに */
  .from {
    flex: 0 1 auto;
    min-width: 0;
    max-width: 45%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    padding: 0 5px;
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    color: var(--text-dim);
    font-size: 10px;
  }

  .why {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    margin-top: 2px;
    font-size: var(--fs-xs);
    line-height: 1.45;
    color: var(--text);
  }

  .cand-f {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 3px;
  }

  .chain {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .axes {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .grp {
    margin-top: 3px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .axis {
    display: grid;
    grid-template-columns: 74px 1fr 44px;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
  }

  .nm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* 中央(0)から、動かした分だけ色が付く(0 のときに半分まで塗られて見えないように) */
  .axis input {
    appearance: none;
    width: 100%;
    height: 14px;
    margin: 0;
    border-radius: var(--r-sm);
    background:
      linear-gradient(var(--text-dim), var(--text-dim)) center / 1px 10px no-repeat,
      linear-gradient(to right, var(--border-strong) var(--from), var(--accent) var(--from) var(--to), var(--border-strong) var(--to)) center / 100% 4px no-repeat;
  }

  .axis input::-webkit-slider-thumb {
    appearance: none;
    width: 12px;
    height: 12px;
    border-radius: 50%;
    background: var(--accent);
  }

  .axis input::-moz-range-thumb {
    width: 12px;
    height: 12px;
    border: 0;
    border-radius: 50%;
    background: var(--accent);
  }

  .axis input:disabled {
    opacity: 0.5;
  }

  .val {
    text-align: right;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
  }

  .val.on {
    color: var(--accent);
  }

  .check {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .check input {
    margin: 0;
    accent-color: var(--accent);
  }

  .result {
    padding: 6px 8px;
    border-left: 2px solid var(--ok);
    background: var(--bg-raised);
    font-size: var(--fs-xs);
    line-height: 1.5;
  }

  .result.none {
    border-left-color: var(--warn);
  }

  details summary {
    color: var(--text-dim);
    cursor: pointer;
  }

  .mv {
    display: flex;
    gap: 6px;
  }

  .mv .n {
    font-family: var(--mono);
    color: var(--text-dim);
  }

  .hint {
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
  }

  .knobs {
    min-width: 0;
    height: auto;
    min-height: 24px;
    white-space: normal;
  }

  .more {
    display: inline-flex;
    align-items: center;
    align-self: center;
    gap: 3px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }

  .more:hover:not(:disabled) {
    border: 0;
    color: var(--text);
  }
</style>
