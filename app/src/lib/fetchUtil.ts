// 裏側への問い合わせを減らすための小さな部品(画面にも Tauri にも依存しない。単体で動かして確かめられる)。

/**
 * 「中身の署名」が変わったときだけ取り直す。同じ署名なら、取得済み・取得中・待ち中のどれでも何もしない。
 * 続けて変わる間は `delay` ms まとめる。後から始めた取得があれば、古い応答は捨てる。
 * 失敗したら署名を忘れるので、次に頼まれたときにまた取りにいく。
 */
export function createSigFetcher<T>(opts: { fetch: () => Promise<T>; apply: (v: T) => void; delay: number }) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let wanted: string | null = null;
  let seq = 0;
  return {
    request(sig: string) {
      if (sig === wanted) return;
      wanted = sig;
      const my = ++seq; // 前の署名で取得中のものは捨てる
      clearTimeout(timer);
      timer = setTimeout(async () => {
        try {
          const v = await opts.fetch();
          if (my === seq) opts.apply(v);
        } catch {
          if (my === seq) wanted = null;
        }
      }, opts.delay);
    },
  };
}

/**
 * つまみを動かしている間など、続けて来る頼みを「最新の 1 件」にまとめ、同時に走らせるのは 1 本だけにする。
 * `delay` ms 静かになったら実行する。動かし続けている間も `maxWait` ms ごとには 1 回実行する(表示が止まって見えないように)。
 * 実行中に来た頼みは、終わったあとに最新の 1 件だけを実行する。
 */
export function createLatest<A>(run: (arg: A) => Promise<unknown>, delay: number, maxWait = delay * 3) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let next: { arg: A } | null = null;
  let since = 0;
  let busy = false;
  const arm = () => {
    clearTimeout(timer);
    timer = setTimeout(fire, Math.max(0, Math.min(delay, since + maxWait - Date.now())));
  };
  async function fire() {
    timer = undefined;
    if (busy || !next) return;
    const { arg } = next;
    next = null;
    busy = true;
    try {
      await run(arg);
    } catch {
      // 失敗は run の中で扱う(ここでは次の頼みを止めないだけ)
    } finally {
      busy = false;
      if (next) arm();
    }
  }
  return {
    request(arg: A) {
      if (!next) since = Date.now();
      next = { arg };
      if (!busy) arm();
    },
    /** 待っている頼みを捨てる(実行中のものは止めない) */
    cancel() {
      next = null;
      clearTimeout(timer);
      timer = undefined;
    },
  };
}

/** 上限のある対応表(使っていない古いものから捨てる) */
export class LruMap<K, V> {
  private m = new Map<K, V>();
  constructor(private max: number) {}
  get size(): number {
    return this.m.size;
  }
  has(k: K): boolean {
    return this.m.has(k);
  }
  get(k: K): V | undefined {
    const v = this.m.get(k);
    if (v !== undefined) {
      this.m.delete(k);
      this.m.set(k, v);
    }
    return v;
  }
  set(k: K, v: V): this {
    this.m.delete(k);
    this.m.set(k, v);
    while (this.m.size > this.max) this.m.delete(this.m.keys().next().value as K);
    return this;
  }
  delete(k: K): boolean {
    return this.m.delete(k);
  }
  clear(): void {
    this.m.clear();
  }
}

/** 取得の結果を共有する(取得中の同じ頼みも合流する)。失敗したものは残さない */
export class PromiseCache<T> {
  private m: LruMap<string, Promise<T>>;
  constructor(max: number) {
    this.m = new LruMap(max);
  }
  get size(): number {
    return this.m.size;
  }
  has(key: string): boolean {
    return this.m.has(key);
  }
  get(key: string, load: () => Promise<T>): Promise<T> {
    const hit = this.m.get(key);
    if (hit) return hit;
    const p = load();
    this.m.set(key, p);
    p.catch(() => this.forget(key, p));
    return p;
  }
  /** 今入っているのが `p` のときだけ消す(後から入れ直したものは消さない) */
  forget(key: string, p: Promise<T>): void {
    if (this.m.get(key) === p) this.m.delete(key);
  }
  clear(): void {
    this.m.clear();
  }
}
