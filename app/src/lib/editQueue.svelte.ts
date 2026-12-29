// 曲の編集を 1 つずつ順に行い、変わった曲が画面に届いてから次へ進むための列。
// クリップ全体を置き換える編集(音声クリップの設定)や、続けて押すキー操作で、古い値をもとに前の変更を消さないように使う
import { untrack } from "svelte";
import type { Project } from "./types";

export class EditQueue {
  private getProject: () => Project;
  private tail: Promise<void> = Promise.resolve();
  private waiters: (() => void)[] = [];
  /// 待っている・行っている編集の数(押しっぱなしのキーの繰り返しを間引くのに使う)
  pending = 0;

  constructor(getProject: () => Project) {
    this.getProject = getProject;
    $effect(() => {
      void getProject();
      untrack(() => {
        const waiting = this.waiters;
        this.waiters = [];
        for (const done of waiting) done();
      });
    });
  }

  /// 列の終わりに足す(失敗しても次へ進む)
  run(job: () => Promise<void>): void {
    this.pending++;
    this.tail = this.tail.then(job).catch(() => {}).finally(() => this.pending--);
  }

  /// 今までに足した編集がすべて終わるまで待つ
  idle(): Promise<void> {
    return this.tail;
  }

  /// `job`(曲を変える処理)の結果が画面に届くまで待つ。`before` = 編集を送る前の曲
  async andRefresh<T>(job: () => Promise<T>, before: Project = this.getProject()): Promise<T> {
    const r = await job();
    if (this.getProject() !== before) return r;
    await new Promise<void>((done) => {
      this.waiters.push(done);
      setTimeout(done, 1500); // 通知を取りこぼしても止まらないように
    });
    return r;
  }
}
