<script lang="ts">
  // 下のパネル: チャットと履歴。高さ・左右の割合はドラッグで変え、localStorage に覚える
  import ChatPanel from "./ChatPanel.svelte";
  import HistoryPanel from "./HistoryPanel.svelte";
  import Icon from "./Icon.svelte";
  import PlanHistoryPanel from "./PlanHistoryPanel.svelte";
  import { tr } from "./i18n.svelte";
  import type { ProjectSync } from "./projectSync.svelte";
  import { soundEditorStore, viewStore } from "./selection.svelte";

  let { sync }: { sync: ProjectSync } = $props();

  // レイアウト(ドラッグで調整、localStorage に保存)
  function loadNum(key: string, fallback: number): number {
    try {
      const v = Number(localStorage.getItem(key));
      return Number.isFinite(v) && v > 0 ? v : fallback;
    } catch {
      return fallback;
    }
  }
  let bottomHeight = $state(loadNum("glaux.bottomHeight", 280));
  /** 音色エディタを開いている間の下のパネルの高さ(エディタに縦を譲る。別に覚える) */
  let bottomHeightEditor = $state(loadNum("glaux.bottomHeightEditor", 112));
  const editorOpen = $derived(soundEditorStore.trackId != null);
  const shownBottom = $derived(editorOpen ? bottomHeightEditor : bottomHeight);
  /// 下のパネル(チャット・履歴)を隠しているか(狭い画面でピアノロールを広く使う)
  let bottomCollapsed = $state(loadNum("glaux.bottomCollapsed", 0) === 1);

  function toggleBottom() {
    bottomCollapsed = !bottomCollapsed;
    try {
      localStorage.setItem("glaux.bottomCollapsed", bottomCollapsed ? "1" : "0");
    } catch {
      // 保存できなくても動作には関係しない
    }
  }
  let chatFrac = $state(loadNum("glaux.chatFrac", 0.6));

  function saveLayout() {
    try {
      localStorage.setItem("glaux.bottomHeight", String(bottomHeight));
      localStorage.setItem("glaux.bottomHeightEditor", String(bottomHeightEditor));
      localStorage.setItem("glaux.chatFrac", String(chatFrac));
    } catch {
      // localStorage が使えなくても動作に支障なし
    }
  }

  /** 下のパネルの高さの上限(CSS の max-height: 45vh と同じ。超えた分を覚えると、戻すときに動かない区間ができる) */
  const maxBottomHeight = () => Math.max(140, Math.min(window.innerHeight - 200, window.innerHeight * 0.45));

  /** 仕切りのドラッグ: 既定の動き(文字の選択)を止め、ポインタを仕切りにつかませる。
   *  止めないと、選択のドラッグに合わせて近くのスクロール領域(タイムライン・ピアノロール)が動いていた */
  function startResize(e: PointerEvent, cls: "resizing-h" | "resizing-w", move: (ev: PointerEvent) => void) {
    e.preventDefault();
    const handle = e.currentTarget as HTMLElement;
    try {
      handle.setPointerCapture(e.pointerId);
    } catch {
      // つかめなくても window で受ける
    }
    document.body.classList.add(cls);
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
      document.body.classList.remove(cls);
      saveLayout();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  }

  function startRowResize(e: PointerEvent) {
    const startY = e.clientY;
    const editor = editorOpen;
    const startH = Math.min(editor ? bottomHeightEditor : bottomHeight, maxBottomHeight());
    startResize(e, "resizing-h", (ev) => {
      const h = Math.min(Math.max(startH + (startY - ev.clientY), editor ? 110 : 140), maxBottomHeight());
      if (editor) bottomHeightEditor = h;
      else bottomHeight = h;
    });
  }

  function startColResize(e: PointerEvent) {
    const container = (e.currentTarget as HTMLElement).parentElement!;
    const rect = container.getBoundingClientRect();
    startResize(e, "resizing-w", (ev) => {
      chatFrac = Math.min(Math.max((ev.clientX - rect.left) / rect.width, 0.25), 0.8);
    });
  }

  /// 下の履歴の欄のタブ(設計画面では計画の履歴を先に出す)
  let historyTab = $state<"plan" | "song">("plan");
</script>

<div
  class="row-handle"
  role="separator"
  aria-orientation="horizontal"
  class:collapsed={bottomCollapsed}
  onpointerdown={(e) => !bottomCollapsed && startRowResize(e)}
  title={bottomCollapsed ? undefined : tr("ドラッグで高さを調整", "Drag to resize height")}
>
  <button
    class="btn collapse-btn"
    onpointerdown={(e) => e.stopPropagation()}
    onclick={toggleBottom}
    title={bottomCollapsed
      ? tr("チャットと履歴を表示する", "Show chat and history")
      : tr("チャットと履歴を隠して、タイムライン・ピアノロールを広く使う", "Hide chat and history to give the timeline and piano roll more room")}
    aria-label={bottomCollapsed ? tr("下のパネルを表示", "Show bottom panel") : tr("下のパネルを隠す", "Hide bottom panel")}
    aria-expanded={!bottomCollapsed}
  ><Icon name={bottomCollapsed ? "chevron-up" : "chevron-down"} />{#if bottomCollapsed}{tr("チャット・履歴", "Chat / History")}{/if}</button>
</div>
<!-- 隠しても部品は残す(チャットの表示中の会話が消えないように) -->
<section class="bottom-area" class:collapsed={bottomCollapsed} style="height:{shownBottom}px">
  <div class="chat-section" style="flex:0 0 {chatFrac * 100}%">
    <ChatPanel project={sync.project} />
  </div>
  <div class="col-handle" role="separator" aria-orientation="vertical" onpointerdown={startColResize} title={tr("ドラッグで幅を調整", "Drag to resize width")}></div>
  <div class="history-section">
    {#if viewStore.main === "design"}
      <div class="history-tabs" role="tablist" aria-label={tr("履歴の切り替え", "Switch history")}>
        <button role="tab" class="btn sm" class:on={historyTab === "plan"} aria-selected={historyTab === "plan"} onclick={() => (historyTab = "plan")}
          >{tr("計画の履歴", "Plan history")}</button
        >
        <button role="tab" class="btn sm" class:on={historyTab === "song"} aria-selected={historyTab === "song"} onclick={() => (historyTab = "song")}
          >{tr("曲の履歴", "Song history")}</button
        >
      </div>
    {/if}
    {#if viewStore.main === "design" && historyTab === "plan"}
      <PlanHistoryPanel />
    {:else}
      <HistoryPanel
          entries={sync.entries}
          total={sync.historyTotal}
          redoable={sync.redoable}
          onLoadMore={() => sync.loadMoreHistory()}
        />
    {/if}
  </div>
</section>

<style>
  .bottom-area {
    flex-shrink: 0;
    background: var(--bg-panel);
    display: flex;
    min-height: 0;
    /* 低い画面でタイムラインが潰れないように(高さ 330px の画面で 0px になっていた) */
    max-height: 45vh;
  }

  .bottom-area.collapsed {
    display: none;
  }

  .row-handle {
    position: relative;
    height: 5px;
    flex-shrink: 0;
    cursor: row-resize;
    background: var(--border);
    touch-action: none;
  }

  /* 下のパネルを隠している間は高さを変えられない(見えない領域の高さだけ変わっていた) */
  .row-handle.collapsed {
    cursor: default;
  }

  .collapse-btn {
    position: absolute;
    left: 50%;
    top: 50%;
    transform: translate(-50%, -50%);
    z-index: 2;
    height: 16px;
    padding: 0 10px;
    font-size: 10px;
    border-radius: 8px;
    --icon-size: 12px;
  }

  .row-handle:not(.collapsed):hover,
  .col-handle:hover {
    background: var(--accent-dim);
  }

  .col-handle {
    width: 5px;
    flex-shrink: 0;
    cursor: col-resize;
    background: var(--border);
    touch-action: none;
  }

  .chat-section {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .history-tabs {
    display: flex;
    gap: 4px;
    padding: 8px 10px 0;
  }

  .history-section {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
  }
</style>
