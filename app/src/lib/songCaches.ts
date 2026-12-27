// 曲ごとの控え(波形・つまみの一覧・音色エディタの状態など)をまとめて捨てる。
// 別の曲を開いたときに App が呼ぶ。曲の写し(デモ曲など)はトラック・クリップの ID が同じことがあるので、
// 残しておくと前の曲の音色や波形が出てしまう
import { clearAutomationLanes } from "./automationLanes.svelte";
import { peakCache } from "./peakCache";
import { clearReferenceFailures } from "./reference.svelte";
import { clearSfzInfo } from "./sfzInfo";
import { forgetSong } from "./soundEditor/core.svelte";
import { clearTrackParams } from "./trackParams";

export function clearSongCaches(): void {
  peakCache.clear();
  clearTrackParams();
  clearReferenceFailures();
  forgetSong();
  clearSfzInfo();
  clearAutomationLanes();
}
