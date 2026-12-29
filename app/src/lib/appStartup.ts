// 起動時に、前回選んだオーディオ・MIDI のデバイスに戻す(抜かれていたら既定のまま)
import * as api from "./api";
import { tr } from "./i18n.svelte";
import { settings } from "./settings.svelte";
import { showToast } from "./toast.svelte";

/// 使用中のオーディオデバイス(フッター表示用)
export interface AudioDevInfo {
  output: string | null;
  input: string | null;
  rate: number;
  midi: string | null;
}

/// 使用中のデバイスを聞く。オーディオが使えない環境では null
export async function readAudioDev(): Promise<AudioDevInfo | null> {
  try {
    const d = await api.audioDevices();
    const m = await api.midiInputs().catch(() => ({ current: null }));
    return { output: d.current_output, input: d.current_input, rate: d.sample_rate, midi: m.current };
  } catch {
    return null;
  }
}

export async function restoreDevices(onError: (message: string) => void): Promise<void> {
  if (settings.outputVolumeDb !== 0) {
    await api.setOutputVolume(settings.outputVolumeDb).catch(() => {});
  }
  if (settings.bufferFrames) {
    await api.setBufferSize(settings.bufferFrames).catch(() => {});
  }
  if (settings.outputDevice) {
    await api.setOutputDevice(settings.outputDevice).catch(() => {
      onError(tr(
        `前回の出力デバイス「${settings.outputDevice}」が見つからないため、既定のデバイスを使います`,
        `Previous output device "${settings.outputDevice}" was not found. Using the default device`,
      ));
    });
  }
  if (settings.inputDevice) {
    await api.setInputDevice(settings.inputDevice).catch(() => {});
  }
  if (settings.midiInput) {
    await api.setMidiInput(settings.midiInput).catch(() => {
      showToast(
        "warn",
        tr(
          `前回の MIDI 入力「${settings.midiInput}」が見つかりません(接続して設定で選び直してください)`,
          `Previous MIDI input "${settings.midiInput}" was not found (connect it and select it again in Settings)`,
        ),
      );
    });
  }
}
