/-!
# 拍と小節で折り畳むテンソルの 5 定理

曲全体の音(ミックス)を「小節 `m` × 小節の中の位置 `φ` × 周波数 `f`」に折り畳んで調べる方法の、
代数としての正しさを確かめる。`crates/glaux-engine/src/tensor_fold.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* ここで示すのは**仮定した模型の中での**厳密な性質。実際の音では仮定(ゲインが帯域によらない、
  音が小節ごとに同じ、パワーが足し算になる、など)が近似でしか成り立たない。各定理の説明に、置いた仮定を書く。
-/

namespace GlauxTheory

/-! ## 準備: 有限和 -/

/-- `Σ_{i < n} f i` -/
def sumTo (n : Nat) (f : Nat → Rat) : Rat :=
  match n with
  | 0 => 0
  | n + 1 => sumTo n f + f n

theorem sumTo_congr {n : Nat} {f g : Nat → Rat} (h : ∀ i, i < n → f i = g i) :
    sumTo n f = sumTo n g := by
  induction n with
  | zero => rfl
  | succ n ih =>
    simp only [sumTo]
    rw [ih (fun i hi => h i (Nat.lt_succ_of_lt hi)), h n (Nat.lt_succ_self n)]

/-- 和を途中で 2 つに分ける -/
theorem sumTo_add (a b : Nat) (f : Nat → Rat) :
    sumTo (a + b) f = sumTo a f + sumTo b (fun i => f (a + i)) := by
  induction b with
  | zero => simp only [Nat.add_zero, sumTo]; grind
  | succ b ih =>
    rw [← Nat.add_assoc]
    simp only [sumTo]
    rw [ih]
    grind

theorem sumTo_nonneg {n : Nat} {f : Nat → Rat} (h : ∀ i, i < n → 0 ≤ f i) : 0 ≤ sumTo n f := by
  induction n with
  | zero => exact Rat.le_refl
  | succ n ih =>
    have h1 := ih (fun i hi => h i (Nat.lt_succ_of_lt hi))
    have h2 := h n (Nat.lt_succ_self n)
    simp only [sumTo]
    grind

/-! ## 定理 1.1 拍の位相の格子への折り畳み -/

/-- 時刻の番号 `t` を (小節 `t / P`, 小節の中の位置 `t % P`) に折り畳む -/
def fold (P : Nat) (hP : 0 < P) (t : Nat) : Nat × Fin P :=
  (t / P, ⟨t % P, Nat.mod_lt t hP⟩)

/-- (小節 `m`, 小節の中の位置 `φ`) を時刻の番号 `m * P + φ` に戻す -/
def unfold (P : Nat) (x : Nat × Fin P) : Nat :=
  x.1 * P + x.2.val

theorem unfold_fold (P : Nat) (hP : 0 < P) (t : Nat) : unfold P (fold P hP t) = t := by
  simp only [fold, unfold]
  rw [Nat.mul_comm]
  exact Nat.div_add_mod t P

theorem fold_unfold (P : Nat) (hP : 0 < P) (x : Nat × Fin P) : fold P hP (unfold P x) = x := by
  obtain ⟨m, φ, hφ⟩ := x
  simp only [fold, unfold]
  have h1 : (m * P + φ) / P = m := by
    rw [Nat.mul_comm, Nat.mul_add_div hP, Nat.div_eq_of_lt hφ, Nat.add_zero]
  have h2 : (m * P + φ) % P = φ := by
    rw [Nat.mul_comm, Nat.mul_add_mod, Nat.mod_eq_of_lt hφ]
  simp only [h1, h2]

/-- 折り畳んだテンソルのセル -/
def foldSignal (P : Nat) (x : Nat → Rat) (m φ : Nat) : Rat := x (m * P + φ)

theorem fold_energy (P M : Nat) (x : Nat → Rat) :
    sumTo M (fun m => sumTo P (fun φ => foldSignal P x m φ ^ 2)) =
      sumTo (M * P) (fun t => x t ^ 2) := by
  induction M with
  | zero => rw [Nat.zero_mul]; rfl
  | succ M ih =>
    rw [Nat.succ_mul, sumTo_add (M * P) P, ← ih]
    rfl

/-- **定理 1.1** 折り畳みは全単射(往復で元に戻る)で、エネルギーの総和を変えない -/
theorem theorem_1_1_fold_bijective_energy (P : Nat) (hP : 0 < P) :
    (∀ t, unfold P (fold P hP t) = t) ∧
    (∀ x, fold P hP (unfold P x) = x) ∧
    (∀ (M : Nat) (x : Nat → Rat),
      sumTo M (fun m => sumTo P (fun φ => foldSignal P x m φ ^ 2)) =
        sumTo (M * P) (fun t => x t ^ 2)) :=
  ⟨unfold_fold P hP, fold_unfold P hP, fun M x => fold_energy P M x⟩

/-! ## 定理 1.5 小節をまたいだ中央値(1.2 で使うので先に示す) -/

/-- 昇順に並べる -/
def sortAsc (l : List Rat) : List Rat := l.mergeSort (fun a b => decide (a ≤ b))

/-- 中央値 `sorted[M / 2]`(個数が偶数なら上側。空なら 0) -/
def median (l : List Rat) : Rat := (sortAsc l).getD (l.length / 2) 0

theorem sortAsc_perm (l : List Rat) : (sortAsc l).Perm l := List.mergeSort_perm l _

theorem sortAsc_sorted (l : List Rat) : (sortAsc l).Pairwise (· ≤ ·) := by
  have h := List.pairwise_mergeSort (le := fun a b : Rat => decide (a ≤ b))
    (fun a b c hab hbc => by
      simp only [decide_eq_true_eq] at *
      exact Rat.le_trans hab hbc)
    (fun a b => by
      simp only [Bool.or_eq_true, decide_eq_true_eq]
      exact Rat.le_total) l
  exact h.imp (fun h => by simpa using h)

/-- 昇順の列で `v` が過半数なら、中央の位置の値は `v` -/
theorem sorted_middle_eq (s : List Rat) (hs : s.Pairwise (· ≤ ·)) (v : Rat)
    (hv : s.length < 2 * s.count v) (hk : s.length / 2 < s.length) :
    s[s.length / 2] = v := by
  have hidx := List.pairwise_iff_getElem.mp hs
  generalize hkdef : s.length / 2 = k at hk ⊢
  apply Classical.byContradiction
  intro hne
  rcases Rat.le_total (a := s[k]) (b := v) with hle | hle
  · -- 中央が v より小さい: 前半と中央に v は無い
    have h0 : (s.take (k + 1)).count v = 0 := by
      apply List.count_eq_zero.mpr
      intro hmem
      obtain ⟨i, hi, he⟩ := List.mem_iff_getElem.mp hmem
      rw [List.getElem_take] at he
      rw [List.length_take] at hi
      have hik : i ≤ k := by omega
      have : s[i]'(by omega) ≤ s[k] := by
        rcases Nat.lt_or_eq_of_le hik with h | h
        · exact hidx i k (by omega) hk h
        · subst h; exact Rat.le_refl
      rw [he] at this
      exact hne (Rat.le_antisymm hle this)
    have h1 : s.count v = (s.take (k + 1)).count v + (s.drop (k + 1)).count v := by
      rw [← List.count_append, List.take_append_drop]
    have h2 := List.count_le_length (a := v) (l := s.drop (k + 1))
    rw [List.length_drop] at h2
    omega
  · -- 中央が v より大きい: 中央から後ろに v は無い
    have h0 : (s.drop k).count v = 0 := by
      apply List.count_eq_zero.mpr
      intro hmem
      obtain ⟨i, hi, he⟩ := List.mem_iff_getElem.mp hmem
      rw [List.getElem_drop] at he
      rw [List.length_drop] at hi
      have : s[k] ≤ s[k + i]'(by omega) := by
        rcases Nat.eq_zero_or_pos i with h | h
        · subst h; exact Rat.le_refl
        · exact hidx k (k + i) hk (by omega) (by omega)
      rw [he] at this
      exact hne (Rat.le_antisymm this hle)
    have h1 : s.count v = (s.take k).count v + (s.drop k).count v := by
      rw [← List.count_append, List.take_append_drop]
    have h2 := List.count_le_length (a := v) (l := s.take k)
    rw [List.length_take] at h2
    omega

/-- **定理 1.5** 長さ `M ≥ 1` の列で `v` が過半数なら、残りがどんな値でも中央値はちょうど `v` -/
theorem theorem_1_5_median_majority (l : List Rat) (v : Rat) (hM : 1 ≤ l.length)
    (hv : l.length < 2 * l.count v) : median l = v := by
  have hp := sortAsc_perm l
  have hlen : (sortAsc l).length = l.length := hp.length_eq
  have hk : (sortAsc l).length / 2 < (sortAsc l).length := by omega
  have h := sorted_middle_eq (sortAsc l) (sortAsc_sorted l) v
    (by rw [hlen, hp.count_eq]; exact hv) hk
  unfold median
  rw [← hlen, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hk]
  exact h

/-- すべて同じ値の列の中央値は、その値 -/
theorem median_const (l : List Rat) (c : Rat) (hne : l ≠ []) (h : ∀ x ∈ l, x = c) :
    median l = c := by
  have hpos : 1 ≤ l.length := List.length_pos_iff.mpr hne
  have hcount : l.count c = l.length := List.count_eq_length.mpr (fun x hx => (h x hx).symm)
  exact theorem_1_5_median_majority l c hpos (by omega)

/-! ## 定理 1.2 拍の位相に張り付いた共通の変調 -/

/-- 観測の模型: 伸ばしている音 `S f` に、位置だけで決まるゲイン `g φ` が掛かる -/
def pumped (g : Nat → Rat) (S : Nat → Rat) (_m φ f : Nat) : Rat := g φ * S f

/-- 観測だけから推定するゲイン: 基準の位置 `φ₀` との比の、小節と帯域(`cells`)をまたいだ中央値 -/
def estGain (X : Nat → Nat → Nat → Rat) (cells : List (Nat × Nat)) (φ₀ φ : Nat) : Rat :=
  median (cells.map (fun c => X c.1 φ c.2 / X c.1 φ₀ c.2))

/-- 逆サイドチェイン補正: 観測を推定したゲインで割る -/
def depump (X : Nat → Nat → Nat → Rat) (cells : List (Nat × Nat)) (φ₀ m φ f : Nat) : Rat :=
  X m φ f / estGain X cells φ₀ φ

/-- 推定したゲインは、本当のゲインを基準の位置で割った値にちょうど等しい -/
theorem estGain_eq (g S : Nat → Rat) (hS : ∀ f, 0 < S f) (cells : List (Nat × Nat))
    (hc : cells ≠ []) (φ₀ φ : Nat) :
    estGain (pumped g S) cells φ₀ φ = g φ / g φ₀ := by
  unfold estGain
  apply median_const
  · simpa using hc
  · intro x hx
    obtain ⟨c, _, rfl⟩ := List.mem_map.mp hx
    have h1 : S c.2 ≠ 0 := by have := hS c.2; grind
    simp only [pumped, Rat.div_def, Rat.inv_mul_rev]
    have h2 : S c.2 * (S c.2)⁻¹ = 1 := Rat.mul_inv_cancel _ h1
    grind

/-- **定理 1.2** 観測だけから推定したゲインで割ると、元の音が(基準の位置のゲイン倍で)厳密に戻り、
位置の方向の変動が消える(= サイドチェインによる偽の弾き直しが無くなる)。

仮定: ゲインは正で、小節と帯域によらない。元の音は位置によらず一定。ゲイン全体の定数倍 `g φ₀` は決まらない -/
theorem theorem_1_2_depump_exact (g S : Nat → Rat) (hg : ∀ φ, 0 < g φ) (hS : ∀ f, 0 < S f)
    (cells : List (Nat × Nat)) (hc : cells ≠ []) (φ₀ : Nat) :
    (∀ φ, estGain (pumped g S) cells φ₀ φ = g φ / g φ₀) ∧
    (∀ m φ f, depump (pumped g S) cells φ₀ m φ f = g φ₀ * S f) ∧
    (∀ m φ₁ φ₂ f, depump (pumped g S) cells φ₀ m φ₁ f =
      depump (pumped g S) cells φ₀ m φ₂ f) := by
  have key : ∀ m φ f, depump (pumped g S) cells φ₀ m φ f = g φ₀ * S f := by
    intro m φ f
    unfold depump
    rw [estGain_eq g S hS cells hc]
    have h1 : g φ ≠ 0 := by have := hg φ; grind
    have h2 : g φ * (g φ)⁻¹ = 1 := Rat.mul_inv_cancel _ h1
    simp only [pumped, Rat.div_def, Rat.inv_mul_rev, Rat.inv_inv]
    grind
  exact ⟨estGain_eq g S hS cells hc φ₀, key, fun m φ₁ φ₂ f => by rw [key, key]⟩

/-! ## 定理 1.3 セクションの間の差分 -/

/-- 鳴っているトラックの集合 `A` の和(トラックは `n` 本、セルは `c`) -/
def mix (n : Nat) (T : Nat → Nat → Rat) (A : Nat → Bool) (c : Nat) : Rat :=
  sumTo n (fun i => if A i then T i c else 0)

/-- 集合 `A` に `j` を加える -/
def insertTrack (A : Nat → Bool) (j : Nat) (i : Nat) : Bool := i == j || A i

theorem mix_insert (n : Nat) (T : Nat → Nat → Rat) (A : Nat → Bool) (j : Nat)
    (hj : A j = false) (c : Nat) :
    mix n T (insertTrack A j) c = mix n T A c + (if j < n then T j c else 0) := by
  induction n with
  | zero => simp only [mix, sumTo, Nat.not_lt_zero, ite_false]; grind
  | succ n ih =>
    simp only [mix, sumTo] at ih ⊢
    rw [ih]
    by_cases h : n = j
    · subst h
      simp only [insertTrack, hj, beq_self_eq_true, Bool.true_or, ite_true, Nat.lt_irrefl,
        ite_false, Nat.lt_succ_self, Bool.false_eq_true]
    · have h1 : (n == j) = false := by simpa using h
      simp only [insertTrack, h1, Bool.false_or]
      by_cases h2 : j < n
      · simp only [h2, Nat.lt_succ_of_lt h2, ite_true]; grind
      · have h3 : ¬ j < n + 1 := by omega
        simp only [h2, h3, ite_false]; grind

/-- **定理 1.3** `A` に無いトラック `j` を加えたセクションとの差は、`A` の本数と重なりによらず `T j` にちょうど等しい。
パワーが負でなければ、和は減らず、`j` が鳴っているセルでは必ず増える。

仮定: 観測は各トラックの和(複素振幅では厳密。パワーでは、位相が無関係なときの平均として成り立つ)で、
同じトラックは 2 つのセクションで同じ音を鳴らす -/
theorem theorem_1_3_section_difference (n : Nat) (T : Nat → Nat → Rat) (A : Nat → Bool)
    (j : Nat) (hj : A j = false) (hn : j < n) (c : Nat) :
    mix n T (insertTrack A j) c - mix n T A c = T j c ∧
    (0 ≤ T j c → mix n T A c ≤ mix n T (insertTrack A j) c) ∧
    (0 < T j c → mix n T A c < mix n T (insertTrack A j) c) := by
  have h := mix_insert n T A j hj c
  rw [ite_eq_left hn] at h
  rw [h]
  refine ⟨by grind, fun _ => by grind, fun _ => by grind⟩

/-! ## 定理 1.4 ステレオの位置 -/

/-- 有理数の複素数(STFT のセル) -/
structure Cx where
  re : Rat
  im : Rat

namespace Cx

/-- 複素数の積 -/
def mul (a b : Cx) : Cx := ⟨a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re⟩

/-- 実数倍(パン) -/
def scale (p : Rat) (a : Cx) : Cx := ⟨p * a.re, p * a.im⟩

/-- 絶対値の 2 乗(パワー) -/
def normSq (a : Cx) : Rat := a.re ^ 2 + a.im ^ 2

/-- 0 でない -/
def NonZero (a : Cx) : Prop := a.re ≠ 0 ∨ a.im ≠ 0

theorem normSq_mul (a b : Cx) : normSq (mul a b) = normSq a * normSq b := by
  simp only [normSq, mul]; grind

theorem normSq_scale (p : Rat) (a : Cx) : normSq (scale p a) = p ^ 2 * normSq a := by
  simp only [normSq, scale]; grind

end Cx

theorem sq_nonneg (x : Rat) : 0 ≤ x ^ 2 := by
  have h : x ^ 2 = x * x := by grind
  rw [h]
  rcases Rat.le_total (a := 0) (b := x) with hx | hx
  · exact Rat.mul_nonneg hx hx
  · have := Rat.mul_nonneg (a := -x) (b := -x) (by grind) (by grind)
    grind

theorem sq_pos {x : Rat} (hx : x ≠ 0) : 0 < x ^ 2 := by
  have h1 := sq_nonneg x
  have h2 : x ^ 2 ≠ 0 := by
    intro h
    have : x * x = 0 := by grind
    rcases Rat.mul_eq_zero.mp this with h | h <;> exact hx h
  grind

theorem Cx.normSq_pos {a : Cx} (h : a.NonZero) : 0 < a.normSq := by
  have h1 := sq_nonneg a.re
  have h2 := sq_nonneg a.im
  simp only [Cx.normSq]
  rcases h with h | h <;> have h3 := sq_pos h <;> grind

/-- 左右のパワー `l`・`r` からの定位の指標 -/
def panIndex (l r : Rat) : Rat := (l - r) / (l + r)

theorem panIndex_scale (a b k : Rat) (hk : k ≠ 0) :
    panIndex (a * k) (b * k) = panIndex a b := by
  have h1 : a * k - b * k = (a - b) * k := by grind
  have h2 : a * k + b * k = (a + b) * k := by grind
  have h3 : k * k⁻¹ = 1 := Rat.mul_inv_cancel _ hk
  simp only [panIndex]
  rw [h1, h2, Rat.div_def, Rat.div_def, Rat.inv_mul_rev]
  grind

/-- **定理 1.4** 単一の音源 `s t f` に、0 でない時変フィルタ `H t f`(ワブルなど)とパン `(pL, pR)` が掛かった
左右の STFT の定位の指標は、どの時刻・周波数でも `H` と `s` によらず、パンだけで決まる。
あわせて、Mid / Side から左右が厳密に戻り、エネルギーが保たれる。

仮定: そのセルで鳴っている音源は 1 つで、左右の違いは実数のゲインだけ(左右で位相が違う広げ方は含まない)。
`s ≠ 0` は、無音のセルで指標が決まらないために要る。`pL² + pR² > 0` は指標が意味を持つ(0 で割らない)ための条件 -/
theorem theorem_1_4_pan_invariant_mid_side (pL pR : Rat) (hp : 0 < pL ^ 2 + pR ^ 2)
    (H s : Nat → Nat → Cx) :
    (∀ t f, (H t f).NonZero → (s t f).NonZero →
      let L := Cx.scale pL (Cx.mul (H t f) (s t f))
      let R := Cx.scale pR (Cx.mul (H t f) (s t f))
      0 < L.normSq + R.normSq ∧
      panIndex L.normSq R.normSq = panIndex (pL ^ 2) (pR ^ 2)) ∧
    (∀ L R : Rat,
      (L + R) / 2 + (L - R) / 2 = L ∧
      (L + R) / 2 - (L - R) / 2 = R ∧
      ((L + R) / 2) ^ 2 + ((L - R) / 2) ^ 2 = (L ^ 2 + R ^ 2) / 2) := by
  refine ⟨?_, fun L R => ⟨by grind, by grind, by grind⟩⟩
  intro t f hH hs
  simp only [Cx.normSq_scale, Cx.normSq_mul]
  have hk : 0 < (H t f).normSq * (s t f).normSq :=
    Rat.mul_pos (Cx.normSq_pos hH) (Cx.normSq_pos hs)
  refine ⟨?_, panIndex_scale _ _ _ (by grind)⟩
  have := Rat.mul_pos hp hk
  grind

end GlauxTheory
