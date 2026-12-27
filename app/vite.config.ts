import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { readFileSync } from "node:fs";
import { execSync } from "node:child_process";

// 設定の「このアプリについて」に出す版(版上げで package.json と tauri.conf.json をそろえて上げる)
const pkg = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf-8"));

// ビルド番号 = Git のコミットの通し番号(同じコミットからは同じ番号、新しいほど大きい)と、短いコミット ID。
// Git が使えない所でビルドしたときは空(版は 3 桁だけ出す)
function git(args: string): string {
  try {
    return execSync(`git ${args}`, { cwd: new URL(".", import.meta.url), stdio: ["ignore", "pipe", "ignore"] })
      .toString()
      .trim();
  } catch {
    return "";
  }
}
const build = git("rev-list --count HEAD");
const commit = git("rev-parse --short HEAD");

// 出力を分ける塊。1 つの大きなファイル(500 kB 超)にしない。どれも起動時に読む(開くときの待ちも、読み損ねも無い)。
// 塊は必ず下から上へ一方向に使う(vendor ← core ← 各画面 ← index)。輪になると、読み込みの途中で
// まだ用意のできていない物を使って起動時に落ちる。songCaches.ts は音色エディタを使うので core に入れない
function chunkOf(id: string): string | undefined {
  const p = id.replaceAll("\\", "/");
  if (p.includes("/node_modules/")) return "vendor";
  const file = p.split("/src/lib/")[1]?.split("?")[0];
  if (!file) return undefined;
  if (file.startsWith("soundEditor/") || file === "SoundEditor.svelte") return "sound-editor";
  if (/^(PianoRoll\w*|VelocityLane|DrumKit|Fretboard)\.svelte$/.test(file)) return "piano-roll";
  if (/^(DesignView|DesignProposals|DesignDetail|PlanHistoryPanel)\.svelte$/.test(file)) return "design";
  if (/^(SettingsPanel|ExportDialog|WelcomeDialog|ReconView)\.svelte$/.test(file)) return "dialogs";
  if (/^[^/]+\.ts$/.test(file) && file !== "songCaches.ts") return "core";
  return undefined;
}

// Tauri のテンプレートに準拠: ポート固定、src-tauri は監視対象外
export default defineConfig({
  plugins: [svelte()],
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
    __APP_BUILD__: JSON.stringify(/^\d+$/.test(build) ? build : ""),
    __APP_COMMIT__: JSON.stringify(commit),
  },
  clearScreen: false,
  build: {
    // CSS は 1 つのまま(分けると読み込む順で重なりの優先が変わりうる)
    cssCodeSplit: false,
    rollupOptions: { output: { manualChunks: chunkOf } },
  },
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
});
