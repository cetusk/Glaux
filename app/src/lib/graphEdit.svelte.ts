// エフェクトの絵(EQ・コンプなど)をつかんで動かす編集の、試聴と確定。
// 動かしている間は api.previewEdit(音だけ。履歴に載せない)、離したら api.applyEdit を 1 回だけ。
// ホイールや矢印キーは「離す」がないので、手が止まってから 1 回にまとめて確定する。
import * as api from "./api";
import type { ParamView } from "./types";

export interface ParamChange {
  p: ParamView;
  value: number;
}

/** ホイール・矢印キーの手が止まったとみなすまで */
const SETTLE_MS = 400;

export class GraphEdit {
  /** 動かしている間と、確定した値が届くまでの表示の値(つまみのパス → 値) */
  live = $state.raw<Record<string, number>>({});
  #command: (p: ParamView, value: number) => unknown | null;
  /** つかんでいる絵(null = つかんでいない) */
  #owner: object | null = null;
  #later: { timer: ReturnType<typeof setTimeout>; label: string; commands: Map<string, unknown> } | null = null;

  constructor(command: (p: ParamView, value: number) => unknown | null) {
    this.#command = command;
  }

  #commands(changes: ParamChange[]): Map<string, unknown> {
    const out = new Map<string, unknown>();
    for (const c of changes) {
      const cmd = this.#command(c.p, c.value);
      if (cmd) out.set(c.p.path, cmd);
    }
    return out;
  }

  #show(changes: ParamChange[]) {
    this.live = { ...this.live, ...Object.fromEntries(changes.map((c) => [c.p.path, c.value])) };
  }

  #apply(commands: unknown[], label: string) {
    // 成功したら、新しい値が届いたときに live を外す(settled)。失敗したら(知らせは applyEdit が出す)元の値と音に戻す
    api.applyEdit(commands, label).catch(() => this.cancel());
  }

  /** つかんだ */
  begin(owner: object) {
    this.flush();
    this.#owner = owner;
  }

  /** つかんで動かしている間の値を聴かせる */
  preview(changes: ParamChange[]) {
    this.#show(changes);
    api.previewEdit([...this.#commands(changes).values()]);
  }

  /** まとめて確定する前の試作一覧で表示と試聴を置き換える(戻した項目の残像を残さない) */
  previewDraft(changes: ParamChange[]) {
    this.live = Object.fromEntries(changes.map((c) => [c.p.path, c.value]));
    api.previewEdit([...this.#commands(changes).values()]);
  }

  /** 離した: 1 回の編集として確定する(元の値のままなら何もしない) */
  commit(changes: ParamChange[], label: string) {
    this.#owner = null;
    if (changes.every((c) => Number(c.p.current) === c.value)) {
      this.cancel();
      return;
    }
    this.#show(changes);
    this.#apply([...this.#commands(changes).values()], label);
  }

  /** ホイール・矢印キー: 聴かせながら、手が止まったら 1 回にまとめて確定する */
  commitLater(changes: ParamChange[], label: string) {
    if (this.#later && this.#later.label !== label) this.flush();
    this.#show(changes);
    const commands = this.#later?.commands ?? new Map<string, unknown>();
    // コマンドは今作る(手が止まる前に別のトラックへ切り替えても、元のトラックに当たるように)
    for (const [path, cmd] of this.#commands(changes)) commands.set(path, cmd);
    clearTimeout(this.#later?.timer);
    this.#later = { label, commands, timer: setTimeout(() => this.flush(), SETTLE_MS) };
    api.previewEdit([...commands.values()]);
  }

  /** まとめている途中の編集を今すぐ確定する */
  flush() {
    const l = this.#later;
    if (!l) return;
    clearTimeout(l.timer);
    this.#later = null;
    this.#apply([...l.commands.values()], l.label);
  }

  /** 動かすのをやめて、確定している音と表示に戻す */
  cancel() {
    this.#owner = null;
    this.live = {};
    api.previewEdit([]);
  }

  /** 絵が消えるとき: つかんだままなら戻す */
  release(owner: object) {
    if (this.#owner === owner) this.cancel();
  }

  /** 新しいつまみの値が届いた: 動かしている途中でなければ、控えの表示を外す */
  settled() {
    if (!this.#owner && !this.#later && Object.keys(this.live).length > 0) this.live = {};
  }
}
