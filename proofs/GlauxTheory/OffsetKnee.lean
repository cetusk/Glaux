import GlauxTheory.SelfMetricPartition

/-!
# 音の終わりを決め直す段と、起こす経路全体の 7 定理

余韻まで伸びて聞こえる音符から、鍵を離した時刻(折れ点)を取り出す方法の、代数としての正しさを確かめる。
`crates/glaux-engine/src/offset_knee.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* どれも**仮定した模型の中での**性質。7.1・7.2 は「音が 1 つだけで、大きさ(dB)がちょうど 2 本の直線、揃い具合がちょうど
  2 つの値」のときの一意さで、雑音・ほかの音・揺れるフィルタがあるときの誤差の大きさは何も言わない。
  各定理の説明に、置いた仮定と、仮定が破れたときに何が起きるかを書く。
-/

namespace GlauxTheory

/-! ## 準備 -/

theorem sq_nonneg' (a : Rat) : 0 ≤ a ^ 2 := by
  rw [Rat.pow_succ, Rat.pow_succ, Rat.pow_zero, Rat.one_mul]
  rcases Rat.le_total (a := 0) (b := a) with h | h
  · exact Rat.mul_nonneg h h
  · have := Rat.mul_nonneg (show 0 ≤ -a by grind) (show 0 ≤ -a by grind)
    grind

theorem sq_pos' {a : Rat} (h : a ≠ 0) : 0 < a ^ 2 := by
  rw [Rat.pow_succ, Rat.pow_succ, Rat.pow_zero, Rat.one_mul]
  rcases Rat.le_total (a := 0) (b := a) with h' | h'
  · exact Rat.mul_pos (by grind) (by grind)
  · have := Rat.mul_pos (show 0 < -a by grind) (show 0 < -a by grind)
    grind

/-- 負でない数の和は、続く 3 つの和より小さくない -/
theorem triple_le_sumTo {n : Nat} {f : Nat → Rat} (h : ∀ i, i < n → 0 ≤ f i) {j : Nat}
    (hj : j + 2 < n) : f j + f (j + 1) + f (j + 2) ≤ sumTo n f := by
  induction n with
  | zero => omega
  | succ n ih =>
    have h1 := h n (Nat.lt_succ_self n)
    simp only [sumTo]
    rcases Nat.lt_or_ge (j + 2) n with hk | hk
    · have := ih (fun i hi => h i (Nat.lt_succ_of_lt hi)) hk
      grind
    · have e : j + 2 = n := by omega
      have := add_le_sumTo (fun i hi => h i (Nat.lt_succ_of_lt hi)) (show j < j + 1 by omega)
        (show j + 1 < n by omega)
      rw [e]
      grind

theorem sumTo_eq_zero {n : Nat} {f : Nat → Rat} (h : ∀ i, i < n → f i = 0) : sumTo n f = 0 := by
  rw [sumTo_congr h]; exact sumTo_zero n

theorem cast_succ (n : Nat) : ((n + 1 : Nat) : Rat) = (n : Rat) + 1 := Rat.natCast_add _ _

/-! ## 定理 7.1 -/

/-- 離した時刻 `ks` で傾きが `s₁` から `s₂` に折れる、dB で見た大きさ -/
def kneeSignal (c s₁ s₂ : Rat) (ks t : Nat) : Rat :=
  if t ≤ ks then c + s₁ * t else c + s₁ * ks + s₂ * ((t : Rat) - ks)

/-- 時刻 `lo, …, lo + len - 1` を直線 `a + b t` で説明した残りの 2 乗和 -/
def lineErr (y : Nat → Rat) (a b : Rat) (lo len : Nat) : Rat :=
  sumTo len (fun i => (y (lo + i) - (a + b * ((lo + i : Nat) : Rat))) ^ 2)

/-- 時刻 `0, …, n` を `k` で分け、前(`0..k`)と後(`k..n`)を別々の直線で説明した残り。`k` は両方に入れる
(入れないと、1 つ手前で分けても残りが 0 になり、折れ点が 1 つに決まらない) -/
def kneeErr (y : Nat → Rat) (n k : Nat) (a₁ b₁ a₂ b₂ : Rat) : Rat :=
  lineErr y a₁ b₁ 0 (k + 1) + lineErr y a₂ b₂ k (n - k + 1)

theorem lineErr_nonneg (y : Nat → Rat) (a b : Rat) (lo len : Nat) : 0 ≤ lineErr y a b lo len :=
  sumTo_nonneg (fun _ _ => sq_nonneg' _)

/-- 続く 3 点の 2 階の差分が `D` なら、どんな直線でも残りは `D² / 6` より小さくならない -/
theorem lineErr_curvature {y : Nat → Rat} {a b D : Rat} {lo len j : Nat} (hj : j + 2 < len)
    (hD : y (lo + j) - 2 * y (lo + j + 1) + y (lo + j + 2) = D) :
    D ^ 2 / 6 ≤ lineErr y a b lo len := by
  have h3 := triple_le_sumTo
    (f := fun i => (y (lo + i) - (a + b * ((lo + i : Nat) : Rat))) ^ 2)
    (fun _ _ => sq_nonneg' _) hj
  unfold lineErr
  refine Rat.le_trans ?_ h3
  have e1 : ((lo + j + 1 : Nat) : Rat) = ((lo + j : Nat) : Rat) + 1 := cast_succ (lo + j)
  have e2 : ((lo + j + 2 : Nat) : Rat) = ((lo + j : Nat) : Rat) + 2 := by
    have := cast_succ (lo + j + 1)
    have e : lo + j + 2 = lo + j + 1 + 1 := by omega
    rw [e, this, e1]; grind
  simp only [← Nat.add_assoc, e1, e2]
  generalize ((lo + j : Nat) : Rat) = t
  generalize y (lo + j) = p at hD ⊢
  generalize y (lo + j + 1) = q at hD ⊢
  generalize y (lo + j + 2) = r at hD ⊢
  -- 残りの 2 階の差分も D(直線は 2 階の差分が 0)
  have hr : (p - (a + b * t)) - 2 * (q - (a + b * (t + 1))) + (r - (a + b * (t + 2))) = D := by
    grind
  generalize p - (a + b * t) = u at hr ⊢
  generalize q - (a + b * (t + 1)) = v at hr ⊢
  generalize r - (a + b * (t + 2)) = w at hr ⊢
  have s1 := sq_nonneg' (u + v + w)
  have s2 := sq_nonneg' (u - w)
  subst hr
  grind

/-- **定理 7.1(離した時刻の折れ点は 1 つに決まる)** 時刻 `0..n` の大きさ(dB)が、離した時刻 `ks`(両端でない)まで傾き `s₁`、
その後は傾き `s₂ < s₁` の直線なら:

* `ks` で分けると、残りが 0 になる 2 本の直線がある
* ほかのどこで分けても、**どんな 2 本の直線でも**、残りは `(s₁ - s₂)² / 6` 以上(だから正)

残りの下限は折れの鋭さだけで決まり、分ける場所や曲の長さによらない。

仮定: 音が 1 つだけで、大きさが dB でちょうど直線(指数の減り方)。**離しても傾きが変わらない音(はじめから減り続ける
撥弦など、`s₁ = s₂`)には折れ点が無く、何も決まらない**(`no_knee_no_information`)。曲では、`(s₁ - s₂)² / 6` より大きい
揺れ(フィルタの動き・ほかの音)があると、別の所が選ばれうる -/
theorem theorem_7_1_release_knee_unique (c s₁ s₂ : Rat) (n ks : Nat) (hs : s₂ < s₁)
    (h0 : 0 < ks) (hn : ks < n) :
    (∃ a₁ b₁ a₂ b₂ : Rat, kneeErr (kneeSignal c s₁ s₂ ks) n ks a₁ b₁ a₂ b₂ = 0) ∧
    (∀ k : Nat, k ≤ n → k ≠ ks → ∀ a₁ b₁ a₂ b₂ : Rat,
      (s₁ - s₂) ^ 2 / 6 ≤ kneeErr (kneeSignal c s₁ s₂ ks) n k a₁ b₁ a₂ b₂ ∧
      0 < kneeErr (kneeSignal c s₁ s₂ ks) n k a₁ b₁ a₂ b₂) := by
  refine ⟨⟨c, s₁, c + s₁ * ks - s₂ * ks, s₂, ?_⟩, ?_⟩
  · have e1 : lineErr (kneeSignal c s₁ s₂ ks) c s₁ 0 (ks + 1) = 0 := by
      apply sumTo_eq_zero
      intro i hi
      have : 0 + i ≤ ks := by omega
      simp only [kneeSignal, this, ite_true]
      grind
    have e2 : lineErr (kneeSignal c s₁ s₂ ks) (c + s₁ * ks - s₂ * ks) s₂ ks (n - ks + 1) = 0 := by
      apply sumTo_eq_zero
      intro i _
      unfold kneeSignal
      split
      · have : i = 0 := by omega
        subst this
        simp only [Nat.add_zero]
        grind
      · grind
    unfold kneeErr
    rw [e1, e2]; grind
  · intro k hk hne a₁ b₁ a₂ b₂
    obtain ⟨j, rfl⟩ : ∃ j, ks = j + 1 := ⟨ks - 1, by omega⟩
    have hpos : 0 < (s₁ - s₂) ^ 2 := sq_pos' (by grind)
    -- 折れ点をはさむ 3 点の 2 階の差分は s₂ - s₁
    have hD : kneeSignal c s₁ s₂ (j + 1) j - 2 * kneeSignal c s₁ s₂ (j + 1) (j + 1) +
        kneeSignal c s₁ s₂ (j + 1) (j + 2) = s₂ - s₁ := by
      have q1 : j ≤ j + 1 := by omega
      have q2 : ¬ j + 2 ≤ j + 1 := by omega
      have c1 := cast_succ j
      have c2 := cast_succ (j + 1)
      simp only [kneeSignal, q1, q2, Nat.le_refl, ite_true, ite_false]
      rw [show ((j + 2 : Nat) : Rat) = (j : Rat) + 2 by
        rw [show j + 2 = j + 1 + 1 from rfl, c2, c1]; grind, c1]
      grind
    have hsq : (s₂ - s₁) ^ 2 = (s₁ - s₂) ^ 2 := by grind
    have bound : (s₁ - s₂) ^ 2 / 6 ≤ kneeErr (kneeSignal c s₁ s₂ (j + 1)) n k a₁ b₁ a₂ b₂ := by
      unfold kneeErr
      have n1 := lineErr_nonneg (kneeSignal c s₁ s₂ (j + 1)) a₁ b₁ 0 (k + 1)
      have n2 := lineErr_nonneg (kneeSignal c s₁ s₂ (j + 1)) a₂ b₂ k (n - k + 1)
      rcases Nat.lt_or_gt_of_ne hne with h | h
      · -- 早く分けた: 折れ点が後ろの区間に入る
        have := lineErr_curvature (y := kneeSignal c s₁ s₂ (j + 1)) (a := a₂) (b := b₂)
          (D := s₂ - s₁) (lo := k) (len := n - k + 1) (j := j - k) (by omega)
          (by rw [show k + (j - k) = j by omega]; exact hD)
        rw [hsq] at this
        grind
      · have := lineErr_curvature (y := kneeSignal c s₁ s₂ (j + 1)) (a := a₁) (b := b₁)
          (D := s₂ - s₁) (lo := 0) (len := k + 1) (j := j) (by omega)
          (by rw [Nat.zero_add]; exact hD)
        rw [hsq] at this
        grind
    exact ⟨bound, by grind⟩

/-- 離しても傾きが変わらなければ、どこで分けても残りは 0(折れ点は決まらない) -/
theorem no_knee_no_information (c s : Rat) (n ks k : Nat) :
    kneeErr (kneeSignal c s s ks) n k c s c s = 0 := by
  have h : ∀ t : Nat, kneeSignal c s s ks t = c + s * t := by
    intro t; unfold kneeSignal; split <;> grind
  have z : ∀ lo len, lineErr (kneeSignal c s s ks) c s lo len = 0 := by
    intro lo len
    apply sumTo_eq_zero
    intro i _
    rw [h]; grind
  unfold kneeErr
  rw [z, z]; grind

/-! ## 定理 7.2 -/

/-- 直接音の間は揃い具合 `d`、余韻だけになったら `r` -/
def coherenceStep (d r : Rat) (ks t : Nat) : Rat := if t < ks then d else r

/-- 区間 `lo, …, lo + len - 1` の、値 `m` からの 2 乗誤差の和 -/
def flatErr (x : Nat → Rat) (m : Rat) (lo len : Nat) : Rat :=
  sumTo len (fun i => (x (lo + i) - m) ^ 2)

/-- 区間の平均 -/
def segMean (x : Nat → Rat) (lo len : Nat) : Rat := sumTo len (fun i => x (lo + i)) / len

/-- 時刻 `0, …, n - 1` を `k` で分け、それぞれの平均からの誤差を足したもの -/
def stepErr (x : Nat → Rat) (n k : Nat) : Rat :=
  flatErr x (segMean x 0 k) 0 k + flatErr x (segMean x k (n - k)) k (n - k)

theorem flatErr_nonneg (x : Nat → Rat) (m : Rat) (lo len : Nat) : 0 ≤ flatErr x m lo len :=
  sumTo_nonneg (fun _ _ => sq_nonneg' _)

theorem segMean_const {x : Nat → Rat} {v : Rat} {lo len : Nat} (hl : 0 < len)
    (h : ∀ i, i < len → x (lo + i) = v) : segMean x lo len = v := by
  unfold segMean
  rw [sumTo_congr h]
  have e : ∀ m : Nat, sumTo m (fun _ => v) = (m : Rat) * v := by
    intro m
    induction m with
    | zero => simp only [sumTo]; grind
    | succ m ih => simp only [sumTo, ih, cast_succ]; grind
  have hp : (0 : Rat) < len := Rat.natCast_pos.mpr hl
  have hi : (len : Rat) * (len : Rat)⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
  rw [e, Rat.div_def]
  generalize (len : Rat)⁻¹ = w at hi
  generalize (len : Rat) = l at hi
  have : l * v * w = v * (l * w) := by grind
  rw [this, hi]; grind

/-- 違う値の隣り合う 2 点が同じ区間に入れば、どんな 1 つの値で説明しても差の 2 乗の半分は残る -/
theorem flatErr_jump {x : Nat → Rat} {m : Rat} {lo len j : Nat} (hj : j + 1 < len) :
    (x (lo + j) - x (lo + (j + 1))) ^ 2 / 2 ≤ flatErr x m lo len := by
  have h2 := add_le_sumTo (f := fun i => (x (lo + i) - m) ^ 2) (fun _ _ => sq_nonneg' _)
    (show j < j + 1 by omega) hj
  unfold flatErr
  refine Rat.le_trans ?_ h2
  show (x (lo + j) - x (lo + (j + 1))) ^ 2 / 2 ≤
    (x (lo + j) - m) ^ 2 + (x (lo + (j + 1)) - m) ^ 2
  generalize x (lo + j) = p
  generalize x (lo + (j + 1)) = q
  have := sq_nonneg' ((p - m) + (q - m))
  grind

/-- **定理 7.2(直接音 → 余韻の境目は 1 つに決まる)** 位相の揃い具合が、直接音の間は `d`、余韻だけになった `ks` から
`r < d` なら、2 つの区間の平均からの 2 乗誤差の和は:

* 本当の境目 `ks` でちょうど 0
* ほかのどこで分けても `(d - r)² / 2` 以上(だから正)

仮定: 揃い具合が 2 つの値だけを取ること。残響の無い音(`d = r`)では境目が無い。曲では、同じ高さや倍音の位置で
ほかの音が鳴ると、直接音の間も揃い具合が下がる -/
theorem theorem_7_2_coherence_step_unique (d r : Rat) (n ks : Nat) (hr : r < d)
    (h0 : 0 < ks) (hn : ks < n) :
    stepErr (coherenceStep d r ks) n ks = 0 ∧
    (∀ k : Nat, k ≤ n → k ≠ ks →
      (d - r) ^ 2 / 2 ≤ stepErr (coherenceStep d r ks) n k ∧
      0 < stepErr (coherenceStep d r ks) n k) := by
  constructor
  · have p1 : ∀ i, i < ks → coherenceStep d r ks (0 + i) = d := by
      intro i hi
      have : 0 + i < ks := by omega
      simp only [coherenceStep, this, ite_true]
    have p2 : ∀ i, i < n - ks → coherenceStep d r ks (ks + i) = r := by
      intro i _
      have : ¬ ks + i < ks := by omega
      simp only [coherenceStep, this, ite_false]
    unfold stepErr
    rw [segMean_const h0 p1, segMean_const (by omega) p2]
    have e1 : flatErr (coherenceStep d r ks) d 0 ks = 0 :=
      sumTo_eq_zero (fun i hi => by rw [p1 i hi]; grind)
    have e2 : flatErr (coherenceStep d r ks) r ks (n - ks) = 0 :=
      sumTo_eq_zero (fun i hi => by rw [p2 i hi]; grind)
    rw [e1, e2]; grind
  · intro k hk hne
    obtain ⟨j, rfl⟩ : ∃ j, ks = j + 1 := ⟨ks - 1, by omega⟩
    have hpos : 0 < (d - r) ^ 2 := sq_pos' (by grind)
    have v1 : coherenceStep d r (j + 1) j = d := by simp [coherenceStep]
    have v2 : coherenceStep d r (j + 1) (j + 1) = r := by simp [coherenceStep]
    have bound : (d - r) ^ 2 / 2 ≤ stepErr (coherenceStep d r (j + 1)) n k := by
      unfold stepErr
      have n1 := flatErr_nonneg (coherenceStep d r (j + 1))
        (segMean (coherenceStep d r (j + 1)) 0 k) 0 k
      have n2 := flatErr_nonneg (coherenceStep d r (j + 1))
        (segMean (coherenceStep d r (j + 1)) k (n - k)) k (n - k)
      rcases Nat.lt_or_gt_of_ne hne with h | h
      · have := flatErr_jump (x := coherenceStep d r (j + 1))
          (m := segMean (coherenceStep d r (j + 1)) k (n - k)) (lo := k) (len := n - k)
          (j := j - k) (by omega)
        rw [show k + (j - k) = j by omega, show k + (j - k + 1) = j + 1 by omega, v1, v2] at this
        grind
      · have := flatErr_jump (x := coherenceStep d r (j + 1))
          (m := segMean (coherenceStep d r (j + 1)) 0 k) (lo := 0) (len := k)
          (j := j) (by omega)
        rw [Nat.zero_add, Nat.zero_add, v1, v2] at this
        grind
    exact ⟨bound, by grind⟩

/-! ## 定理 7.3 -/

/-- 見積もった終わり `raw` を `[start + minDur, min (maxEnd, next)]` に収める -/
def clampOffset (start minDur maxEnd next raw : Rat) : Rat :=
  let hi := if maxEnd ≤ next then maxEnd else next
  let x := if raw ≤ hi then raw else hi
  if start + minDur ≤ x then x else start + minDur

/-- **定理 7.3(安全な収め方)** 最短の長さを取っても終わりの上限 `maxEnd` と同じ高さの次の音符の頭 `next` を超えないなら、
見積もり `raw` が何であっても(大きく外れていても):

* 音符は最短の長さ以上で、`start < e'`、`e' ≤ maxEnd`、`e' ≤ next`
* 次の音符と重なる時刻は無い
* すでに範囲の中にある見積もりは動かさない。もう一度収めても変わらない

仮定: `start + minDur ≤ maxEnd` と `start + minDur ≤ next`。間隔がこれより短い連打では最短の長さを取れないので、
実装では次の音符の頭で切る(定理 7.5 の `correctEnd`) -/
theorem theorem_7_3_safe_clamp (start minDur maxEnd next raw : Rat) (hd : 0 < minDur)
    (h1 : start + minDur ≤ maxEnd) (h2 : start + minDur ≤ next) :
    let e := clampOffset start minDur maxEnd next raw
    start < e ∧ start + minDur ≤ e ∧ e ≤ maxEnd ∧ e ≤ next ∧
    (∀ t : Rat, start ≤ t → t < e → ¬ next ≤ t) ∧
    (start + minDur ≤ raw → raw ≤ maxEnd → raw ≤ next → e = raw) ∧
    clampOffset start minDur maxEnd next e = e := by
  simp only [clampOffset]
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ <;> grind

/-! ## 定理 7.4 -/

/-- 「長い音と短い音」の組(違うトラックとみなす組)になるか -/
def longShortPair (short long a b : Rat) : Prop :=
  (long < a ∧ b < short) ∨ (long < b ∧ a < short)

/-- **定理 7.4(余韻を除けば、偽の「長短」の組は消える)** 本当の長さ `d i` がどれも `short` より短い、同じトラックの音符の列で:

* 余韻 `τ` が付いて `long` を超えて聞こえた音 `i` は、短く聞こえた音 `j` と、違うトラックの組になってしまう
* 見積もった長さ `e i` が、本当の長さより `ε` までしか長くなく、`d i + ε < long` なら、長いとみなされる音は 1 つも無く、
  偽の組は 1 つも残らない
* 本当に長い音(`long + ε < D`)と短い音(`d + ε < short`)の正しい組は、誤差 `ε` 以内なら残る

仮定: **同じトラックの音がどれも短い**こと。1 つのトラックが本当に長い音と短い音の両方を鳴らすなら、終わりを正しく測っても
組は間違う(`honest_mixed_track_still_pairs`)。ただし曲で測ると、残る間違いのほとんどはこれではなく、
長さの誤差が `ε` を超えた(長すぎる・短すぎる)音だった(調査文書 13.32 節) -/
theorem theorem_7_4_tail_removal (short long ε : Rat)
    (d e : Nat → Rat) (hd : ∀ i, d i < short) :
    (∀ i j, ∀ τ : Rat, long < d i + τ → longShortPair short long (d i + τ) (d j)) ∧
    ((∀ i, e i ≤ d i + ε) → (∀ i, d i + ε < long) →
      (∀ i, ¬ long < e i) ∧ (∀ i j, ¬ longShortPair short long (e i) (e j))) ∧
    (∀ D x y z : Rat, long + ε < D → D - ε ≤ x → y + ε < short → z ≤ y + ε →
      longShortPair short long x z) := by
  refine ⟨?_, ?_, ?_⟩
  · intro i j τ h
    exact Or.inl ⟨h, hd j⟩
  · intro he hl
    have h : ∀ i, ¬ long < e i := by
      intro i
      have := he i; have := hl i
      grind
    exact ⟨h, fun i j hp => hp.elim (fun q => h i q.1) (fun q => h j q.1)⟩
  · intro D x y z h1 h2 h3 h4
    left
    constructor <;> grind

/-- 1 つのトラックが本当に長い音と短い音を鳴らすなら、終わりを誤差 0 で測っても組になる -/
theorem honest_mixed_track_still_pairs {short long a b : Rat} (ha : long < a) (hb : b < short) :
    longShortPair short long a b := Or.inl ⟨ha, hb⟩

/-! ## 定理 7.5 -/

/-- 終わりを決め直す。`limit` は同じ高さの次の音符の頭と探す範囲の終わりの早い方、`raw` は見積もり。
最短の長さを取れないほど次の音符が近ければ、次の音符の頭で切る。`limit` が使えなければ元のまま -/
def correctEnd (minDur : Rat) (limit raw : NoteEvent → Rat) (n : NoteEvent) : NoteEvent :=
  { n with fin :=
      if n.start + minDur ≤ limit n then
        clampOffset n.start minDur (limit n) (limit n) (raw n)
      else if n.start < limit n then limit n
      else n.fin }

/-- 起こす経路の全体: 候補を選ぶ → 終わりを決め直す → トラックに分ける -/
def trackM (keep : NoteEvent → Bool) (minDur : Rat) (limit raw : NoteEvent → Rat) (K : Nat)
    (z : NoteEvent → Nat) (l : List NoteEvent) : List (List NoteEvent) :=
  toTracks K z ((l.filter keep).map (correctEnd minDur limit raw))

theorem correctEnd_valid {minDur : Rat} (hd : 0 < minDur) (limit raw : NoteEvent → Rat)
    {n : NoteEvent} (h : n.valid) : (correctEnd minDur limit raw n).valid := by
  refine ⟨?_, h.2⟩
  have h1 := h.1
  show n.start < if n.start + minDur ≤ limit n then _ else _
  split
  · next hl => exact (theorem_7_3_safe_clamp n.start minDur _ _ (raw n) hd hl hl).1
  · split
    · next h2 => exact h2
    · exact h1

/-- **定理 7.5(起こす経路の全体が壊さないもの)** 使える候補(始まりが終わりより前、音の高さが 127 以下)を渡せば、
選び方(`keep`)・終わりの見積もり(`raw`)・上限(`limit`)・分け方(`z`)が何であっても:

* 出てくるトラックはどれも空でない
* どの音符も、始まりが終わりより前で、音の高さが 127 以下
* 音符の総数は候補の数を超えない
* どの音符も、始まりと高さが候補のどれかと同じ(終わりだけが変わる)で、上限が始まりより後なら上限を超えない
  (同じ高さの次の音符と重ならない)

音符が**合っている**ことは何も言っていない -/
theorem theorem_7_5_track_m_sound (keep : NoteEvent → Bool) (minDur : Rat) (hd : 0 < minDur)
    (limit raw : NoteEvent → Rat) (K : Nat) (z : NoteEvent → Nat) (l : List NoteEvent)
    (hl : ∀ n ∈ l, n.valid) :
    (∀ t ∈ trackM keep minDur limit raw K z l, t ≠ []) ∧
    (∀ t ∈ trackM keep minDur limit raw K z l, ∀ n ∈ t, n.start < n.fin ∧ n.pitch ≤ 127) ∧
    ((trackM keep minDur limit raw K z l).map List.length).sum ≤ l.length ∧
    (∀ t ∈ trackM keep minDur limit raw K z l, ∀ n ∈ t, ∃ m ∈ l,
      n.start = m.start ∧ n.pitch = m.pitch ∧ (m.start < limit m → n.fin ≤ limit m)) := by
  -- トラックの音符は、選んだ候補の終わりを決め直したもの
  have origin : ∀ t ∈ trackM keep minDur limit raw K z l, ∀ n ∈ t,
      ∃ m ∈ l, correctEnd minDur limit raw m = n := by
    intro t ht n hn
    unfold trackM toTracks at ht
    obtain ⟨k, _, rfl⟩ := List.mem_map.mp (List.mem_filter.mp ht).1
    obtain ⟨m, hm, e⟩ := List.mem_map.mp (List.mem_filter.mp hn).1
    exact ⟨m, (List.mem_filter.mp hm).1, e⟩
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro t ht h
    unfold trackM toTracks at ht
    have := (List.mem_filter.mp ht).2
    rw [h] at this
    simp at this
  · intro t ht n hn
    obtain ⟨m, hm, rfl⟩ := origin t ht n hn
    exact correctEnd_valid hd limit raw (hl m hm)
  · have h1 := toTracks_total K z ((l.filter keep).map (correctEnd minDur limit raw))
    have h2 := List.length_filter_le keep l
    rw [List.length_map] at h1
    unfold trackM
    omega
  · intro t ht n hn
    obtain ⟨m, hm, rfl⟩ := origin t ht n hn
    refine ⟨m, hm, rfl, rfl, ?_⟩
    intro hlim
    show (if m.start + minDur ≤ limit m then _ else _) ≤ limit m
    split
    · next h => exact (theorem_7_3_safe_clamp m.start minDur _ _ (raw m) hd h h).2.2.1
    · exact Rat.le_refl

/-- 分けてから、トラックごとに終わりを決め直す順(`Ends::AfterSplit`) -/
def trackMAfter (keep : NoteEvent → Bool) (minDur : Rat) (limit raw : NoteEvent → Rat) (K : Nat)
    (z : NoteEvent → Nat) (l : List NoteEvent) : List (List NoteEvent) :=
  (toTracks K z (l.filter keep)).map (List.map (correctEnd minDur limit raw))

/-- **定理 7.5 の系** 終わりを分けた後で決め直しても、定理 7.5 の 4 つの性質はそのまま成り立つ。
トラックの数と、トラックごとの音符の数は、決め直す前と同じ(分け方は変わらない) -/
theorem track_m_after_split_sound (keep : NoteEvent → Bool) (minDur : Rat) (hd : 0 < minDur)
    (limit raw : NoteEvent → Rat) (K : Nat) (z : NoteEvent → Nat) (l : List NoteEvent)
    (hl : ∀ n ∈ l, n.valid) :
    (∀ t ∈ trackMAfter keep minDur limit raw K z l, t ≠ []) ∧
    (∀ t ∈ trackMAfter keep minDur limit raw K z l, ∀ n ∈ t, n.start < n.fin ∧ n.pitch ≤ 127) ∧
    ((trackMAfter keep minDur limit raw K z l).map List.length).sum ≤ l.length ∧
    (∀ t ∈ trackMAfter keep minDur limit raw K z l, ∀ n ∈ t, ∃ m ∈ l,
      n.start = m.start ∧ n.pitch = m.pitch ∧ (m.start < limit m → n.fin ≤ limit m)) ∧
    (trackMAfter keep minDur limit raw K z l).map List.length =
      (toTracks K z (l.filter keep)).map List.length := by
  have sizes : (trackMAfter keep minDur limit raw K z l).map List.length =
      (toTracks K z (l.filter keep)).map List.length := by
    unfold trackMAfter
    rw [List.map_map]
    exact List.map_congr_left (fun t _ => List.length_map _)
  have origin : ∀ t ∈ trackMAfter keep minDur limit raw K z l, ∀ n ∈ t,
      ∃ m ∈ l, correctEnd minDur limit raw m = n := by
    intro t ht n hn
    obtain ⟨u, hu, rfl⟩ := List.mem_map.mp ht
    obtain ⟨m, hm, e⟩ := List.mem_map.mp hn
    unfold toTracks at hu
    obtain ⟨k, _, rfl⟩ := List.mem_map.mp (List.mem_filter.mp hu).1
    exact ⟨m, (List.mem_filter.mp (List.mem_filter.mp hm).1).1, e⟩
  refine ⟨?_, ?_, ?_, ?_, sizes⟩
  · intro t ht h
    obtain ⟨u, hu, rfl⟩ := List.mem_map.mp ht
    unfold toTracks at hu
    have := (List.mem_filter.mp hu).2
    rw [List.map_eq_nil_iff.mp h] at this
    simp at this
  · intro t ht n hn
    obtain ⟨m, hm, rfl⟩ := origin t ht n hn
    exact correctEnd_valid hd limit raw (hl m hm)
  · rw [sizes]
    have h1 := toTracks_total K z (l.filter keep)
    have h2 := List.length_filter_le keep l
    omega
  · intro t ht n hn
    obtain ⟨m, hm, rfl⟩ := origin t ht n hn
    refine ⟨m, hm, rfl, rfl, ?_⟩
    intro hlim
    show (if m.start + minDur ≤ limit m then _ else _) ≤ limit m
    split
    · next h => exact (theorem_7_3_safe_clamp m.start minDur _ _ (raw m) hd h h).2.2.1
    · exact Rat.le_refl

/-! ## 定理 7.6 -/

/-- 倍音の無さ。いちばん強い立っている倍音 `s`(基音からの dB)が `lo` 以下なら 1、`hi` 以上なら 0、間は直線 -/
def purity (lo hi s : Rat) : Rat :=
  let g := (hi - s) / (hi - lo)
  if g ≤ 0 then 0 else if 1 ≤ g then 1 else g

/-- 純音の下支え: 倍音の間隔を見ない重みの対数オッズ `plain` が `full` より高い分だけ、倍音の無さ `g` を掛けて足す -/
def pureToneFloor (plain full g : Rat) : Rat :=
  full + g * (if 0 ≤ plain - full then plain - full else 0)

/-- 倍音の無い音(1 つの周波数 `f₀` だけにパワーがある)には、倍音の間隔の証拠がどこにも無い。
`f₀` が何であっても、0 でないずらし方の自己相関は全部 0 -/
theorem pure_tone_has_no_spacing (F f₀ : Nat) (e : Rat) {Δ : Nat} (hΔ : 0 < Δ) :
    acf F (fun f => if f = f₀ then e else 0) Δ = 0 := by
  unfold acf
  apply sumTo_eq_zero
  intro f _
  show (if f = f₀ then e else 0) * (if f + Δ = f₀ then e else 0) = 0
  split
  · have : ¬ f + Δ = f₀ := by omega
    simp [this]
  · grind

theorem purity_range {lo hi : Rat} (s : Rat) : 0 ≤ purity lo hi s ∧ purity lo hi s ≤ 1 := by
  unfold purity
  simp only
  split
  · constructor <;> grind
  · split <;> constructor <;> grind

theorem purity_pure {lo hi s : Rat} (h : lo < hi) (hs : s ≤ lo) : purity lo hi s = 1 := by
  have hd : 0 < hi - lo := by grind
  have h1 : 1 ≤ (hi - s) / (hi - lo) := by
    have hi1 := Rat.mul_inv_cancel (hi - lo) (by grind)
    have hw := Rat.le_of_lt (Rat.inv_pos.mpr hd)
    rw [Rat.div_def]
    generalize (hi - lo)⁻¹ = w at hi1 hw
    have := Rat.mul_nonneg (show 0 ≤ lo - s by grind) hw
    grind
  unfold purity
  simp only
  have h2 : ¬ (hi - s) / (hi - lo) ≤ 0 := by grind
  simp [h1, h2]

theorem purity_harmonic {lo hi s : Rat} (h : lo < hi) (hs : hi ≤ s) : purity lo hi s = 0 := by
  have hd : 0 < hi - lo := by grind
  have h0 : (hi - s) / (hi - lo) ≤ 0 := by
    have hw := Rat.le_of_lt (Rat.inv_pos.mpr hd)
    rw [Rat.div_def]
    generalize (hi - lo)⁻¹ = w at hw
    have := Rat.mul_nonneg (show 0 ≤ s - hi by grind) hw
    grind
  unfold purity
  simp only
  simp [h0]

/-- **定理 7.6(純音の下支え)** 倍音の間隔を見る重みの対数オッズ `full` と、見ない重みの `plain` を、それぞれの重みで決めた
しきい値 `θf`・`θp` からの余裕にして下支えする。いちばん強い立っている倍音が `s` の候補の余裕 `z`(0 以上なら残す)は:

* `full` の余裕より下がらず、2 つの余裕の大きい方を超えない。だから、`full` で残る候補は必ず残る
* 立っている倍音が `lo` 以下(純音)なら、`plain` で残る候補は必ず残る。`plain` の余裕の方が大きければ、ちょうどその値
  (倍音の間隔を見る前の判定へ戻る)
* 立っている倍音が `hi` 以上(倍音のある音)なら、`full` で残る候補だけが残る。`plain` が何であっても変わらない

しきい値は曲ごとに全部の候補から決まり(`select`)、2 つの重みで違ってよい。

言えないこと: 倍音の位置でほかの音が強く鳴っていれば純音とはみなされず、下支えも掛からない。
`plain` で残る純音の偽の候補も、同じように残る -/
theorem theorem_7_6_pure_tone_floor (plain full θp θf lo hi s : Rat) (h : lo < hi) :
    let z := pureToneFloor (plain - θp) (full - θf) (purity lo hi s)
    full - θf ≤ z ∧ (z ≤ plain - θp ∨ z ≤ full - θf) ∧ (θf ≤ full → 0 ≤ z) ∧
    (s ≤ lo → (θp ≤ plain → 0 ≤ z) ∧ (full - θf ≤ plain - θp → z = plain - θp)) ∧
    (hi ≤ s → (0 ≤ z ↔ θf ≤ full)) := by
  have hr := purity_range (lo := lo) (hi := hi) s
  have hp := purity_pure (s := s) h
  have hh := purity_harmonic (s := s) h
  generalize purity lo hi s = g at hr hp hh
  generalize ha : plain - θp = a
  generalize hb : full - θf = b
  simp only [pureToneFloor]
  have up : b ≤ b + g * (if 0 ≤ a - b then a - b else 0) := by
    split
    · next hd => have := Rat.mul_nonneg hr.1 hd; grind
    · grind
  refine ⟨up, ?_, ?_, ?_, ?_⟩
  · split
    · next hd =>
      left
      have := Rat.mul_nonneg (show 0 ≤ 1 - g by grind) hd
      grind
    · right; grind
  · intro hf
    exact Rat.le_trans (by grind) up
  · intro hs
    rw [hp hs]
    refine ⟨?_, ?_⟩
    · intro hθ; split <;> grind
    · intro hf; split <;> grind
  · intro hs
    rw [hh hs]
    split <;> grind

/-! ## 定理 7.7 -/

/-- 以前の決め方の終わり `plain` にする -/
def plainEnd (plain : NoteEvent → Rat) (n : NoteEvent) : NoteEvent := { n with fin := plain n }

/-- 分けた後で終わりを決め直すが、ベースのトラック(`bass`)だけは以前の決め方のまま(`Ends::AfterSplitKeepBass`) -/
def trackMKeepBass (keep : NoteEvent → Bool) (minDur : Rat) (limit raw plain : NoteEvent → Rat)
    (K : Nat) (z : NoteEvent → Nat) (bass : List NoteEvent → Bool) (l : List NoteEvent) :
    List (List NoteEvent) :=
  (toTracks K z (l.filter keep)).map (fun t =>
    if bass t then t.map (plainEnd plain) else t.map (correctEnd minDur limit raw))

/-- 全部のトラックが以前の決め方 -/
def trackPlain (keep : NoteEvent → Bool) (plain : NoteEvent → Rat) (K : Nat)
    (z : NoteEvent → Nat) (l : List NoteEvent) : List (List NoteEvent) :=
  (toTracks K z (l.filter keep)).map (List.map (plainEnd plain))

/-- **定理 7.7(ベースの終わりだけを保つ決め直し)** 使える候補を渡し、以前の決め方の終わり `plain` が始まりより後なら、
どのトラックをベースとみなしても(`bass`):

* どのトラックも空でなく、どの音符も始まりが終わりより前で、音の高さが 127 以下(有効な区間)
* 音符の総数は候補の数を超えず、トラックごとの音符の数は、終わりを決め直す前と同じ
* `i` 番目のトラックは、ベースなら**全部を以前の決め方で終えたときとまったく同じ**(始まり・高さ・長さの全部が保たれる)、
  ベースでなければ、全部を決め直したとき(`trackMAfter`)とまったく同じ
* ベースでないトラックの音符は、上限(同じ高さの次の音符の頭)が始まりより後なら、上限を超えない(重ならない)

ベースのトラックが次の音符と重ならないことは、以前の決め方の側の性質なので、ここでは言わない。
ベースの選び方が正しいことも言っていない。実装では、ベースの選択と、ベースのパートを組み立てる段も `plain` の長さで決めるので
(`SongNotes::low`)、ベースのパートは以前の決め方のときと同じになる -/
theorem theorem_7_7_keep_bass_sound (keep : NoteEvent → Bool) (minDur : Rat) (hd : 0 < minDur)
    (limit raw plain : NoteEvent → Rat) (K : Nat) (z : NoteEvent → Nat)
    (bass : List NoteEvent → Bool) (l : List NoteEvent) (hl : ∀ n ∈ l, n.valid)
    (hp : ∀ n ∈ l, n.start < plain n) :
    let T := trackMKeepBass keep minDur limit raw plain K z bass l
    (∀ t ∈ T, t ≠ []) ∧ (∀ t ∈ T, ∀ n ∈ t, n.start < n.fin ∧ n.pitch ≤ 127) ∧
    (T.map List.length).sum ≤ l.length ∧
    T.map List.length = (toTracks K z (l.filter keep)).map List.length ∧
    (∀ (i : Nat) (t : List NoteEvent), (toTracks K z (l.filter keep))[i]? = some t →
      (bass t = true → T[i]? = (trackPlain keep plain K z l)[i]?) ∧
      (bass t = false → T[i]? = (trackMAfter keep minDur limit raw K z l)[i]? ∧
        ∀ u : List NoteEvent, T[i]? = some u → ∀ n ∈ u, ∃ m ∈ l,
          n.start = m.start ∧ n.pitch = m.pitch ∧ (m.start < limit m → n.fin ≤ limit m))) := by
  have after := track_m_after_split_sound keep minDur hd limit raw K z l hl
  -- 分けた後のトラックの音符は候補のどれか
  have inside : ∀ t ∈ toTracks K z (l.filter keep), t ≠ [] ∧ ∀ n ∈ t, n ∈ l := by
    intro t ht
    unfold toTracks at ht
    obtain ⟨hm, hne⟩ := List.mem_filter.mp ht
    obtain ⟨k, _, rfl⟩ := List.mem_map.mp hm
    refine ⟨?_, fun n hn => (List.mem_filter.mp (List.mem_filter.mp hn).1).1⟩
    intro h
    rw [h] at hne
    simp at hne
  have sizes : (trackMKeepBass keep minDur limit raw plain K z bass l).map List.length =
      (toTracks K z (l.filter keep)).map List.length := by
    unfold trackMKeepBass
    rw [List.map_map]
    apply List.map_congr_left
    intro t _
    show (if bass t then _ else _ : List NoteEvent).length = t.length
    split <;> exact List.length_map _
  refine ⟨?_, ?_, ?_, sizes, ?_⟩
  · intro t ht h
    obtain ⟨u, hu, rfl⟩ := List.mem_map.mp ht
    apply (inside u hu).1
    split at h <;> exact List.map_eq_nil_iff.mp h
  · intro t ht n hn
    obtain ⟨u, hu, rfl⟩ := List.mem_map.mp ht
    split at hn
    · obtain ⟨m, hm, rfl⟩ := List.mem_map.mp hn
      have h := (inside u hu).2 m hm
      exact ⟨hp m h, (hl m h).2⟩
    · obtain ⟨m, hm, rfl⟩ := List.mem_map.mp hn
      exact correctEnd_valid hd limit raw (hl m ((inside u hu).2 m hm))
  · have := after.2.2.1
    rw [after.2.2.2.2] at this
    rw [sizes]
    exact this
  · intro i t ht
    refine ⟨?_, ?_⟩
    · intro hb
      unfold trackMKeepBass trackPlain
      rw [List.getElem?_map, List.getElem?_map, ht]
      simp [hb]
    · intro hb
      have e : (trackMKeepBass keep minDur limit raw plain K z bass l)[i]? =
          (trackMAfter keep minDur limit raw K z l)[i]? := by
        unfold trackMKeepBass trackMAfter
        rw [List.getElem?_map, List.getElem?_map, ht]
        simp [hb]
      refine ⟨e, ?_⟩
      intro u hu n hn
      rw [e] at hu
      exact after.2.2.2.1 u (List.mem_of_getElem? hu) n hn

end GlauxTheory
