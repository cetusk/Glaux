<script lang="ts">
  // 設定: プラグインのプリセットを探すフォルダを足す・外す(標準のフォルダは足さなくても探す)
  import { onMount } from "svelte";
  import { open as pickFolder } from "@tauri-apps/plugin-dialog";
  import * as api from "./api";
  import { tr } from "./i18n.svelte";
  import Icon from "./Icon.svelte";

  let folders = $state<api.PresetFolders | null>(null);
  let msg = $state<string | null>(null);
  let busy = $state(false);

  async function run(job: () => Promise<api.PresetFolders>) {
    busy = true;
    try {
      folders = await job();
      msg = null;
    } catch (e) {
      msg = String(e);
    } finally {
      busy = false;
    }
  }

  async function add() {
    const dir = await pickFolder({ directory: true, title: tr("プリセットのフォルダ", "Preset folder") });
    if (typeof dir === "string") await run(() => api.addPresetFolder(dir));
  }

  onMount(() => {
    run(api.presetFolders);
  });
</script>

<h3>
  {tr("プラグインのプリセット", "Plugin presets")}
  <button class="btn sm ghost" onclick={add} disabled={busy}><Icon name="plus" />{tr("フォルダを追加", "Add folder")}</button>
</h3>
<div class="desc">
  {tr(
    "標準の置き場所のほかに、プリセットを探すフォルダ(.vital・.fxp・.phaseplant・.vstpreset)。一覧は次に開いたときに探し直します。",
    "Folders to search for presets in addition to the standard locations (.vital, .fxp, .phaseplant, .vstpreset). Lists are refreshed the next time you open them.",
  )}
</div>
{#if folders}
  <ul>
    {#each folders.paths as p (p)}
      <li>
        <Icon name="folder" />
        <span title={p}>{p}</span>
        <button
          class="btn sm icon ghost"
          disabled={busy}
          onclick={() => run(() => api.removePresetFolder(p))}
          title={tr("一覧から外す(フォルダは消しません)", "Remove from the list (the folder is kept)")}
          aria-label={tr(`${p} を一覧から外す`, `Remove ${p} from the list`)}><Icon name="x" /></button
        >
      </li>
    {:else}
      <li class="empty">{tr("追加したフォルダはありません", "No folders added")}</li>
    {/each}
    {#each folders.env as p, i (i)}
      <li>
        <Icon name="folder" />
        <span title={p}>{p}</span>
        <small>GLAUX_PRESET_PATHS</small>
      </li>
    {/each}
  </ul>
{/if}
{#if msg}<div class="msg" role="alert">{msg}</div>{/if}

<style>
  h3 {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin: 22px 0 4px;
    padding-top: 12px;
    border-top: 1px solid var(--border);
    font-size: var(--fs-md);
    color: var(--text);
  }

  .desc,
  .msg {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.5;
  }

  .msg {
    margin-top: 6px;
    color: var(--danger-text);
    overflow-wrap: anywhere;
  }

  ul {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
  }

  li {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 30px;
    font-size: var(--fs-sm);
    color: var(--text);
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }

  li span {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  li.empty,
  small {
    color: var(--text-faint);
  }
</style>
