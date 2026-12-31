import GlauxTheory.InverseRender
import GlauxTheory.BowedWind

/-!
# 膜・金属板・響き線・接触の 5 定理

生の打楽器とフォーリー(効果音)の物理モデルの部品が、**どんなつまみ・どんな連打でも発散しない**ことを確かめる。
`crates/glaux-dsp/src/acoustic_perc.rs` の式に対応する。

* 数はすべて有理数 `Rat`、複素数は有理数の組 `Cx`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* 固有の鳴りどうしのやりとり(定理 11.1)は**振幅**の上の回転として扱う。鳴りごとの位相の回転は振幅を変えないので
  (補題 `spin_keeps_energy`)、振幅の組のエネルギーがそのまま全体のエネルギーになる。
* 証明しているのは**式そのもの**の性質。`f32` の丸め、やりとりを何サンプルかに分けて掛ける近似(必ず証明した大きさ以下に
  なる側へ丸めている)、鳴りの高さと減り方の値、耳での自然さは対象外で、実装側のテストで測る。
-/

namespace GlauxTheory

/-! ## 準備 -/

/-- 分数 `d / (1 + d)`(`0 ≤ d`)は 0 以上 1 未満で、`d` とともに真に増える。`sat` の正の側 -/
theorem ratio_bounds {d : Rat} (h : 0 ≤ d) : 0 ≤ d / (1 + d) ∧ d / (1 + d) < 1 := by
  have hi := Rat.inv_pos.mpr (show 0 < 1 + d by grind)
  have hc := Rat.mul_inv_cancel (1 + d) (by grind)
  rw [Rat.div_def]
  generalize (1 + d)⁻¹ = w at hi hc
  exact ⟨Rat.mul_nonneg h (by grind), by grind⟩

theorem ratio_strictMono {d₁ d₂ : Rat} (h0 : 0 ≤ d₁) (h : d₁ < d₂) :
    d₁ / (1 + d₁) < d₂ / (1 + d₂) := by
  have i1 := Rat.inv_pos.mpr (show 0 < 1 + d₁ by grind)
  have i2 := Rat.inv_pos.mpr (show 0 < 1 + d₂ by grind)
  have c1 := Rat.mul_inv_cancel (1 + d₁) (by grind)
  have c2 := Rat.mul_inv_cancel (1 + d₂) (by grind)
  rw [Rat.div_def, Rat.div_def]
  generalize (1 + d₁)⁻¹ = v at i1 c1
  generalize (1 + d₂)⁻¹ = w at i2 c2
  -- d w − d' v = (d₂ − d₁) v w
  have p := Rat.mul_pos (show 0 < d₂ - d₁ by grind) (Rat.mul_pos i1 i2)
  have e1 : d₁ * v = 1 - v := by grind
  have e2 : d₂ * w = 1 - w := by grind
  have e : v - w = (d₂ - d₁) * (v * w) := by
    have a : v * ((1 + d₂) * w) = v := by rw [c2]; grind
    have b : w * ((1 + d₁) * v) = w := by rw [c1]; grind
    grind
  rw [e1, e2]
  grind

theorem ratio_mono {d₁ d₂ : Rat} (h0 : 0 ≤ d₁) (h : d₁ ≤ d₂) : d₁ / (1 + d₁) ≤ d₂ / (1 + d₂) := by
  rcases Classical.em (d₁ = d₂) with e | e
  · rw [e]; exact Rat.le_refl
  · have := ratio_strictMono h0 (show d₁ < d₂ by grind)
    grind

/-- `i` 番目だけを `a` に替えた和 -/
theorem sumTo_update (f : Nat → Rat) (a : Rat) (i : Nat) :
    ∀ n, i < n → sumTo n (fun k => if k = i then a else f k) = sumTo n f - f i + a := by
  have before : ∀ n, n ≤ i → sumTo n (fun k => if k = i then a else f k) = sumTo n f := by
    intro n hn
    exact sumTo_congr (fun k hk => by rw [ite_eq_right (by omega)])
  intro n hn
  induction n with
  | zero => omega
  | succ n ih =>
    simp only [sumTo]
    rcases Classical.em (n = i) with h | h
    · rw [before n (by omega), ite_eq_left h, h]; grind
    · rw [ih (by omega), ite_eq_right h]; grind

/-! ## 定理 11.1 -/

/-- 固有の鳴りの振幅 `x` のうち、`i` 番目(低い方)と `j` 番目(高い方)の間で、`c² + s² = 1` の回転だけやりとりする -/
def exchange (c s : Rat) (i j : Nat) (x : Nat → Rat) (k : Nat) : Rat :=
  if k = i then c * x i - s * x j else if k = j then s * x i + c * x j else x k

/-- 鳴りごとの減り `r` -/
def damped (r x : Nat → Rat) (k : Nat) : Rat := r k * x k

/-- やりとりの相手・量・減りを毎回替えながら `n` 回進めた後の振幅 -/
def shimmer (c s : Nat → Rat) (i j : Nat → Nat) (r : Nat → Nat → Rat) (x : Nat → Rat) : Nat → Nat → Rat
  | 0 => x
  | n + 1 => damped (r n) (exchange (c n) (s n) (i n) (j n) (shimmer c s i j r x n))

/-- 位相の回転(と、鳴りの高さが時刻ごとに動くこと)は、振幅のエネルギーを変えない -/
theorem spin_keeps_energy (R z : Cx) (h : R.normSq = 1) : (Cx.mul R z).normSq = z.normSq := by
  rw [Cx.normSq_mul, h]; grind

/-- どの 2 つの間でやりとりしても、全体のエネルギーはちょうど同じ -/
theorem exchange_energy {c s : Rat} (h : c ^ 2 + s ^ 2 = 1) {m i j : Nat} (hi : i < m) (hj : j < m)
    (hij : i ≠ j) (x : Nat → Rat) : energy m (exchange c s i j x) = energy m x := by
  have e : energy m (exchange c s i j x) =
      sumTo m (fun k => if k = i then (c * x i - s * x j) ^ 2 else
        (if k = j then (s * x i + c * x j) ^ 2 else x k ^ 2)) := by
    refine sumTo_congr (fun k _ => ?_)
    unfold exchange
    split
    · rfl
    · split <;> rfl
  rw [e, sumTo_update (fun k => if k = j then (s * x i + c * x j) ^ 2 else x k ^ 2) _ i m hi,
    sumTo_update (fun k => x k ^ 2) _ j m hj]
  simp only [ite_eq_right hij]
  have : (c * x i - s * x j) ^ 2 + (s * x i + c * x j) ^ 2 = (c ^ 2 + s ^ 2) * (x i ^ 2 + x j ^ 2) := by
    grind
  rw [h] at this
  unfold energy
  grind

theorem damped_sq_le {r x : Rat} (h0 : 0 ≤ r) (h1 : r < 1) :
    (r * x) ^ 2 ≤ x ^ 2 ∧ (x ≠ 0 → (r * x) ^ 2 < x ^ 2) := by
  have q : 0 < 1 - r ^ 2 := by
    have := Rat.mul_pos (show 0 < 1 - r by grind) (show 0 < 1 + r by grind); grind
  constructor
  · have := Rat.mul_nonneg (show 0 ≤ 1 - r ^ 2 by grind) (sq_nonneg x)
    grind
  · intro hx
    have := Rat.mul_pos q (sq_pos hx)
    grind

theorem damped_energy {r : Nat → Rat} (h0 : ∀ k, 0 ≤ r k) (h1 : ∀ k, r k < 1) (x : Nat → Rat) :
    ∀ m, energy m (damped r x) ≤ energy m x ∧
      ((∃ k, k < m ∧ x k ≠ 0) → energy m (damped r x) < energy m x) := by
  intro m
  induction m with
  | zero => exact ⟨Rat.le_refl, fun ⟨k, hk, _⟩ => absurd hk (by omega)⟩
  | succ m ih =>
    have ⟨a, b⟩ := damped_sq_le (x := x m) (h0 m) (h1 m)
    have ⟨p, q⟩ := ih
    unfold energy at p q ⊢
    simp only [sumTo, damped] at p q ⊢
    refine ⟨by grind, fun ⟨k, hk, hx⟩ => ?_⟩
    rcases Classical.em (k = m) with h | h
    · subst h
      have := b hx
      grind
    · have := q ⟨k, by omega, hx⟩
      grind

/-- **定理 11.1(シンバルの鳴りどうしのやりとりは、エネルギーを作らず、減衰と合わせて必ず消えていく)**

* 2 つの鳴り: 回転 `c² + s² = 1` でやりとりするだけなら、エネルギーはちょうど同じ。低い方だけが鳴っていて `s ≠ 0`・`r₂ > 0`
  なら、高い方が鳴り出す(金属のきらめき)。減り `0 ≤ r₁, r₂ < 1` を合わせると増えず、鳴っていれば真に減る
* `m` 個の鳴り: やりとりの相手・量・減りを毎回どう替えても、`n` 回後のエネルギーは最初を超えず、鳴っているかぎり毎回真に減る -/
theorem theorem_11_1_modal_exchange_passive :
    (∀ r₁ r₂ c s x y : Rat, 0 ≤ r₁ → r₁ < 1 → 0 ≤ r₂ → r₂ < 1 → c ^ 2 + s ^ 2 = 1 →
      (c * x - s * y) ^ 2 + (s * x + c * y) ^ 2 = x ^ 2 + y ^ 2 ∧
      turnV r₁ c s x y ^ 2 + turnH r₂ c s x y ^ 2 ≤ x ^ 2 + y ^ 2 ∧
      (x ≠ 0 ∨ y ≠ 0 → turnV r₁ c s x y ^ 2 + turnH r₂ c s x y ^ 2 < x ^ 2 + y ^ 2) ∧
      (x ≠ 0 → y = 0 → s ≠ 0 → r₂ ≠ 0 → turnH r₂ c s x y ≠ 0)) ∧
    (∀ (m : Nat) (c s : Nat → Rat) (i j : Nat → Nat) (r : Nat → Nat → Rat) (x : Nat → Rat),
      (∀ n, c n ^ 2 + s n ^ 2 = 1) → (∀ n, i n < m) → (∀ n, j n < m) → (∀ n, i n ≠ j n) →
      (∀ n k, 0 ≤ r n k) → (∀ n k, r n k < 1) → ∀ n,
        energy m (shimmer c s i j r x n) ≤ energy m x ∧
        energy m (shimmer c s i j r x (n + 1)) ≤ energy m (shimmer c s i j r x n) ∧
        (0 < energy m (shimmer c s i j r x n) →
          energy m (shimmer c s i j r x (n + 1)) < energy m (shimmer c s i j r x n))) := by
  refine ⟨?_, ?_⟩
  · intro r₁ r₂ c s x y a0 a1 b0 b1 h
    have e : (c * x - s * y) ^ 2 + (s * x + c * y) ^ 2 = x ^ 2 + y ^ 2 := by
      have : (c * x - s * y) ^ 2 + (s * x + c * y) ^ 2 = (c ^ 2 + s ^ 2) * (x ^ 2 + y ^ 2) := by grind
      rw [this, h]; grind
    have ⟨p1, p2⟩ := (theorem_9_1_dual_polarization_passive r₁ r₂ a0 a1 b0 b1).1 c s x y h
    have ⟨u, _⟩ := damped_sq_le (x := c * x - s * y) a0 a1
    have ⟨v, _⟩ := damped_sq_le (x := s * x + c * y) b0 b1
    refine ⟨e, ?_, p2, ?_⟩
    · unfold turnV turnH; grind
    · intro hx hy hs hr
      have : s * x ≠ 0 := by
        intro z
        rcases Rat.mul_eq_zero.mp z with z | z <;> grind
      unfold turnH
      intro z
      rcases Rat.mul_eq_zero.mp z with z | z <;> grind
  · intro m c s i j r x h hi hj hij r0 r1
    have step : ∀ n, energy m (shimmer c s i j r x (n + 1)) ≤ energy m (shimmer c s i j r x n) ∧
        (0 < energy m (shimmer c s i j r x n) →
          energy m (shimmer c s i j r x (n + 1)) < energy m (shimmer c s i j r x n)) := by
      intro n
      have e := exchange_energy (h n) (hi n) (hj n) (hij n) (shimmer c s i j r x n)
      have ⟨a, b⟩ := damped_energy (r0 n) (r1 n)
        (exchange (c n) (s n) (i n) (j n) (shimmer c s i j r x n)) m
      rw [e] at a b
      refine ⟨a, fun hp => b ?_⟩
      apply Classical.byContradiction
      intro no
      have z : energy m (exchange (c n) (s n) (i n) (j n) (shimmer c s i j r x n)) = 0 :=
        energy_zero (fun k hk => Classical.byContradiction (fun hne => no ⟨k, hk, hne⟩))
      rw [e] at z
      grind
    intro n
    refine ⟨?_, step n⟩
    induction n with
    | zero => exact Rat.le_refl
    | succ n ih => exact Rat.le_trans (step n).1 ih

/-! ## 定理 11.2 -/

/-- 膜のエネルギー `e` のときの鳴りの高さ。大きく振れるほど張りが強くなって上がり、`ω₀ + α` で頭打ちになる -/
def tensionPitch (ω₀ α e : Rat) : Rat := ω₀ + α * (e / (1 + e))

/-- **定理 11.2(強く叩いた膜は高く始まり、減るにつれて元の高さへ下りてくる)** `ω₀ > 0`・`α ≥ 0` のとき:

* エネルギー 0 ではちょうど `ω₀`
* `0 ≤ e₁ ≤ e₂` なら `ω(e₁) ≤ ω(e₂)`。`α > 0` で `e₁ < e₂` なら真に高い
* `ω₀ ≤ ω(e) ≤ ω₀ + α`。`α > 0` なら上は真に届かない(`α = 0` ではいつも `ω₀` なので、上端とちょうど等しい)
* エネルギーが減っていく列では、高さも上がらずに下りていく。`e` が毎回 `ρ < 1` 倍以下になるなら、元の高さとの差は
  `α ρⁿ e₀` 以下(必ず元の高さに落ち着く) -/
theorem theorem_11_2_tension_pitch_drop (ω₀ α : Rat) (hω : 0 < ω₀) (hα : 0 ≤ α) :
    tensionPitch ω₀ α 0 = ω₀ ∧
    (∀ e₁ e₂, 0 ≤ e₁ → e₁ ≤ e₂ → tensionPitch ω₀ α e₁ ≤ tensionPitch ω₀ α e₂) ∧
    (0 < α → ∀ e₁ e₂, 0 ≤ e₁ → e₁ < e₂ → tensionPitch ω₀ α e₁ < tensionPitch ω₀ α e₂) ∧
    (∀ e, 0 ≤ e → 0 < tensionPitch ω₀ α e ∧ ω₀ ≤ tensionPitch ω₀ α e ∧
      tensionPitch ω₀ α e ≤ ω₀ + α ∧ (0 < α → tensionPitch ω₀ α e < ω₀ + α)) ∧
    (∀ (ρ : Rat) (e : Nat → Rat), 0 ≤ ρ → ρ < 1 → (∀ n, 0 ≤ e n) → (∀ n, e (n + 1) ≤ ρ * e n) →
      ∀ n, tensionPitch ω₀ α (e (n + 1)) ≤ tensionPitch ω₀ α (e n) ∧
        tensionPitch ω₀ α (e n) - ω₀ ≤ α * (ρ ^ n * e 0)) := by
  have mono : ∀ e₁ e₂, 0 ≤ e₁ → e₁ ≤ e₂ → tensionPitch ω₀ α e₁ ≤ tensionPitch ω₀ α e₂ := by
    intro e₁ e₂ h0 h
    have := Rat.mul_le_mul_of_nonneg_left (ratio_mono h0 h) hα
    unfold tensionPitch; grind
  refine ⟨?_, mono, ?_, ?_, ?_⟩
  · unfold tensionPitch
    have : (0 : Rat) / (1 + 0) = 0 := by rw [Rat.div_def]; grind
    rw [this]; grind
  · intro ha e₁ e₂ h0 h
    have := Rat.mul_pos ha (show 0 < e₂ / (1 + e₂) - e₁ / (1 + e₁) by
      have := ratio_strictMono h0 h; grind)
    unfold tensionPitch; grind
  · intro e he
    have ⟨a, b⟩ := ratio_bounds he
    unfold tensionPitch
    generalize e / (1 + e) = t at a b
    have p := Rat.mul_nonneg hα a
    have q := Rat.mul_nonneg hα (show 0 ≤ 1 - t by grind)
    refine ⟨by grind, by grind, by grind, fun ha => ?_⟩
    have := Rat.mul_pos ha (show 0 < 1 - t by grind)
    grind
  · intro ρ e h0 h1 he hs n
    constructor
    · refine mono _ _ (he _) ?_
      have := Rat.mul_nonneg (show 0 ≤ 1 - ρ by grind) (he n)
      have := hs n
      grind
    · have g : e n ≤ ρ ^ n * e 0 := by
        induction n with
        | zero => rw [Rat.pow_zero]; grind
        | succ n ih =>
          have := Rat.mul_le_mul_of_nonneg_left ih h0
          have := hs n
          rw [Rat.pow_succ]; grind
      have hi := Rat.inv_pos.mpr (show 0 < 1 + e n by have := he n; grind)
      have hc := Rat.mul_inv_cancel (1 + e n) (by have := he n; grind)
      have k : e n / (1 + e n) ≤ e n := by
        rw [Rat.div_def]
        generalize (1 + e n)⁻¹ = w at hi hc
        have := Rat.mul_nonneg (Rat.mul_nonneg (he n) (he n)) (show 0 ≤ w by grind)
        have : e n * ((1 + e n) * w) = e n := by rw [hc]; grind
        grind
      have := Rat.mul_le_mul_of_nonneg_left (Rat.le_trans k g) hα
      unfold tensionPitch; grind

/-! ## 定理 11.3 -/

/-- 膜の振れ `x` に対する、響き線(スナッピー)の接触の強さ。`θ` より小さい振れでは触れない -/
def snareContact (θ x : Rat) : Rat :=
  let d := larger 0 (x.abs - θ)
  d / (1 + d)

/-- **定理 11.3(スネアの響き線は、小さい振れでは鳴らず、どんなに強く叩いても収まる)** `θ ≥ 0` のとき:

* `|x| ≤ θ` なら、ちょうど 0(ひとりでに鳴らない)。`θ < |x|` なら真に正
* いつでも 0 以上 1 未満
* `|x|` について減らない。`θ` を超えた所では真に増える
* 雑音 `|v| ≤ V` に掛けた音は `V` 以下で、膜が止まれば(`x = 0`)ちょうど 0 -/
theorem theorem_11_3_snare_contact_gate (θ : Rat) (hθ : 0 ≤ θ) :
    (∀ x : Rat, x.abs ≤ θ → snareContact θ x = 0) ∧
    (∀ x : Rat, θ < x.abs → 0 < snareContact θ x) ∧
    (∀ x : Rat, 0 ≤ snareContact θ x ∧ snareContact θ x < 1) ∧
    (∀ x y : Rat, x.abs ≤ y.abs → snareContact θ x ≤ snareContact θ y) ∧
    (∀ x y : Rat, θ < y.abs → x.abs < y.abs → snareContact θ x < snareContact θ y) ∧
    (∀ x v V : Rat, v.abs ≤ V → (snareContact θ x * v).abs ≤ V ∧ snareContact θ 0 * v = 0) := by
  have nn : ∀ x : Rat, 0 ≤ larger 0 (x.abs - θ) := fun x => (le_larger _ _).1
  have zero : ∀ x : Rat, x.abs ≤ θ → snareContact θ x = 0 := by
    intro x h
    have e : larger 0 (x.abs - θ) = 0 := by unfold larger; split <;> grind
    unfold snareContact
    simp only [e]
    rw [Rat.div_def]; grind
  have strict : ∀ x y : Rat, θ < y.abs → x.abs < y.abs → snareContact θ x < snareContact θ y := by
    intro x y hy h
    refine ratio_strictMono (nn x) ?_
    unfold larger; split <;> split <;> grind
  have z0 : (0 : Rat).abs = 0 := Rat.abs_zero
  refine ⟨zero, ?_, fun x => ratio_bounds (nn x), ?_, strict, ?_⟩
  · intro x h
    have := strict 0 x h (by grind)
    rw [zero 0 (by grind)] at this
    exact this
  · intro x y h
    refine ratio_mono (nn x) ?_
    unfold larger; split <;> split <;> grind
  · intro x v V hv
    have a : 0 ≤ snareContact θ x := (ratio_bounds (nn x)).1
    have b : snareContact θ x < 1 := (ratio_bounds (nn x)).2
    refine ⟨abs_mul_le ?_ hv, ?_⟩
    · rw [Rat.abs_of_nonneg a]; grind
    · rw [zero 0 (by grind)]; grind

/-! ## 定理 11.4 -/

/-- 触れている間 `n < N` は粒・擦れ・破断の力 `u n` が入り、離れた後は何も入らない -/
def touching (N : Nat) (u : Nat → Rat) (n : Nat) : Rat := if n < N then u n else 0

/-- **定理 11.4(転がり・擦れ・破断をどれだけ続けても、鳴りは収まり、離せば消える)** 力が `|u n| ≤ U`、減りが
`0 ≤ r < 1` のとき、触れる長さ `N` がどれだけ長くても:

* 1 つの鳴りの振幅は、いつまでも `U / (1 − r)` 以下
* 回りながら減る鳴り(高さは鳴りごとに違ってよい。入る強さ `β`)でも、大きさは `U β / (1 − r)` 以下
* 離れた後は、毎サンプルちょうど `r` 倍(`k` サンプル後は `rᵏ` 倍)になり、鳴っていれば真に小さくなる -/
theorem theorem_11_4_foley_contact_bounded (r U : Rat) (h0 : 0 ≤ r) (h1 : r < 1) (N : Nat)
    (u : Nat → Rat) (hu : ∀ n, (u n).abs ≤ U) :
    (∀ n, (sympathetic (fun _ => r) (touching N u) n).abs ≤ U / (1 - r)) ∧
    (∀ (R b : Cx) (β : Rat), R.normSq = 1 → 0 ≤ β → b.normSq ≤ β ^ 2 →
      ∀ n, (mode r R b (touching N u) n).normSq ≤ (U * β / (1 - r)) ^ 2) ∧
    (∀ n, N ≤ n →
      sympathetic (fun _ => r) (touching N u) (n + 1) = r * sympathetic (fun _ => r) (touching N u) n ∧
      (∀ k, sympathetic (fun _ => r) (touching N u) (n + k) =
        r ^ k * sympathetic (fun _ => r) (touching N u) n) ∧
      (sympathetic (fun _ => r) (touching N u) n ≠ 0 →
        (sympathetic (fun _ => r) (touching N u) (n + 1)).abs <
          (sympathetic (fun _ => r) (touching N u) n).abs)) := by
  have hU : 0 ≤ U := Rat.le_trans Rat.abs_nonneg (hu 0)
  have ht : ∀ n, (touching N u n).abs ≤ U := by
    intro n
    unfold touching
    split
    · exact hu n
    · rw [Rat.abs_zero]; exact hU
  have off : ∀ n, N ≤ n → touching N u n = 0 := by
    intro n hn
    unfold touching
    rw [ite_eq_right (by omega)]
  have once : ∀ n, N ≤ n → sympathetic (fun _ => r) (touching N u) (n + 1) =
      r * sympathetic (fun _ => r) (touching N u) n := by
    intro n hn
    simp only [sympathetic, off n hn]; grind
  refine ⟨sympathetic_bounded h1 (fun _ => h0) (fun _ => Rat.le_refl) ht, ?_, ?_⟩
  · intro R b β hR hβ hb
    exact mode_bounded h0 h1 hR hβ hb ht
  · intro n hn
    refine ⟨once n hn, ?_, ?_⟩
    · intro k
      induction k with
      | zero => rw [Rat.pow_zero, Nat.add_zero]; grind
      | succ k ih => rw [← Nat.add_assoc, once (n + k) (by omega), ih, Rat.pow_succ]; grind
    · exact (theorem_9_4_sympathetic_bounded r U h1).2.2 (fun _ => r) (touching N u) (fun _ => h0)
        (fun _ => Rat.le_refl) n (off n hn)

/-! ## 定理 11.5 -/

/-- **定理 11.5(連打すると前の響きに重なり、同じ音の繰り返しにならない)** 前の響きの残り `w` に新しい打撃 `u` を足すとき:

* `|w + u| ≤ |w| + |u|`。`|w| ≤ W`・`|u| ≤ U` なら `W + U` 以下
* `w ≠ 0` なら、静かな所からの 1 打 `u` とは必ず違う。減り `r > 0` で何サンプルたっても、違うまま
* 1 打が `A` 以下で、次の 1 打までに残りが `q < 1` 倍以下になるなら、何回連打しても `A / (1 − q)` 以下 -/
theorem theorem_11_5_restrike_superposition :
    (∀ w u W U : Rat, (w + u).abs ≤ w.abs + u.abs ∧
      (w.abs ≤ W → u.abs ≤ U → (w + u).abs ≤ W + U)) ∧
    (∀ w u r : Rat, w ≠ 0 → w + u ≠ u ∧ (0 < r → ∀ n : Nat, r ^ n * (w + u) ≠ r ^ n * u)) ∧
    (∀ (q A : Rat) (g a : Nat → Rat), q < 1 → (∀ n, 0 ≤ g n) → (∀ n, g n ≤ q) →
      (∀ n, (a n).abs ≤ A) → ∀ n, (sympathetic g a n).abs ≤ A / (1 - q)) := by
  refine ⟨?_, ?_, ?_⟩
  · intro w u W U
    have := abs_add_le w u
    exact ⟨this, fun a b => by grind⟩
  · intro w u r hw
    refine ⟨by grind, fun hr n h => ?_⟩
    have p := pow_pos' hr n
    have z : r ^ n * w = 0 := by grind
    rcases Rat.mul_eq_zero.mp z with z | z <;> grind
  · intro q A g a h1 g0 gq ha
    exact sympathetic_bounded h1 g0 gq ha

end GlauxTheory
