import GlauxTheory.TrackPartition

/-!
# フィルタが激しく動く音の、高さを求める 5 定理

ウォブルのようにフィルタと音量が激しく動く音から、フィルタの形を知らずに音の高さを取り出す方法の、代数としての正しさを確かめる。
`crates/glaux-engine/src/homomorphic_pitch.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* 対数は無理数になるので、対数そのものは計算しない。「対数を取ると掛け算が足し算になる」ことだけを使い、対数を取った後の値
  `logH + logS` を観測として始める。実際の処理は `log(P + ε)` で、`ε` の近くと、いくつもの音が重なる所では足し算にならない。
* スペクトルは**線形の周波数の格子**(刻みは一定の Hz)の番号 → 大きさの関数。
-/

namespace GlauxTheory

/-! ## 定理 5.1 -/

/-- 滑らかな成分を引く: 中心 `f + W` の値 − 前後 `W` 個ずつの移動平均 -/
def lifter (W : Nat) (x : Nat → Rat) (f : Nat) : Rat :=
  x (f + W) - sumTo (2 * W + 1) (fun j => x (f + j)) / ((2 * W + 1 : Nat) : Rat)

/-- 2 階の差分 -/
def secondDiff (x : Nat → Rat) (f : Nat) : Rat := x (f + 2) - 2 * x (f + 1) + x f

/-- 帯域全体の平均を引く -/
def removeMean (F : Nat) (x : Nat → Rat) (f : Nat) : Rat := x f - sumTo F x / (F : Rat)

theorem natCast_pos_rat {n : Nat} (h : 0 < n) : (0 : Rat) < (n : Rat) := by
  have : ((0 : Nat) : Rat) < (n : Rat) := Rat.natCast_lt_natCast.mpr h
  simpa using this

theorem sumTo_smul (n : Nat) (c : Rat) (x : Nat → Rat) :
    sumTo n (fun i => c * x i) = c * sumTo n x := by
  induction n with
  | zero => simp only [sumTo]; grind
  | succ n ih => simp only [sumTo, ih]; grind

theorem sumTo_const (n : Nat) (c : Rat) : sumTo n (fun _ => c) = n * c := by
  induction n with
  | zero => simp only [sumTo]; grind
  | succ n ih =>
    have : ((n + 1 : Nat) : Rat) = (n : Rat) + 1 := Rat.natCast_add _ _
    simp only [sumTo, ih, this]; grind

/-- `2·(0 + 1 + … + (n−1)) = n(n−1)` -/
theorem sumTo_id (n : Nat) : 2 * sumTo n (fun j => (j : Rat)) = n * (n - 1) := by
  induction n with
  | zero => simp only [sumTo]; grind
  | succ n ih =>
    have : ((n + 1 : Nat) : Rat) = (n : Rat) + 1 := Rat.natCast_add _ _
    simp only [sumTo, this]; grind

theorem lifter_add (W : Nat) (x y : Nat → Rat) (f : Nat) :
    lifter W (fun k => x k + y k) f = lifter W x f + lifter W y f := by
  simp only [lifter, sumTo_add_fun, Rat.div_def]; grind

theorem lifter_smul (W : Nat) (c : Rat) (x : Nat → Rat) (f : Nat) :
    lifter W (fun k => c * x k) f = c * lifter W x f := by
  simp only [lifter, sumTo_smul, Rat.div_def]; grind

/-- 1 次式は、移動平均が中心の値と同じなので消える -/
theorem lifter_affine (W : Nat) (a b : Rat) (f : Nat) : lifter W (fun k => a + b * k) f = 0 := by
  have hs : sumTo (2 * W + 1) (fun j => a + b * ((f + j : Nat) : Rat)) =
      ((2 * W + 1 : Nat) : Rat) * (a + b * ((f + W : Nat) : Rat)) := by
    have h1 : sumTo (2 * W + 1) (fun j => a + b * ((f + j : Nat) : Rat)) =
        sumTo (2 * W + 1) (fun j => (a + b * (f : Rat)) + b * (j : Rat)) := by
      apply sumTo_congr
      intro j _
      have : ((f + j : Nat) : Rat) = (f : Rat) + (j : Rat) := Rat.natCast_add _ _
      rw [this]; grind
    rw [h1, sumTo_add_fun, sumTo_const, sumTo_smul]
    have h2 := sumTo_id (2 * W + 1)
    have c1 : ((2 * W + 1 : Nat) : Rat) = 2 * (W : Rat) + 1 := by
      rw [Rat.natCast_add, Rat.natCast_mul]; rfl
    have c2 : ((f + W : Nat) : Rat) = (f : Rat) + (W : Rat) := Rat.natCast_add _ _
    rw [c1] at h2 ⊢
    rw [c2]
    have h3 : sumTo (2 * W + 1) (fun j => (j : Rat)) = (2 * (W : Rat) + 1) * W := by grind
    rw [h3]; grind
  have hn : (0 : Rat) < ((2 * W + 1 : Nat) : Rat) := natCast_pos_rat (by omega)
  have hi := Rat.mul_inv_cancel _ (show ((2 * W + 1 : Nat) : Rat) ≠ 0 by grind)
  simp only [lifter]
  rw [hs, Rat.div_def]
  generalize ((2 * W + 1 : Nat) : Rat) = n at hi
  grind

theorem sumTo_abs_le {n : Nat} {x : Nat → Rat} {δ : Rat} (h : ∀ j, j < n → -δ ≤ x j ∧ x j ≤ δ) :
    -(n * δ) ≤ sumTo n x ∧ sumTo n x ≤ n * δ := by
  rw [← sumTo_const]
  refine ⟨?_, sumTo_mono (fun j hj => (h j hj).2)⟩
  have h1 : sumTo n (fun _ => -δ) ≤ sumTo n x := sumTo_mono (fun j hj => (h j hj).1)
  rw [sumTo_const] at h1 ⊢
  grind

/-- **定理 5.1** 対数を取ったスペクトルの観測 `logH(t, f) + logS(f)` で、フィルタ `logH(t, ·)` が時刻ごとに**どんな**
1 次式 `α t + β t · f`(音量と傾き)であっても、滑らかな成分を引いた残りは `logS` だけの残りと厳密に同じ
(移動平均・2 階の差分のどちらでも)。

* 引く操作は線形(和と定数倍を保つ)
* 平均を引く操作は冪等で、時刻ごとの音量 `α t` を完全に消す
* フィルタが窓の中で 1 次式から `δ` 以内しか外れなければ、残りのずれは `2δ` 以内(実際のフィルタは 1 次式ではないので、これが要る)

消えるのは**窓の幅より緩やかな**フィルタだけ。レゾナンスの鋭い山は `δ` が大きく、残る。また、倍音の並びそのものの緩やかな傾きも
一緒に消える(音色の手がかりは失われる) -/
theorem theorem_5_1_homomorphic_filter_invariance (W : Nat) :
    (∀ (α β : Nat → Rat) (logS : Nat → Rat) (t f : Nat),
      lifter W (fun k => (α t + β t * k) + logS k) f = lifter W logS f ∧
      secondDiff (fun k => (α t + β t * k) + logS k) f = secondDiff logS f) ∧
    (∀ (x y : Nat → Rat) (c : Rat) (f : Nat),
      lifter W (fun k => x k + y k) f = lifter W x f + lifter W y f ∧
      lifter W (fun k => c * x k) f = c * lifter W x f) ∧
    (∀ (F : Nat), 0 < F → ∀ (α : Nat → Rat) (logS : Nat → Rat) (t f : Nat),
      removeMean F (fun k => α t + logS k) f = removeMean F logS f ∧
      removeMean F (removeMean F logS) f = removeMean F logS f) ∧
    (∀ (logH logS : Nat → Rat) (a b δ : Rat) (f : Nat),
      (∀ j, j < 2 * W + 1 →
        -δ ≤ logH (f + j) - (a + b * ((f + j : Nat) : Rat)) ∧
        logH (f + j) - (a + b * ((f + j : Nat) : Rat)) ≤ δ) →
      -(2 * δ) ≤ lifter W (fun k => logH k + logS k) f - lifter W logS f ∧
      lifter W (fun k => logH k + logS k) f - lifter W logS f ≤ 2 * δ) := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro α β logS t f
    constructor
    · rw [lifter_add, lifter_affine]; grind
    · have c1 : ((f + 1 : Nat) : Rat) = (f : Rat) + 1 := Rat.natCast_add _ _
      have c2 : ((f + 2 : Nat) : Rat) = (f : Rat) + 2 := Rat.natCast_add _ _
      simp only [secondDiff, c1, c2]; grind
  · intro x y c f
    exact ⟨lifter_add W x y f, lifter_smul W c x f⟩
  · intro F hF α logS t f
    have hn := natCast_pos_rat hF
    have hi := Rat.mul_inv_cancel _ (show (F : Rat) ≠ 0 by grind)
    constructor
    · simp only [removeMean, sumTo_add_fun, sumTo_const, Rat.div_def]
      generalize (F : Rat) = n at hi
      grind
    · have h0 : sumTo F (removeMean F logS) = 0 := by
        have : sumTo F (removeMean F logS) =
            sumTo F (fun k => logS k + -(sumTo F logS / (F : Rat))) :=
          sumTo_congr (fun k _ => by simp only [removeMean]; grind)
        rw [this, sumTo_add_fun, sumTo_const, Rat.div_def]
        generalize (F : Rat) = n at hi
        grind
      have : removeMean F (removeMean F logS) f =
          removeMean F logS f - sumTo F (removeMean F logS) / (F : Rat) := rfl
      rw [this, h0, Rat.div_def]; grind
  · intro logH logS a b δ f h
    have hsplit : lifter W logH f = lifter W (fun k => logH k - (a + b * (k : Rat))) f := by
      have h1 := lifter_add W (fun k => logH k - (a + b * (k : Rat))) (fun k => a + b * (k : Rat)) f
      have h2 : (fun k => logH k - (a + b * (k : Rat)) + (a + b * (k : Rat))) = logH := by
        funext k; grind
      rw [h2, lifter_affine] at h1
      rw [h1]; grind
    rw [lifter_add, hsplit]
    have hmid := h W (by omega)
    have hsum := sumTo_abs_le (n := 2 * W + 1)
      (x := fun j => logH (f + j) - (a + b * ((f + j : Nat) : Rat))) (δ := δ) h
    have hn : (0 : Rat) < ((2 * W + 1 : Nat) : Rat) := natCast_pos_rat (by omega)
    have hinv := Rat.inv_pos.mpr hn
    have hi := Rat.mul_inv_cancel _ (show ((2 * W + 1 : Nat) : Rat) ≠ 0 by grind)
    simp only [lifter, Rat.div_def]
    generalize sumTo (2 * W + 1) (fun j => logH (f + j) - (a + b * ((f + j : Nat) : Rat))) = s at hsum
    generalize ((2 * W + 1 : Nat) : Rat) = n at hsum hi hinv hn
    generalize n⁻¹ = m at hi hinv
    have u1 := Rat.mul_nonneg (show 0 ≤ n * δ - s by grind) (Rat.le_of_lt hinv)
    have u2 := Rat.mul_nonneg (show 0 ≤ s + n * δ by grind) (Rat.le_of_lt hinv)
    have e1 : (n * δ - s) * m = δ - s * m := by grind
    have e2 : (s + n * δ) * m = s * m + δ := by grind
    grind

/-! ## 定理 5.2 -/

/-- 線形の周波数の自己相関 `Σ_f P(f) P(f + Δ)` -/
def acf (F : Nat) (P : Nat → Rat) (Δ : Nat) : Rat := sumTo F (fun f => P f * P (f + Δ))

/-- 基音 `f₀` の倍音のうち、通過帯域に残った第 `h₀`〜`h₀+K` 倍音だけのスペクトル。ほかは厳密に 0 -/
def bandpassed (f₀ h₀ K : Nat) (e : Nat → Rat) (f : Nat) : Rat :=
  if f % f₀ = 0 ∧ h₀ ≤ f / f₀ ∧ f / f₀ ≤ h₀ + K then e (f / f₀) else 0

theorem bandpassed_at {f₀ : Nat} (h : 0 < f₀) (h₀ K : Nat) (e : Nat → Rat) {m : Nat}
    (h1 : h₀ ≤ m) (h2 : m ≤ h₀ + K) : bandpassed f₀ h₀ K e (m * f₀) = e m := by
  simp only [bandpassed, Nat.mul_mod_left, Nat.mul_div_cancel m h]
  exact ite_eq_left ⟨trivial, h1, h2⟩

theorem bandpassed_nonneg {f₀ h₀ K : Nat} {e : Nat → Rat} (he : ∀ m, h₀ ≤ m → m ≤ h₀ + K → 0 < e m)
    (f : Nat) : 0 ≤ bandpassed f₀ h₀ K e f := by
  unfold bandpassed
  split
  · next h => exact Rat.le_of_lt (he _ h.2.1 h.2.2)
  · exact Rat.le_refl

/-- 倍音の位置にしか成分が無いスペクトルでは、`f₀` の倍数でないずらし方で重なる所は 1 つも無い -/
theorem acf_zero_of_not_dvd {f₀ : Nat} (F : Nat) {P : Nat → Rat}
    (hP : ∀ f, f % f₀ ≠ 0 → P f = 0) {Δ : Nat} (hΔ : Δ % f₀ ≠ 0) : acf F P Δ = 0 := by
  unfold acf
  rw [← sumTo_zero F]
  apply sumTo_congr
  intro f _
  by_cases h : f % f₀ = 0
  · have : (f + Δ) % f₀ ≠ 0 := by
      rw [Nat.add_mod, h, Nat.zero_add, Nat.mod_mod]; exact hΔ
    rw [hP _ this]; grind
  · rw [hP _ h]; grind

/-- **定理 5.2** 基音と第 `h₀ − 1` 倍音までが**完全に 0** で、通過帯域の第 `h₀`〜`h₀+K` 倍音(`K ≥ 1`、2 本以上)だけが
正の大きさ `e` を持つとき、線形の周波数の自己相関は:

* 基音に当たるずらし方 `Δ = f₀` で厳密に正(下界は最初の 2 本の積 `e h₀ · e (h₀+1)`)
* `f₀` の倍数でないずらし方では厳密に 0。とくに `0 < Δ < f₀` では 0
* だから `f₀` は、自己相関が正になる**いちばん小さい**ずらし方。通過帯域がどこにあっても同じ

「いちばん大きい」とは言えない(大きさ 10・0.1・10 の 3 本なら `2f₀` の方が大きい)。また、`f₀` の代わりに `f₀/2` の
音の偶数倍音とも読めるので、`f₀` は「あり得る中でいちばん高い」基音 -/
theorem theorem_5_2_missing_fundamental_acf (F f₀ h₀ K : Nat) (e : Nat → Rat) (hf : 1 ≤ f₀)
    (hK : 1 ≤ K) (he : ∀ m, h₀ ≤ m → m ≤ h₀ + K → 0 < e m) (hF : h₀ * f₀ < F) :
    let P := bandpassed f₀ h₀ K e
    (∀ m, m < h₀ → P (m * f₀) = 0) ∧
    0 < e h₀ * e (h₀ + 1) ∧
    e h₀ * e (h₀ + 1) ≤ acf F P f₀ ∧
    0 < acf F P f₀ ∧
    (∀ Δ, Δ % f₀ ≠ 0 → acf F P Δ = 0) ∧
    (∀ Δ, 0 < Δ → Δ < f₀ → acf F P Δ = 0) ∧
    (∀ Δ, 0 < Δ → 0 < acf F P Δ → f₀ ≤ Δ) := by
  have hpos := Rat.mul_pos (he h₀ (Nat.le_refl _) (by omega)) (he (h₀ + 1) (by omega) (by omega))
  have hle : e h₀ * e (h₀ + 1) ≤ acf F (bandpassed f₀ h₀ K e) f₀ := by
    have h1 := le_sumTo (n := F)
      (f := fun f => bandpassed f₀ h₀ K e f * bandpassed f₀ h₀ K e (f + f₀))
      (fun f _ => Rat.mul_nonneg (bandpassed_nonneg he f) (bandpassed_nonneg he _)) hF
    have h2 : h₀ * f₀ + f₀ = (h₀ + 1) * f₀ := by rw [Nat.succ_mul]
    simp only [h2, bandpassed_at hf h₀ K e (Nat.le_refl h₀) (by omega),
      bandpassed_at hf h₀ K e (show h₀ ≤ h₀ + 1 by omega) (by omega)] at h1
    exact h1
  have hoff : ∀ f, f % f₀ ≠ 0 → bandpassed f₀ h₀ K e f = 0 := by
    intro f h
    exact ite_eq_right (fun c => h c.1)
  have hzero : ∀ Δ, Δ % f₀ ≠ 0 → acf F (bandpassed f₀ h₀ K e) Δ = 0 :=
    fun Δ h => acf_zero_of_not_dvd F hoff h
  have hsmall : ∀ Δ, 0 < Δ → Δ < f₀ → acf F (bandpassed f₀ h₀ K e) Δ = 0 := by
    intro Δ h1 h2
    exact hzero Δ (by rw [Nat.mod_eq_of_lt h2]; omega)
  refine ⟨?_, hpos, hle, by grind, hzero, hsmall, ?_⟩
  · intro m hm
    apply ite_eq_right
    intro c
    rw [Nat.mul_div_cancel m hf] at c
    omega
  · intro Δ h1 h2
    apply Classical.byContradiction
    intro h
    rw [hsmall Δ h1 (by omega)] at h2
    exact absurd h2 (by decide)

/-! ## 定理 5.3 -/

/-- 大きさで割った自己相関 -/
def nacf (F : Nat) (P : Nat → Rat) (Δ : Nat) : Rat := acf F P Δ / acf F P 0

theorem acf_scale (F : Nat) (a : Rat) (P : Nat → Rat) (Δ : Nat) :
    acf F (fun f => a * P f) Δ = a ^ 2 * acf F P Δ := by
  unfold acf
  rw [← sumTo_smul]
  apply sumTo_congr
  intro f _
  grind

/-- **定理 5.3** 時刻 `t` のスペクトルが `a(t)·P₀(f)`(`a(t) > 0` は LFO・トレモロ・サイドチェインの音量)のとき、
大きさで割った自己相関は、どの時刻でも、どのずらし方でも `P₀` のものと厳密に同じ。音の大きさの動きは高さの証拠を変えない。

仮定: 音量が周波数によらない(周波数で変わる動きは定理 5.1 が受け持つ)。ほかの音が重なっていれば成り立たない -/
theorem theorem_5_3_nacf_gain_invariance (F : Nat) (P₀ : Nat → Rat) (a : Nat → Rat)
    (ha : ∀ t, 0 < a t) :
    (∀ t Δ, nacf F (fun f => a t * P₀ f) Δ = nacf F P₀ Δ) ∧
    (∀ t s Δ, nacf F (fun f => a t * P₀ f) Δ = nacf F (fun f => a s * P₀ f) Δ) := by
  have key : ∀ t Δ, nacf F (fun f => a t * P₀ f) Δ = nacf F P₀ Δ := by
    intro t Δ
    have h2 : 0 < a t ^ 2 := sq_pos (by have := ha t; grind)
    simp only [nacf, acf_scale, Rat.div_def]
    generalize acf F P₀ Δ = x
    generalize acf F P₀ 0 = y
    generalize a t ^ 2 = c at h2
    have hc := Rat.mul_inv_cancel c (by grind)
    rw [Rat.inv_mul_rev]
    generalize y⁻¹ = z
    generalize c⁻¹ = d at hc
    grind
  exact ⟨key, fun t s Δ => by rw [key t Δ, key s Δ]⟩

/-! ## 定理 5.4 -/

/-- 時刻 `0..T`・周波数 `0..F` の、差の 2 乗の和 -/
def tfLoss (T F : Nat) (Y M : Nat → Nat → Rat) : Rat :=
  sumTo T (fun t => sumTo F (fun f => (Y t f - M t f) ^ 2))

theorem sq_le_tfLoss {T F : Nat} (Y M : Nat → Nat → Rat) {t f : Nat} (ht : t < T) (hf : f < F) :
    (Y t f - M t f) ^ 2 ≤ sumTo F (fun f => (Y t f - M t f) ^ 2) ∧
    sumTo F (fun f => (Y t f - M t f) ^ 2) ≤ tfLoss T F Y M := by
  refine ⟨?_, ?_⟩
  · exact le_sumTo (f := fun f => (Y t f - M t f) ^ 2) (fun f _ => sq_nonneg _) hf
  · exact le_sumTo (f := fun t => sumTo F (fun f => (Y t f - M t f) ^ 2))
      (fun t _ => sumTo_nonneg (fun f _ => sq_nonneg _)) ht

/-- **定理 5.4** 音が `Y(t, f) = H(t, f)·C(f)`(搬送波 `C` × 時刻で動くフィルタ `H`)のとき:

* 動くフィルタを付けた搬送波で説明すれば、残りは厳密に 0
* `C f ≠ 0` のある周波数で `H` が時刻 `t₁`・`t₂` の間で変わるなら、**どんな**固定のスペクトル `X` で説明しても、残りは
  `(H(t₁,f) − H(t₂,f))²·C(f)² / 2 > 0` を下回らない(固定の搬送波 `g·C` も含む)。だから最小の残りも厳密に大きい
* 時刻ごとの音量 `g(t)` を付けても、周波数の比が変わる(2 つの周波数で `H` の比が時刻によって違う)なら、残りは 0 にならない

**動くフィルタは自由度が高い**ので、残りの小ささだけで高さを決めてはいけない(`free_filter_explains_any_carrier`) -/
theorem theorem_5_4_modulated_carrier_residual (T F : Nat) (H : Nat → Nat → Rat) (C : Nat → Rat)
    (t₁ t₂ f : Nat) (h₁ : t₁ < T) (h₂ : t₂ < T) (hf : f < F) (hC : C f ≠ 0)
    (hH : H t₁ f ≠ H t₂ f) :
    let Y := fun t f => H t f * C f
    let gap := (H t₁ f - H t₂ f) ^ 2 * C f ^ 2 / 2
    tfLoss T F Y (fun t f => H t f * C f) = 0 ∧
    0 < gap ∧
    (∀ X : Nat → Rat, gap ≤ tfLoss T F Y (fun _ f => X f)) ∧
    (∀ g : Rat, tfLoss T F Y (fun t f => H t f * C f) < tfLoss T F Y (fun _ f => g * C f)) ∧
    (∀ f', f' < F → C f' ≠ 0 → H t₁ f * H t₂ f' ≠ H t₂ f * H t₁ f' →
      ∀ (g : Nat → Rat) (X : Nat → Rat), 0 < tfLoss T F Y (fun t f => g t * X f)) := by
  have hzero : tfLoss T F (fun t f => H t f * C f) (fun t f => H t f * C f) = 0 := by
    unfold tfLoss
    rw [← sumTo_zero T]
    apply sumTo_congr
    intro t _
    rw [← sumTo_zero F]
    apply sumTo_congr
    intro f _
    grind
  have hgap : 0 < (H t₁ f - H t₂ f) ^ 2 * C f ^ 2 / 2 := by
    have := Rat.mul_pos (sq_pos (x := H t₁ f - H t₂ f) (by grind)) (sq_pos hC)
    grind
  have hne : t₁ ≠ t₂ := fun h => hH (by rw [h])
  have hfix : ∀ X : Nat → Rat, (H t₁ f - H t₂ f) ^ 2 * C f ^ 2 / 2 ≤
      tfLoss T F (fun t f => H t f * C f) (fun _ f => X f) := by
    intro X
    have a1 := (sq_le_tfLoss (fun t f => H t f * C f) (fun _ f => X f) h₁ hf).1
    have a2 := (sq_le_tfLoss (fun t f => H t f * C f) (fun _ f => X f) h₂ hf).1
    have pos : ∀ t, t < T → 0 ≤ sumTo F (fun f => (H t f * C f - X f) ^ 2) :=
      fun t _ => sumTo_nonneg (fun f _ => sq_nonneg _)
    have a3 : sumTo F (fun f => (H t₁ f * C f - X f) ^ 2) +
        sumTo F (fun f => (H t₂ f * C f - X f) ^ 2) ≤
        tfLoss T F (fun t f => H t f * C f) (fun _ f => X f) := by
      unfold tfLoss
      rcases Nat.lt_or_gt_of_ne hne with h | h
      · exact add_le_sumTo pos h h₂
      · have := add_le_sumTo pos h h₁
        grind
    -- (x − z)² + (y − z)² ≥ (x − y)² / 2
    have a4 := sq_nonneg ((H t₁ f * C f - X f) + (H t₂ f * C f - X f))
    grind
  refine ⟨hzero, hgap, hfix, ?_, ?_⟩
  · intro g
    have := hfix (fun f => g * C f)
    rw [hzero]
    grind
  · intro f' hf' hC' hdet g X
    apply Classical.byContradiction
    intro hn
    -- 残りが 0 なら、4 つのセルがどれも `g t * X f` に等しく、2 × 2 の行列式が 0 になる
    have cell : ∀ t, t < T → ∀ k, k < F → H t k * C k = g t * X k := by
      intro t ht k hk
      have b := sq_le_tfLoss (fun t f => H t f * C f) (fun t f => g t * X f) ht hk
      apply Classical.byContradiction
      intro hx
      have := sq_pos (x := H t k * C k - g t * X k) (by grind)
      grind
    have c1 := cell t₁ h₁ f hf
    have c2 := cell t₂ h₂ f hf
    have c3 := cell t₁ h₁ f' hf'
    have c4 := cell t₂ h₂ f' hf'
    have d : (H t₁ f * H t₂ f' - H t₂ f * H t₁ f') * (C f * C f') = 0 := by
      have e1 : (H t₁ f * H t₂ f' - H t₂ f * H t₁ f') * (C f * C f') =
          (H t₁ f * C f) * (H t₂ f' * C f') - (H t₂ f * C f) * (H t₁ f' * C f') := by grind
      rw [e1, c1, c2, c3, c4]; grind
    rcases Rat.mul_eq_zero.mp d with h | h
    · exact hdet (by grind)
    · rcases Rat.mul_eq_zero.mp h with h | h
      · exact hC h
      · exact hC' h

/-- 定理 5.4 の限界: フィルタの形を縛らなければ、音のある所を覆っているどんな搬送波でも残りは 0 になる
(たとえば 1 オクターブ下の搬送波)。**フィルタが滑らかだと縛って初めて**、残りの比べが高さの証拠になる -/
theorem free_filter_explains_any_carrier (T F : Nat) (Y : Nat → Nat → Rat) (C' : Nat → Rat)
    (h : ∀ t f, Y t f ≠ 0 → C' f ≠ 0) :
    ∃ H' : Nat → Nat → Rat, tfLoss T F Y (fun t f => H' t f * C' f) = 0 := by
  refine ⟨fun t f => Y t f / C' f, ?_⟩
  unfold tfLoss
  rw [← sumTo_zero T]
  apply sumTo_congr
  intro t _
  rw [← sumTo_zero F]
  apply sumTo_congr
  intro f _
  simp only [Rat.div_def]
  by_cases hy : Y t f = 0
  · rw [hy]; grind
  · have := Rat.inv_mul_cancel _ (h t f hy)
    grind

/-! ## 定理 5.5 -/

/-- 帯域 `[lo, hi)` の中だけを残したスペクトル -/
def inBand (lo hi : Nat) (P : Nat → Rat) (f : Nat) : Rat := if lo ≤ f ∧ f < hi then P f else 0

/-- `0..n` の最大(負にならない値の。空なら 0) -/
def maxTo : Nat → (Nat → Rat) → Rat
  | 0, _ => 0
  | n + 1, x => if maxTo n x ≤ x n then x n else maxTo n x

theorem le_maxTo {n : Nat} (x : Nat → Rat) {k : Nat} (hk : k < n) : x k ≤ maxTo n x := by
  induction n with
  | zero => omega
  | succ n ih =>
    simp only [maxTo]
    rcases Nat.lt_or_ge k n with h | h
    · have := ih h
      split <;> grind
    · have : k = n := by omega
      subst this
      split <;> grind

theorem inBand_nonneg {lo hi : Nat} {P : Nat → Rat} (hP : ∀ f, 0 ≤ P f) (f : Nat) :
    0 ≤ inBand lo hi P f := by
  unfold inBand
  split
  · exact hP f
  · exact Rat.le_refl

theorem acf_nonneg (F : Nat) {P : Nat → Rat} (hP : ∀ f, 0 ≤ P f) (Δ : Nat) : 0 ≤ acf F P Δ :=
  sumTo_nonneg (fun f _ => Rat.mul_nonneg (hP f) (hP _))

/-- **定理 5.5** 周波数を `B` 個の帯域 `[lo b, hi b)` に分け、帯域ごとの自己相関をまとめる。**どれか 1 つの**帯域 `b` に
隣り合う 2 本の倍音 `k·f₀`・`(k+1)·f₀` が入って鳴っていれば、ほかの帯域が何も聞いていなくても:

* 帯域の和も最大も、2 本の積 `P(k f₀)·P((k+1) f₀) > 0` を下回らない
* いちばん低い帯域に音がまったく無くても(そこの自己相関は 0)同じ
* 倍音だけの音なら、`f₀` の倍数でないずらし方では、どの帯域も、和も 0(帯域を増やしても偽の高さは増えない)

最後の性質は、音が 1 つだけのとき。ほかの音があれば、帯域を増やすほど偶然の一致も増える -/
theorem theorem_5_5_multiband_lower_bound (F B : Nat) (lo hi : Nat → Nat) (P : Nat → Rat)
    (hP : ∀ f, 0 ≤ P f) (f₀ k b : Nat) (hb : b < B) (hF : k * f₀ < F)
    (hlo : lo b ≤ k * f₀) (hhi : (k + 1) * f₀ < hi b)
    (h1 : 0 < P (k * f₀)) (h2 : 0 < P ((k + 1) * f₀)) :
    let E := fun b Δ => acf F (inBand (lo b) (hi b) P) Δ
    let bound := P (k * f₀) * P ((k + 1) * f₀)
    0 < bound ∧
    bound ≤ sumTo B (fun b => E b f₀) ∧
    bound ≤ maxTo B (fun b => E b f₀) ∧
    ((∀ f, f < hi 0 → P f = 0) →
      E 0 f₀ = 0 ∧ 0 < sumTo B (fun b => E b f₀) ∧ 0 < maxTo B (fun b => E b f₀)) ∧
    ((∀ f, f % f₀ ≠ 0 → P f = 0) → ∀ Δ, Δ % f₀ ≠ 0 →
      (∀ b, E b Δ = 0) ∧ sumTo B (fun b => E b Δ) = 0) := by
  have hbound := Rat.mul_pos h1 h2
  have hnext : k * f₀ + f₀ = (k + 1) * f₀ := by rw [Nat.succ_mul]
  have hone : P (k * f₀) * P ((k + 1) * f₀) ≤ acf F (inBand (lo b) (hi b) P) f₀ := by
    have h := le_sumTo (n := F)
      (f := fun f => inBand (lo b) (hi b) P f * inBand (lo b) (hi b) P (f + f₀))
      (fun f _ => Rat.mul_nonneg (inBand_nonneg hP f) (inBand_nonneg hP _)) hF
    have e1 : inBand (lo b) (hi b) P (k * f₀) = P (k * f₀) :=
      ite_eq_left ⟨hlo, by omega⟩
    have e2 : inBand (lo b) (hi b) P ((k + 1) * f₀) = P ((k + 1) * f₀) :=
      ite_eq_left ⟨by omega, hhi⟩
    simp only [hnext, e1, e2] at h
    exact h
  have hsum : acf F (inBand (lo b) (hi b) P) f₀ ≤
      sumTo B (fun b => acf F (inBand (lo b) (hi b) P) f₀) :=
    le_sumTo (f := fun b => acf F (inBand (lo b) (hi b) P) f₀)
      (fun b _ => acf_nonneg F (inBand_nonneg hP) f₀) hb
  have hmax := le_maxTo (fun b => acf F (inBand (lo b) (hi b) P) f₀) hb
  refine ⟨hbound, by grind, by grind, ?_, ?_⟩
  · intro hq
    refine ⟨?_, by grind, by grind⟩
    show acf F (inBand (lo 0) (hi 0) P) f₀ = 0
    unfold acf
    rw [← sumTo_zero F]
    apply sumTo_congr
    intro f _
    have : inBand (lo 0) (hi 0) P f = 0 := by
      unfold inBand
      split
      · next h => exact hq f h.2
      · rfl
    rw [this]; grind
  · intro hh Δ hΔ
    have each : ∀ b, acf F (inBand (lo b) (hi b) P) Δ = 0 := by
      intro b
      apply acf_zero_of_not_dvd F _ hΔ
      intro f hf
      unfold inBand
      split
      · exact hh f hf
      · rfl
    refine ⟨each, ?_⟩
    rw [← sumTo_zero B]
    exact sumTo_congr (fun b _ => each b)

end GlauxTheory
