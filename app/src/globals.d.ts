/// ビルド時に vite.config.ts の define で埋める
declare const __APP_VERSION__: string;
/// ビルド番号(Git のコミットの通し番号。分からなければ空)と短いコミット ID
declare const __APP_BUILD__: string;
declare const __APP_COMMIT__: string;

/// 画面の部品(.svelte)。中身の型は見ず、部品として読み込めることだけを tsc に伝える
declare module "*.svelte" {
  import type { Component } from "svelte";
  const component: Component;
  export default component;
}
