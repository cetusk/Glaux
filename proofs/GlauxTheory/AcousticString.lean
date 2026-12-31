import GlauxTheory.PhaseCarrier
import GlauxTheory.StudioAcoustics

/-!
# 弦・ハンマー・共鳴弦・胴の 5 定理

生楽器の物理モデル(ピアノ・アコギ・ウッドベース)の部品が、**どんなつまみでも発散せず、仕様どおりに減って鳴る**ことを確かめる。
`crates/glaux-dsp/src/acoustic_string.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`、複素数は有理数の組 `Cx`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* 証明しているのは**式そのもの**の性質。実装は `f32` で計算するので、丸めの大きさはここでは扱わない。
  ハンマーが弦から離れるまでの時間の刻み方・係数の決め方(音程合わせ・減衰の長さ)も対象外で、実装側のテストで測る。
-/

namespace GlauxTheory

/-! ## 準備 -/

theorem mul_self_nonneg' (x : Rat) : 0 ≤ x * x := by
  have := sq_nonneg x; grind

/-- 大きさは 2 乗で比べられる -/
theorem abs_le_of_sq_le {x M : Rat} (hM : 0 ≤ M) (h : x ^ 2 ≤ M ^ 2) : x.abs ≤ M := by
  rw [abs_le_iff]
  constructor
  · apply Classical.byContradiction
    intro hn
    have h1 : 0 < -x - M := by grind
    have h2 := Rat.mul_pos h1 (show 0 < -x + M by grind)
    grind
  · apply Classical.byContradiction
    intro hn
    have h1 : 0 < x - M := by grind
    have h2 := Rat.mul_pos h1 (show 0 < x + M by grind)
    grind

theorem sq_le_of_abs_le {x M : Rat} (h : x.abs ≤ M) : x ^ 2 ≤ M ^ 2 := by
  have := abs_le_iff.mp h
  have := Rat.mul_nonneg (show 0 ≤ M - x by grind) (show 0 ≤ M + x by grind)
  grind

theorem abs_add_le (x y : Rat) : (x + y).abs ≤ x.abs + y.abs := by
  have a := abs_le_iff.mp (Rat.le_refl (a := x.abs))
  have b := abs_le_iff.mp (Rat.le_refl (a := y.abs))
  rw [abs_le_iff]
  constructor <;> grind

theorem pow_pos' {g : Rat} (h : 0 < g) (n : Nat) : 0 < g ^ n := by
  induction n with
  | zero => rw [Rat.pow_zero]; grind
  | succ n ih => rw [Rat.pow_succ]; exact Rat.mul_pos ih h

/-! ## 定理 9.1 -/

/-- 駒での縦・横の振動の混ざり(回転 `c² + s² = 1`)と、1 周ぶんの減衰 `gv`・`gh` を通した後の縦と横 -/
def turnV (gv c s v h : Rat) : Rat := gv * (c * v - s * h)
def turnH (gh c s v h : Rat) : Rat := gh * (s * v + c * h)

/-- 大きい方 -/
def larger (a b : Rat) : Rat := if a ≤ b then b else a

theorem le_larger (a b : Rat) : a ≤ larger a b ∧ b ≤ larger a b := by
  unfold larger; split <;> grind

/-- `n` 周した後の縦と横 -/
def turns (gv gh c s v₀ h₀ : Rat) : Nat → Rat × Rat
  | 0 => (v₀, h₀)
  | n + 1 =>
    let p := turns gv gh c s v₀ h₀ n
    (turnV gv c s p.1 p.2, turnH gh c s p.1 p.2)

/-- 混ざりの無いときの、`n` 周した後のエネルギー -/
def decayEnergy (gv gh v₀ h₀ : Rat) (n : Nat) : Rat := (gv ^ n * v₀) ^ 2 + (gh ^ n * h₀) ^ 2

theorem turn_energy {gv gh c s : Rat} (hr : c ^ 2 + s ^ 2 = 1) (v h : Rat) :
    turnV gv c s v h ^ 2 + turnH gh c s v h ^ 2 ≤ larger (gv ^ 2) (gh ^ 2) * (v ^ 2 + h ^ 2) := by
  have ⟨m1, m2⟩ := le_larger (gv ^ 2) (gh ^ 2)
  generalize larger (gv ^ 2) (gh ^ 2) = m at m1 m2
  have q1 := Rat.mul_nonneg (show 0 ≤ m - gv ^ 2 by grind) (sq_nonneg (c * v - s * h))
  have q2 := Rat.mul_nonneg (show 0 ≤ m - gh ^ 2 by grind) (sq_nonneg (s * v + c * h))
  have e : (c * v - s * h) ^ 2 + (s * v + c * h) ^ 2 = v ^ 2 + h ^ 2 := by
    have : (c * v - s * h) ^ 2 + (s * v + c * h) ^ 2 = (c ^ 2 + s ^ 2) * (v ^ 2 + h ^ 2) := by grind
    rw [this, hr]; grind
  have e2 : m * (v ^ 2 + h ^ 2) = m * (c * v - s * h) ^ 2 + m * (s * v + c * h) ^ 2 := by
    rw [← e]; grind
  rw [e2]
  unfold turnV turnH
  grind

theorem larger_sq_lt_one {gv gh : Rat} (v0 : 0 ≤ gv) (v1 : gv < 1) (h0 : 0 ≤ gh) (h1 : gh < 1) :
    larger (gv ^ 2) (gh ^ 2) < 1 := by
  have a := Rat.mul_nonneg v0 (show 0 ≤ 1 - gv by grind)
  have b := Rat.mul_nonneg h0 (show 0 ≤ 1 - gh by grind)
  unfold larger; split <;> grind

/-- **定理 9.1(縦横 2 つの振れの弦は発散せず、2 段で減る)** 駒での混ざりが回転(`c² + s² = 1`)で、減衰が
`0 ≤ gv, gh < 1` のとき:

* 1 周した後のエネルギーは `max(gv², gh²)` 倍以下で、鳴っているかぎり真に減る
* `n` 周した後も `max(gv², gh²)ⁿ` 倍以下
* 混ざりが無く `0 < gv < gh` なら、縦と横の大きさの比は 1 周ごとに真に縦が小さくなり、
  エネルギーの減り方(1 周ごとの比)は真にゆるくなっていく(`E(n+1)² < E(n) E(n+2)`)。
  これが「はじめは速く、後はゆっくり」の 2 段の減衰 -/
theorem theorem_9_1_dual_polarization_passive (gv gh : Rat) (v0 : 0 ≤ gv) (v1 : gv < 1)
    (h0 : 0 ≤ gh) (h1 : gh < 1) :
    (∀ c s v h : Rat, c ^ 2 + s ^ 2 = 1 →
      turnV gv c s v h ^ 2 + turnH gh c s v h ^ 2 ≤ larger (gv ^ 2) (gh ^ 2) * (v ^ 2 + h ^ 2) ∧
      (v ≠ 0 ∨ h ≠ 0 → turnV gv c s v h ^ 2 + turnH gh c s v h ^ 2 < v ^ 2 + h ^ 2)) ∧
    (∀ c s v h : Rat, c ^ 2 + s ^ 2 = 1 → ∀ n,
      (turns gv gh c s v h n).1 ^ 2 + (turns gv gh c s v h n).2 ^ 2 ≤
        larger (gv ^ 2) (gh ^ 2) ^ n * (v ^ 2 + h ^ 2)) ∧
    (0 < gv → gv < gh → ∀ v h : Rat, v ≠ 0 → h ≠ 0 → ∀ n,
      (gv ^ (n + 1) * v) ^ 2 * (gh ^ n * h) ^ 2 < (gv ^ n * v) ^ 2 * (gh ^ (n + 1) * h) ^ 2 ∧
      decayEnergy gv gh v h (n + 1) ^ 2 <
        decayEnergy gv gh v h n * decayEnergy gv gh v h (n + 2)) := by
  have hm := larger_sq_lt_one v0 v1 h0 h1
  have hm0 : 0 ≤ larger (gv ^ 2) (gh ^ 2) := Rat.le_trans (sq_nonneg gv) (le_larger _ _).1
  refine ⟨?_, ?_, ?_⟩
  · intro c s v h hr
    have e := turn_energy (gv := gv) (gh := gh) hr v h
    refine ⟨e, fun hne => ?_⟩
    have hp : 0 < v ^ 2 + h ^ 2 := by
      rcases hne with k | k
      · have := sq_pos k; have := sq_nonneg h; grind
      · have := sq_pos k; have := sq_nonneg v; grind
    have := Rat.mul_pos (show 0 < 1 - larger (gv ^ 2) (gh ^ 2) by grind) hp
    grind
  · intro c s v h hr n
    induction n with
    | zero => simp only [turns, Rat.pow_zero]; grind
    | succ n ih =>
      have e := turn_energy (gv := gv) (gh := gh) hr (turns gv gh c s v h n).1 (turns gv gh c s v h n).2
      have k := Rat.mul_le_mul_of_nonneg_left ih hm0
      simp only [turns]
      rw [show larger (gv ^ 2) (gh ^ 2) ^ (n + 1) =
        larger (gv ^ 2) (gh ^ 2) ^ n * larger (gv ^ 2) (gh ^ 2) from Rat.pow_succ ..]
      refine Rat.le_trans e (Rat.le_trans k ?_)
      generalize larger (gv ^ 2) (gh ^ 2) = m
      generalize m ^ n = t
      have : m * (t * (v ^ 2 + h ^ 2)) = t * m * (v ^ 2 + h ^ 2) := by grind
      rw [this]; exact Rat.le_refl
  · intro gp hlt v h hv hh n
    have pv := pow_pos' gp n
    have ph := pow_pos' (show 0 < gh by grind) n
    have sv := sq_pos hv
    have sh := sq_pos hh
    have d : 0 < gh ^ 2 - gv ^ 2 := by
      have := Rat.mul_pos (show 0 < gh - gv by grind) (show 0 < gh + gv by grind); grind
    have x2 : 0 < (gv ^ n) ^ 2 := sq_pos (by grind)
    have y2 : 0 < (gh ^ n) ^ 2 := sq_pos (by grind)
    have big := Rat.mul_pos (Rat.mul_pos x2 y2) (Rat.mul_pos sv sh)
    have k1 := Rat.mul_pos big d
    have k2 := Rat.mul_pos k1 d
    unfold decayEnergy
    rw [show n + 2 = n + 1 + 1 from rfl]
    simp only [Rat.pow_succ (n := n), Rat.pow_succ (n := n + 1)]
    generalize gv ^ n = x at *
    generalize gh ^ n = y at *
    constructor <;> grind

/-! ## 定理 9.2 -/

/-- 1 次のオールパス `H(z) = (a + z⁻¹) / (1 + a z⁻¹)` の分子と分母(単位円の上では `z⁻¹ = conj z`) -/
def apNum (a : Rat) (z : Cx) : Cx := ⟨a + (Cx.conj z).re, (Cx.conj z).im⟩
def apDen (a : Rat) (z : Cx) : Cx := ⟨1 + a * (Cx.conj z).re, a * (Cx.conj z).im⟩

/-- `m` 段つないだときの `|H|²` -/
def apPower (a : Rat) (z : Cx) : Nat → Rat
  | 0 => 1
  | m + 1 => apPower a z m * ((apNum a z).normSq / (apDen a z).normSq)

/-- 実装の 1 サンプル(状態 1 つの転置形): 出力 `y = a x + s`、次の状態 `s' = x − a y` -/
def apOut (a x s : Rat) : Rat := a * x + s
def apNext (a x s : Rat) : Rat := x - a * apOut a x s

/-- **定理 9.2(弦の硬さの分散は、どの高さの音の大きさも変えない)** `|a| < 1` のとき:

* 単位円の上では `z · conj z = 1`(`conj z` が `z⁻¹`)で、分母は 0 にならず、`|H(z)|² = 1`。何段つないでも 1
* 実装の計算でも、1 サンプルごとに「出したエネルギー + 状態のエネルギー」が「入れたエネルギー + 前の状態の
  エネルギー」とちょうど等しい(状態は `1 / (1 − a²)` の重み)。ひとりでに増えない -/
theorem theorem_9_2_dispersion_allpass_lossless (a : Rat) (ha : a.abs < 1) :
    (∀ z : Cx, z.normSq = 1 →
      Cx.mul z (Cx.conj z) = Cx.one ∧ 0 < (apDen a z).normSq ∧
      (apNum a z).normSq / (apDen a z).normSq = 1 ∧ ∀ m, apPower a z m = 1) ∧
    0 < 1 - a ^ 2 ∧
    (∀ x s : Rat, (1 - a ^ 2) * apOut a x s ^ 2 + apNext a x s ^ 2 = (1 - a ^ 2) * x ^ 2 + s ^ 2) := by
  have ⟨l, r⟩ := abs_lt_iff.mp ha
  have hp : 0 < 1 - a ^ 2 := by
    have := Rat.mul_pos (show 0 < 1 - a by grind) (show 0 < 1 + a by grind); grind
  refine ⟨?_, hp, ?_⟩
  · intro z hz
    have hz' : z.re ^ 2 + z.im ^ 2 = 1 := hz
    have hinv : Cx.mul z (Cx.conj z) = Cx.one := by
      apply Cx.ext' <;> simp only [Cx.mul, Cx.conj, Cx.one] <;> grind
    have same : (apNum a z).normSq = (apDen a z).normSq := by
      simp only [apNum, apDen, Cx.conj, Cx.normSq]
      have : (1 - a ^ 2) * (z.re ^ 2 + z.im ^ 2) = 1 - a ^ 2 := by rw [hz']; grind
      grind
    have den : 0 < (apDen a z).normSq := by
      -- |1 + a w|² = (1 − x²) + (a + x)²(x = 実部)。0 になるのは x = −a かつ x² = 1 のときだけ
      have him : 0 ≤ 1 - z.re ^ 2 := by have := sq_nonneg z.im; grind
      have e : (apDen a z).normSq = (1 - z.re ^ 2) + (a + z.re) ^ 2 := by
        simp only [apDen, Cx.conj, Cx.normSq]
        have : z.im ^ 2 = 1 - z.re ^ 2 := by grind
        have k : (a * -z.im) ^ 2 = a ^ 2 * z.im ^ 2 := by grind
        rw [k, this]; grind
      rw [e]
      rcases Classical.em (a + z.re = 0) with h | h
      · have hx : z.re = -a := by grind
        rw [hx]; grind
      · have := sq_pos h
        grind
    have one : (apNum a z).normSq / (apDen a z).normSq = 1 := by
      rw [same, Rat.div_def]
      exact Rat.mul_inv_cancel _ (by grind)
    refine ⟨hinv, den, one, ?_⟩
    intro m
    induction m with
    | zero => rfl
    | succ m ih => simp only [apPower, ih, one]; grind
  · intro x s
    unfold apNext apOut
    grind

/-! ## 定理 9.3 -/

/-- 接触の力(Hertz 型)。`δ` はハンマー(指・ピック)が弦に食い込んだ深さ -/
def contact (K δ : Rat) : Rat := if δ ≤ 0 then 0 else K * δ ^ 2

/-- **定理 9.3(ハンマーとピックの力は引っ張らず、強く弾くほど急に大きくなり、上限がある)** `K > 0` のとき:

* 離れている(`δ ≤ 0`)なら、力はちょうど 0(弦を引き戻さない)。いつでも 0 以上
* `0 < δ₁ < δ₂` なら `0 < F(δ₁) < F(δ₂)`
* `δ ≤ M`(`0 ≤ M`)なら `F(δ) ≤ K M²`
* 食い込みが 2 倍なら力はちょうど 4 倍(比例より急。強く弾くほど接触が短く鋭くなり、高い倍音が立つ) -/
theorem theorem_9_3_contact_force_nonlinear (K : Rat) (hK : 0 < K) :
    (∀ δ : Rat, δ ≤ 0 → contact K δ = 0) ∧
    (∀ δ : Rat, 0 ≤ contact K δ) ∧
    (∀ δ₁ δ₂ : Rat, 0 < δ₁ → δ₁ < δ₂ → 0 < contact K δ₁ ∧ contact K δ₁ < contact K δ₂) ∧
    (∀ δ M : Rat, 0 ≤ M → δ ≤ M → contact K δ ≤ K * M ^ 2) ∧
    (∀ δ : Rat, contact K (2 * δ) = 4 * contact K δ) := by
  have pos : ∀ δ : Rat, 0 < δ → contact K δ = K * δ ^ 2 := by
    intro δ h; unfold contact; rw [ite_eq_right (by grind)]
  have zero : ∀ δ : Rat, δ ≤ 0 → contact K δ = 0 := by
    intro δ h; unfold contact; rw [ite_eq_left h]
  refine ⟨zero, ?_, ?_, ?_, ?_⟩
  · intro δ
    rcases Classical.em (δ ≤ 0) with h | h
    · rw [zero δ h]; exact Rat.le_refl
    · rw [pos δ (by grind)]; exact Rat.mul_nonneg (by grind) (sq_nonneg δ)
  · intro δ₁ δ₂ h1 h12
    rw [pos δ₁ h1, pos δ₂ (by grind)]
    refine ⟨Rat.mul_pos hK (sq_pos (by grind)), ?_⟩
    have := Rat.mul_pos hK (Rat.mul_pos (show 0 < δ₂ - δ₁ by grind) (show 0 < δ₂ + δ₁ by grind))
    grind
  · intro δ M hM h
    rcases Classical.em (δ ≤ 0) with h0 | h0
    · rw [zero δ h0]; exact Rat.mul_nonneg (by grind) (sq_nonneg M)
    · rw [pos δ (by grind)]
      have := Rat.mul_nonneg (show 0 ≤ K by grind)
        (Rat.mul_nonneg (show 0 ≤ M - δ by grind) (show 0 ≤ M + δ by grind))
      grind
  · intro δ
    rcases Classical.em (δ ≤ 0) with h | h
    · rw [zero δ h, zero (2 * δ) (by grind)]; grind
    · rw [pos δ (by grind), pos (2 * δ) (by grind)]; grind

/-! ## 定理 9.4 -/

/-- 共鳴する弦 1 本(1 サンプルごとに `g n` 倍に減り、弱く混ざった `u n` が足される)。
`g` はダンパーペダルで変わるので、時刻ごとに違ってよい -/
def sympathetic (g u : Nat → Rat) : Nat → Rat
  | 0 => 0
  | n + 1 => g n * sympathetic g u n + u n

theorem sympathetic_bounded {g u : Nat → Rat} {gp U : Rat} (h1 : gp < 1) (hg0 : ∀ n, 0 ≤ g n)
    (hg : ∀ n, g n ≤ gp) (hu : ∀ n, (u n).abs ≤ U) :
    ∀ n, (sympathetic g u n).abs ≤ U / (1 - gp) := by
  have hU : 0 ≤ U := Rat.le_trans Rat.abs_nonneg (hu 0)
  have hd : 0 < 1 - gp := by grind
  have hi := Rat.inv_pos.mpr hd
  have hc := Rat.mul_inv_cancel (1 - gp) (by grind)
  rw [Rat.div_def]
  generalize (1 - gp)⁻¹ = w at hi hc
  have hB : 0 ≤ U * w := Rat.mul_nonneg hU (by grind)
  intro n
  induction n with
  | zero => simp only [sympathetic]; rw [Rat.abs_zero]; exact hB
  | succ n ih =>
    have t := abs_add_le (g n * sympathetic g u n) (u n)
    rw [abs_mul_of_nonneg (hg0 n)] at t
    have a := Rat.mul_le_mul_of_nonneg_left ih (hg0 n)
    have b := Rat.mul_le_mul_of_nonneg_right (hg n) hB
    have e : gp * (U * w) + U = U * w := by
      have : U * ((1 - gp) * w) = U := by rw [hc]; grind
      grind
    have := hu n
    simp only [sympathetic]
    grind

/-- **定理 9.4(共鳴弦はペダルを踏んでもハウリングしない)** 混ざる音が `|u| ≤ U` のとき、ペダルを踏んだとき
(いちばん減りにくい)の係数が `gp < 1` なら:

* どんな入力の並びでも、ペダルをいつ踏んでも離しても、弦の大きさはいつまでも `U / (1 − gp)` 以下
* `m` 本を大きさ 1 以下の重みで足しても、`m × U / (1 − gp)` 以下
* 入力が切れると、鳴っている弦は毎サンプル真に小さくなる -/
theorem theorem_9_4_sympathetic_bounded (gp U : Rat) (h1 : gp < 1) :
    (∀ g u : Nat → Rat, (∀ n, 0 ≤ g n) → (∀ n, g n ≤ gp) → (∀ n, (u n).abs ≤ U) →
      ∀ n, (sympathetic g u n).abs ≤ U / (1 - gp)) ∧
    (∀ (m : Nat) (g u : Nat → Nat → Rat) (k : Nat → Rat), (∀ i n, 0 ≤ g i n) →
      (∀ i n, g i n ≤ gp) → (∀ i n, (u i n).abs ≤ U) → (∀ i, (k i).abs ≤ 1) →
      ∀ n, (sumTo m (fun i => k i * sympathetic (g i) (u i) n)).abs ≤ m * (U / (1 - gp))) ∧
    (∀ g u : Nat → Rat, (∀ n, 0 ≤ g n) → (∀ n, g n ≤ gp) → ∀ n, u n = 0 →
      sympathetic g u n ≠ 0 → (sympathetic g u (n + 1)).abs < (sympathetic g u n).abs) := by
  refine ⟨fun g u h0 hg hu => sympathetic_bounded h1 h0 hg hu, ?_, ?_⟩
  · intro m g u k h0 hg hu hk n
    induction m with
    | zero => simp only [sumTo]; rw [Rat.abs_zero]; grind
    | succ m ih =>
      have t := abs_mul_le (hk m) (sympathetic_bounded h1 (h0 m) (hg m) (hu m) n)
      have s := abs_add_le (sumTo m (fun i => k i * sympathetic (g i) (u i) n))
        (k m * sympathetic (g m) (u m) n)
      have e : ((m + 1 : Nat) : Rat) = (m : Rat) + 1 := Rat.natCast_add _ _
      simp only [sumTo, e]
      grind
  · intro g u h0 hg n hu hne
    have p : 0 < (sympathetic g u n).abs := by
      have := Rat.abs_nonneg (x := sympathetic g u n)
      apply Classical.byContradiction
      intro hn
      have := abs_le_iff.mp (show (sympathetic g u n).abs ≤ 0 by grind)
      grind
    have e : sympathetic g u (n + 1) = g n * sympathetic g u n := by
      simp only [sympathetic, hu]; grind
    rw [e, abs_mul_of_nonneg (h0 n)]
    have := Rat.mul_pos (show 0 < 1 - g n by have := hg n; grind) p
    grind

/-! ## 定理 9.5 -/

namespace Cx

def add (a b : Cx) : Cx := ⟨a.re + b.re, a.im + b.im⟩

theorem normSq_nonneg (a : Cx) : 0 ≤ a.normSq := by
  have := sq_nonneg a.re
  have := sq_nonneg a.im
  simp only [normSq]; grind

/-- 三角不等式(平方根を使わない形) -/
theorem normSq_add_le {p q : Cx} {P Q : Rat} (hP : 0 ≤ P) (hQ : 0 ≤ Q)
    (hp : p.normSq ≤ P ^ 2) (hq : q.normSq ≤ Q ^ 2) : (add p q).normSq ≤ (P + Q) ^ 2 := by
  have np := normSq_nonneg p
  have nq := normSq_nonneg q
  have hPQ := Rat.mul_nonneg hP hQ
  -- コーシー・シュワルツ
  have cs : (p.re * q.re + p.im * q.im) ^ 2 ≤ (P * Q) ^ 2 := by
    have e : (p.re * q.re + p.im * q.im) ^ 2 =
        p.normSq * q.normSq - (p.re * q.im - p.im * q.re) ^ 2 := by simp only [normSq]; grind
    have s := sq_nonneg (p.re * q.im - p.im * q.re)
    have a := Rat.mul_le_mul_of_nonneg_right hp nq
    have b := Rat.mul_le_mul_of_nonneg_left hq (sq_nonneg P)
    have g : (P * Q) ^ 2 = P ^ 2 * Q ^ 2 := by grind
    have l : p.normSq * q.normSq - (p.re * q.im - p.im * q.re) ^ 2 ≤ p.normSq * q.normSq := by grind
    rw [e, g]
    exact Rat.le_trans l (Rat.le_trans a b)
  have c := (abs_le_iff.mp (abs_le_of_sq_le hPQ cs)).2
  have e : (add p q).normSq = p.normSq + q.normSq + 2 * (p.re * q.re + p.im * q.im) := by
    simp only [normSq, add]; grind
  rw [e]
  have e2 : (P + Q) ^ 2 = P ^ 2 + Q ^ 2 + 2 * (P * Q) := by grind
  rw [e2]
  generalize p.re * q.re + p.im * q.im = t at c
  generalize P * Q = u at c
  generalize p.normSq = x at hp
  generalize q.normSq = y at hq
  generalize P ^ 2 = P2 at hp
  generalize Q ^ 2 = Q2 at hq
  clear cs np nq hPQ e e2
  grind

end Cx

/-- 胴・響板の固有の鳴り 1 つ(1 サンプルごとに `r` 倍に減りながら `R` だけ回る)。入力 `x` が `b` の強さで入る -/
def mode (r : Rat) (R b : Cx) (x : Nat → Rat) : Nat → Cx
  | 0 => ⟨0, 0⟩
  | n + 1 => Cx.add (Cx.scale r (Cx.mul R (mode r R b x n))) (Cx.scale (x n) b)

theorem mode_bounded {r X β : Rat} {R b : Cx} {x : Nat → Rat} (h0 : 0 ≤ r) (h1 : r < 1)
    (hR : R.normSq = 1) (hβ : 0 ≤ β) (hb : b.normSq ≤ β ^ 2) (hx : ∀ n, (x n).abs ≤ X) :
    ∀ n, (mode r R b x n).normSq ≤ (X * β / (1 - r)) ^ 2 := by
  have hX : 0 ≤ X := Rat.le_trans Rat.abs_nonneg (hx 0)
  have hd : 0 < 1 - r := by grind
  have hi := Rat.inv_pos.mpr hd
  have hc := Rat.mul_inv_cancel (1 - r) (by grind)
  rw [Rat.div_def]
  generalize (1 - r)⁻¹ = w at hi hc
  have hXβ := Rat.mul_nonneg hX hβ
  have hW : 0 ≤ X * β * w := Rat.mul_nonneg hXβ (by grind)
  have e : r * (X * β * w) + X * β = X * β * w := by
    have : X * β * ((1 - r) * w) = X * β := by rw [hc]; grind
    grind
  intro n
  induction n with
  | zero => simp only [mode, Cx.normSq]; have := sq_nonneg (X * β * w); grind
  | succ n ih =>
    have p : (Cx.scale r (Cx.mul R (mode r R b x n))).normSq ≤ (r * (X * β * w)) ^ 2 := by
      rw [Cx.normSq_scale, Cx.normSq_mul, hR]
      have := Rat.mul_le_mul_of_nonneg_left ih (sq_nonneg r)
      grind
    have q : (Cx.scale (x n) b).normSq ≤ (X * β) ^ 2 := by
      rw [Cx.normSq_scale]
      have a := Rat.mul_le_mul_of_nonneg_right (sq_le_of_abs_le (hx n)) (Cx.normSq_nonneg b)
      have b' := Rat.mul_le_mul_of_nonneg_left hb (sq_nonneg X)
      grind
    have t := Cx.normSq_add_le (Rat.mul_nonneg h0 hW) hXβ p q
    rw [e] at t
    simp only [mode]
    exact t

/-- **定理 9.5(胴の鳴りは収まり、入力が止まれば必ず消えていく)** 減衰の半径 `0 ≤ r i < 1`、回転 `|R i| = 1`、
入る強さ `|b i| ≤ β i` の固有の鳴り `m` 個について、入力が `|x| ≤ X` のとき:

* 1 つ 1 つの大きさは、いつまでも `X β / (1 − r)` 以下
* 重み `k i` で足した出力(1 つの放射点の音)は、`Σ |k i| X β i / (1 − r i)` 以下
* 入力が切れると、エネルギーは毎サンプルちょうど `r²` 倍になり、鳴っていれば真に減る -/
theorem theorem_9_5_body_modes_bounded (X : Rat) (x : Nat → Rat) (hx : ∀ n, (x n).abs ≤ X)
    (r β : Nat → Rat) (R b : Nat → Cx) (h0 : ∀ i, 0 ≤ r i) (h1 : ∀ i, r i < 1)
    (hR : ∀ i, (R i).normSq = 1) (hβ : ∀ i, 0 ≤ β i) (hb : ∀ i, (b i).normSq ≤ β i ^ 2) :
    (∀ i n, (mode (r i) (R i) (b i) x n).normSq ≤ (X * β i / (1 - r i)) ^ 2) ∧
    (∀ (m : Nat) (k : Nat → Rat) (n : Nat),
      (sumTo m (fun i => k i * (mode (r i) (R i) (b i) x n).re)).abs ≤
        sumTo m (fun i => (k i).abs * (X * β i / (1 - r i)))) ∧
    (∀ i n, x n = 0 →
      (mode (r i) (R i) (b i) x (n + 1)).normSq = r i ^ 2 * (mode (r i) (R i) (b i) x n).normSq ∧
      ((mode (r i) (R i) (b i) x n).NonZero →
        (mode (r i) (R i) (b i) x (n + 1)).normSq < (mode (r i) (R i) (b i) x n).normSq)) := by
  have hX : 0 ≤ X := Rat.le_trans Rat.abs_nonneg (hx 0)
  have hall : ∀ i n, (mode (r i) (R i) (b i) x n).normSq ≤ (X * β i / (1 - r i)) ^ 2 :=
    fun i => mode_bounded (h0 i) (h1 i) (hR i) (hβ i) (hb i) hx
  refine ⟨hall, ?_, ?_⟩
  · intro m k n
    induction m with
    | zero => simp only [sumTo]; rw [Rat.abs_zero]; exact Rat.le_refl
    | succ m ih =>
      have hW : 0 ≤ X * β m / (1 - r m) := by
        rw [Rat.div_def]
        have := Rat.inv_pos.mpr (show 0 < 1 - r m by have := h1 m; grind)
        exact Rat.mul_nonneg (Rat.mul_nonneg hX (hβ m)) (by grind)
      have hre : (mode (r m) (R m) (b m) x n).re.abs ≤ X * β m / (1 - r m) := by
        apply abs_le_of_sq_le hW
        have a := hall m n
        have s := sq_nonneg (mode (r m) (R m) (b m) x n).im
        simp only [Cx.normSq] at a
        grind
      have t : (k m * (mode (r m) (R m) (b m) x n).re).abs ≤
          (k m).abs * (X * β m / (1 - r m)) := by
        rcases Rat.le_total (a := 0) (b := k m) with p | p
        · rw [abs_mul_of_nonneg p, Rat.abs_of_nonneg p]
          exact Rat.mul_le_mul_of_nonneg_left hre p
        · have p' : 0 ≤ -k m := by grind
          have e : k m * (mode (r m) (R m) (b m) x n).re =
              -(-k m * (mode (r m) (R m) (b m) x n).re) := by grind
          rw [e, Rat.abs_neg, abs_mul_of_nonneg p', Rat.abs_of_nonpos p]
          exact Rat.mul_le_mul_of_nonneg_left hre p'
      have s := abs_add_le (sumTo m (fun i => k i * (mode (r i) (R i) (b i) x n).re))
        (k m * (mode (r m) (R m) (b m) x n).re)
      simp only [sumTo]
      grind
  · intro i n hn
    have e : (mode (r i) (R i) (b i) x (n + 1)).normSq =
        r i ^ 2 * (mode (r i) (R i) (b i) x n).normSq := by
      have e' : mode (r i) (R i) (b i) x (n + 1) =
          Cx.scale (r i) (Cx.mul (R i) (mode (r i) (R i) (b i) x n)) := by
        simp only [mode, hn]
        apply Cx.ext' <;> simp only [Cx.add, Cx.scale] <;> grind
      rw [e', Cx.normSq_scale, Cx.normSq_mul, hR]; grind
    refine ⟨e, fun hne => ?_⟩
    have p := Cx.normSq_pos hne
    have a := h0 i
    have b' := h1 i
    have q : 0 < 1 - r i ^ 2 := by
      have := Rat.mul_pos (show 0 < 1 - r i by grind) (show 0 < 1 + r i by grind); grind
    have := Rat.mul_pos q p
    rw [e]; grind

end GlauxTheory
