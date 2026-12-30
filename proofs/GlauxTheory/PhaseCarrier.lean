import GlauxTheory.TensorFold

/-!
# 位相の連続・倍音の同期・持続音のまとめの 5 定理

音量やフィルタがどれだけ動いても変わらない手がかり(位相の進み方・倍音どうしの位相の比・左右の位置・調波の割合)で、
伸ばしている音と弾き直し、倍音と別の音、音程のある音と雑音を見分ける方法の、代数としての正しさを確かめる。
`crates/glaux-engine/src/phase_carrier.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`、複素数は有理数の組 `Cx`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* ここで示すのは**仮定した模型の中での**厳密な性質。実際の音では、1 つのセルに複数の音が混ざる・窓の中で周波数が動く・
  デチューンやコーラスで位相が揺れる、などのために近似でしか成り立たない。各定理の説明に、置いた仮定を書く。
-/

namespace GlauxTheory

namespace Cx

/-- 共役 -/
def conj (a : Cx) : Cx := ⟨a.re, -a.im⟩

/-- 1 -/
def one : Cx := ⟨1, 0⟩

/-- 冪(倍音の次数) -/
def pow (a : Cx) : Nat → Cx
  | 0 => one
  | n + 1 => mul (pow a n) a

theorem ext' {a b : Cx} (h1 : a.re = b.re) (h2 : a.im = b.im) : a = b := by
  cases a; cases b; simp only at h1 h2; subst h1; subst h2; rfl

theorem normSq_pow_unit {R : Cx} (hR : R.normSq = 1) (h : Nat) : (pow R h).normSq = 1 := by
  induction h with
  | zero => simp only [pow, one, normSq]; grind
  | succ n ih => simp only [pow, normSq_mul, ih, hR]; grind

/-- 正の実数倍した進みの冪は、進みの冪の正の実数倍 -/
theorem pow_scale (k : Rat) (R : Cx) (h : Nat) : pow (scale k R) h = scale (k ^ h) (pow R h) := by
  induction h with
  | zero => apply ext' <;> simp only [pow, one, scale] <;> grind
  | succ n ih =>
    simp only [pow, ih]
    apply ext' <;> simp only [scale, mul] <;> grind

theorem nonZero_of_normSq_pos {a : Cx} (h : 0 < a.normSq) : a.NonZero := by
  apply Classical.byContradiction
  intro hn
  simp only [NonZero, not_or, Classical.not_not] at hn
  simp only [normSq, hn.1, hn.2] at h
  grind

end Cx

/-! ## 位相の比べ方 -/

/-- 2 つのセルの積 `z · conj w`。実部が揃い具合、虚部が位相の差 -/
def phaseProduct (z w : Cx) : Cx := Cx.mul z (Cx.conj w)

/-- 位相の予測の残差(虚部) -/
def phaseCross (z w : Cx) : Rat := (phaseProduct z w).im

/-- 位相の揃い具合(実部。大きさは掛かったまま) -/
def phaseAgree (z w : Cx) : Rat := (phaseProduct z w).re

/-- 符号つきの 2 乗(`x` について単調に増える) -/
def signedSq (x : Rat) : Rat := if 0 ≤ x then x ^ 2 else -(x ^ 2)

/-- 正規化した位相の揃い具合 `Re(z · conj w) / (|z||w|)` の、符号つきの 2 乗。平方根を使わずに有理数で書ける。
1 = 予測どおり、0 = 90 度ずれ、−1 = 逆相 -/
def phaseCoherence (z w : Cx) : Rat := signedSq (phaseAgree z w) / (z.normSq * w.normSq)

theorem phaseProduct_scale_mul (ρ : Rat) (D w : Cx) :
    phaseProduct (Cx.scale ρ (Cx.mul D w)) w = Cx.scale (ρ * w.normSq) D := by
  apply Cx.ext' <;> simp only [phaseProduct, Cx.mul, Cx.scale, Cx.conj, Cx.normSq] <;> grind

theorem phaseCross_scale_mul (ρ : Rat) (D w : Cx) :
    phaseCross (Cx.scale ρ (Cx.mul D w)) w = ρ * w.normSq * D.im := by
  unfold phaseCross; rw [phaseProduct_scale_mul]; rfl

theorem phaseAgree_scale_mul (ρ : Rat) (D w : Cx) :
    phaseAgree (Cx.scale ρ (Cx.mul D w)) w = ρ * w.normSq * D.re := by
  unfold phaseAgree; rw [phaseProduct_scale_mul]; rfl

theorem signedSq_one : signedSq 1 = 1 := by
  unfold signedSq
  rw [ite_eq_left (by grind)]; grind

theorem signedSq_mul_pos {k : Rat} (hk : 0 < k) (x : Rat) :
    signedSq (k * x) = k ^ 2 * signedSq x := by
  unfold signedSq
  by_cases hx : 0 ≤ x
  · have h1 : 0 ≤ k * x := Rat.mul_nonneg (by grind) hx
    rw [ite_eq_left h1, ite_eq_left hx]; grind
  · have h1 : ¬ 0 ≤ k * x := by
      intro h
      have h2 : 0 < k * (-x) := Rat.mul_pos hk (by grind)
      grind
    rw [ite_eq_right h1, ite_eq_right hx]; grind

/-- 予測 `w` に単位の回転 `D` と正の大きさ `ρ` が掛かったセルの揃い具合は、`ρ` と `w` によらず `D` の実部だけで決まる -/
theorem phaseCoherence_rotated {ρ : Rat} (hρ : 0 < ρ) {D w : Cx} (hD : D.normSq = 1)
    (hw : w.NonZero) :
    phaseCoherence (Cx.scale ρ (Cx.mul D w)) w = signedSq D.re := by
  have hN := Cx.normSq_pos hw
  have hk : 0 < ρ * w.normSq := Rat.mul_pos hρ hN
  unfold phaseCoherence
  rw [phaseAgree_scale_mul, signedSq_mul_pos hk, Cx.normSq_scale, Cx.normSq_mul, hD]
  have h2 : ρ ^ 2 * (1 * w.normSq) * w.normSq = (ρ * w.normSq) ^ 2 := by grind
  have h3 := sq_pos (x := ρ * w.normSq) (by grind)
  have h4 : (ρ * w.normSq) ^ 2 * ((ρ * w.normSq) ^ 2)⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
  rw [h2, Rat.div_def]
  grind

/-- 単位の回転が 1 でなければ、実部は 1 より小さい -/
theorem unit_re_lt_one {D : Cx} (hD : D.normSq = 1) (hne : D ≠ ⟨1, 0⟩) : D.re < 1 := by
  apply Classical.byContradiction
  intro h
  have h1 : 1 ≤ D.re := by grind
  have h2 := sq_nonneg D.im
  have h3 := sq_nonneg (D.re - 1)
  simp only [Cx.normSq] at hD
  have h4 : D.re = 1 := by grind
  have h5 : D.im = 0 := by
    apply Classical.byContradiction
    intro hi
    have := sq_pos hi
    grind
  exact hne (Cx.ext' h4 h5)

theorem signedSq_lt_one {x : Rat} (hx : x < 1) : signedSq x < 1 := by
  unfold signedSq
  by_cases h : 0 ≤ x
  · rw [ite_eq_left h]
    have h1 : 0 ≤ x * (1 - x) := Rat.mul_nonneg h (by grind)
    grind
  · rw [ite_eq_right h]
    have := sq_nonneg x
    grind

/-! ## 定理 2.1 -/

/-- **定理 2.1** 1 フレームで `R` だけ回る伸ばしている音は、音量・フィルタの変化 `ρ > 0` がどれだけ大きくても、
予測 `R · z₀` との位相の残差がちょうど 0、揃い具合がちょうど 1。弾き直しで位相が `D ≠ 1` だけ飛ぶと、
音量がまったく変わらなくても(`ρ = 1` を含むすべての `ρ > 0` で)揃い具合は 1 より小さく、`D.im ≠ 0` なら残差は 0 でない。

仮定: そのセルで鳴る音は 1 つで、周波数(`R`)は分かっていて動かない。弾き直しで位相が飛ぶこと(`D ≠ 1`)も仮定で、
位相を引き継いで弾き直す音源(レガート・フリーランの発振器)は、この手がかりでは見分けられない -/
theorem theorem_2_1_phase_continuity_vs_reset (R z₀ : Cx) (hR : R.normSq = 1)
    (hz : z₀.NonZero) :
    (∀ ρ : Rat, 0 < ρ →
      let z₁ := Cx.scale ρ (Cx.mul R z₀)
      phaseCross z₁ (Cx.mul R z₀) = 0 ∧
      0 < phaseAgree z₁ (Cx.mul R z₀) ∧
      phaseCoherence z₁ (Cx.mul R z₀) = 1) ∧
    (∀ (ρ : Rat) (D : Cx), 0 < ρ → D.normSq = 1 → D ≠ ⟨1, 0⟩ →
      let z₁ := Cx.scale ρ (Cx.mul D (Cx.mul R z₀))
      phaseCoherence z₁ (Cx.mul R z₀) = signedSq D.re ∧
      phaseCoherence z₁ (Cx.mul R z₀) < 1 ∧
      (D.im ≠ 0 → phaseCross z₁ (Cx.mul R z₀) ≠ 0)) := by
  have hw : 0 < (Cx.mul R z₀).normSq := by
    rw [Cx.normSq_mul, hR]
    have := Cx.normSq_pos hz
    grind
  have hwn := Cx.nonZero_of_normSq_pos hw
  generalize Cx.mul R z₀ = w at hw hwn ⊢
  refine ⟨?_, ?_⟩
  · intro ρ hρ
    have hone : Cx.scale ρ w = Cx.scale ρ (Cx.mul Cx.one w) := by
      apply Cx.ext' <;> simp only [Cx.scale, Cx.mul, Cx.one] <;> grind
    have hk := Rat.mul_pos hρ hw
    simp only [hone]
    refine ⟨?_, ?_, ?_⟩
    · rw [phaseCross_scale_mul]; simp only [Cx.one]; grind
    · rw [phaseAgree_scale_mul]; simp only [Cx.one]; grind
    · rw [phaseCoherence_rotated hρ (by simp only [Cx.normSq, Cx.one]; grind) hwn]
      exact signedSq_one
  · intro ρ D hρ hD hne
    have hc := phaseCoherence_rotated hρ hD hwn
    refine ⟨hc, ?_, ?_⟩
    · simp only [hc]
      exact signedSq_lt_one (unit_re_lt_one hD hne)
    · intro him h0
      rw [phaseCross_scale_mul] at h0
      have hk := Rat.mul_pos hρ hw
      rcases Rat.mul_eq_zero.mp h0 with h | h
      · grind
      · exact him h

/-! ## 定理 2.2 -/

/-- 前のフレームからの進み `z₁ · conj z₀`(観測だけから求まる) -/
def advance (z₀ z₁ : Cx) : Cx := phaseProduct z₁ z₀

theorem advance_carrier (a : Rat) (R z : Cx) :
    advance z (Cx.scale a (Cx.mul R z)) = Cx.scale (a * z.normSq) R :=
  phaseProduct_scale_mul a R z

/-- **定理 2.2** 基音が 1 フレームで `R`、第 `h` 倍音が `R^h` だけ回る音に、フレームごとに勝手に変わる正のゲイン
(ワブルのフィルタ)`a₁`・`aₕ` が別々に掛かっても、「観測した基音の進みの `h` 乗」と「観測した第 `h` 倍音の進み」の
位相の差はちょうど 0 で、揃い具合もちょうど 1。

仮定: 倍音が基音の整数倍の周波数で、それぞれのセルに 1 つの音しか入っていない(ベル・ピアノの弦の非調波、
2 つの発振器をずらしたユニゾンでは崩れる) -/
theorem theorem_2_2_harmonic_phase_lock (R z₁ zₕ : Cx) (h : Nat) (hR : R.normSq = 1)
    (h₁ : z₁.NonZero) (hₕ : zₕ.NonZero) (a₁ aₕ : Rat) (ha₁ : 0 < a₁) (haₕ : 0 < aₕ) :
    let base := advance z₁ (Cx.scale a₁ (Cx.mul R z₁))
    let upper := advance zₕ (Cx.scale aₕ (Cx.mul (Cx.pow R h) zₕ))
    phaseCross upper (Cx.pow base h) = 0 ∧
    0 < phaseAgree upper (Cx.pow base h) ∧
    phaseCoherence upper (Cx.pow base h) = 1 := by
  simp only [advance_carrier, Cx.pow_scale]
  have hu := Cx.normSq_pow_unit hR h
  have hk : 0 < (a₁ * z₁.normSq) ^ h := Rat.pow_pos (Rat.mul_pos ha₁ (Cx.normSq_pos h₁))
  have hm : 0 < aₕ * zₕ.normSq := Rat.mul_pos haₕ (Cx.normSq_pos hₕ)
  generalize (a₁ * z₁.normSq) ^ h = k at hk ⊢
  generalize aₕ * zₕ.normSq = m at hm ⊢
  generalize Cx.pow R h = U at hu ⊢
  have hkm := Rat.mul_pos hm hk
  have hp : phaseProduct (Cx.scale m U) (Cx.scale k U) = ⟨m * k, 0⟩ := by
    simp only [Cx.normSq] at hu
    apply Cx.ext' <;> simp only [phaseProduct, Cx.mul, Cx.scale, Cx.conj] <;> grind
  refine ⟨by simp only [phaseCross, hp], by simp only [phaseAgree, hp]; exact hkm, ?_⟩
  simp only [phaseCoherence, phaseAgree, hp, Cx.normSq_scale, hu, signedSq]
  rw [ite_eq_left (by grind)]
  have h1 : m ^ 2 * 1 * (k ^ 2 * 1) = (m * k) ^ 2 := by grind
  rw [h1, Rat.div_def]
  exact Rat.mul_inv_cancel _ (by have := sq_pos (x := m * k) (by grind); grind)

/-! ## 定理 2.3 -/

/-- 親の音源の部分音 1 つの、片方の側のセル: パン `p` × フィルタ `a` × 音源の大きさ `s` × 位相 `u` -/
def partial_ (p a s : Rat) (u : Cx) : Cx := Cx.scale p (Cx.scale (a * s) u)

/-- **定理 2.3** 親の音源の倍音は、必ず次の 3 つを満たす。逆に、1 つでも満たさない候補は、この親の倍音ではない(必要条件)。

* (a) 左右の位置が、基音とちょうど同じ(フィルタによらない)
* (b) 親が無音なら、倍音も左右ともちょうど無音
* (c) 位相の進みが、基音の進みのちょうど `h` 乗と揃う(左側のセルで示す。右側も同じ)

仮定は定理 1.4・2.2 と同じ。**十分条件ではない**: 同じ位置で、同じ時に、位相まで揃って重なる本物のオクターブの音は、
この 3 つだけでは倍音と見分けられない -/
theorem theorem_2_3_harmonic_ghost_necessary (pL pR : Rat) (hL : pL ≠ 0)
    (R u₁ uₕ : Cx) (h : Nat) (hR : R.normSq = 1) (h₁ : u₁.NonZero) (hₕ : uₕ.NonZero)
    (a₁ aₕ b₁ bₕ : Rat) (ha₁ : 0 < a₁) (haₕ : 0 < aₕ) (hb₁ : 0 < b₁) (hbₕ : 0 < bₕ) :
    (∀ s : Rat, s ≠ 0 →
      panIndex (partial_ pL aₕ s uₕ).normSq (partial_ pR aₕ s uₕ).normSq =
        panIndex (partial_ pL a₁ s u₁).normSq (partial_ pR a₁ s u₁).normSq) ∧
    (∀ s : Rat, s = 0 →
      (partial_ pL aₕ s uₕ).normSq = 0 ∧ (partial_ pR aₕ s uₕ).normSq = 0) ∧
    (∀ s s' : Rat, 0 < s → 0 < s' →
      let base := advance (partial_ pL a₁ s u₁) (partial_ pL b₁ s' (Cx.mul R u₁))
      let upper := advance (partial_ pL aₕ s uₕ) (partial_ pL bₕ s' (Cx.mul (Cx.pow R h) uₕ))
      phaseCross upper (Cx.pow base h) = 0 ∧
      0 < phaseAgree upper (Cx.pow base h) ∧
      phaseCoherence upper (Cx.pow base h) = 1) := by
  refine ⟨?_, ?_, ?_⟩
  · intro s hs
    have key : ∀ (a : Rat) (u : Cx), 0 < a → u.NonZero →
        panIndex (partial_ pL a s u).normSq (partial_ pR a s u).normSq =
          panIndex (pL ^ 2) (pR ^ 2) := by
      intro a u ha hu
      simp only [partial_, Cx.normSq_scale]
      apply panIndex_scale
      have h1 : a * s ≠ 0 := by
        intro h0
        rcases Rat.mul_eq_zero.mp h0 with h | h
        · grind
        · exact hs h
      have := Rat.mul_pos (sq_pos h1) (Cx.normSq_pos hu)
      grind
    rw [key aₕ uₕ haₕ hₕ, key a₁ u₁ ha₁ h₁]
  · intro s hs
    subst hs
    simp only [partial_, Cx.normSq_scale]
    constructor <;> grind
  · intro s s' hs hs'
    -- フレームの間の大きさの比 `b s' / (a s)` を 1 つのゲインとみなせば、定理 2.2 になる
    have key : ∀ (a b : Rat) (Q u : Cx), 0 < a →
        partial_ pL b s' (Cx.mul Q u) =
          Cx.scale (b * s' / (a * s)) (Cx.mul Q (partial_ pL a s u)) := by
      intro a b Q u ha
      have h1 : a * s * (a * s)⁻¹ = 1 :=
        Rat.mul_inv_cancel _ (by have := Rat.mul_pos ha hs; grind)
      apply Cx.ext' <;> simp only [partial_, Cx.scale, Cx.mul, Rat.div_def] <;> grind
    have hnz : ∀ (a : Rat) (u : Cx), 0 < a → u.NonZero → (partial_ pL a s u).NonZero := by
      intro a u ha hu
      apply Cx.nonZero_of_normSq_pos
      simp only [partial_, Cx.normSq_scale]
      exact Rat.mul_pos (sq_pos hL)
        (Rat.mul_pos (sq_pos (by have := Rat.mul_pos ha hs; grind)) (Cx.normSq_pos hu))
    have hq : ∀ a b : Rat, 0 < a → 0 < b → 0 < b * s' / (a * s) := by
      intro a b ha hb
      rw [Rat.div_def]
      exact Rat.mul_pos (Rat.mul_pos hb hs') (Rat.inv_pos.mpr (Rat.mul_pos ha hs))
    simp only [key a₁ b₁ R u₁ ha₁, key aₕ bₕ (Cx.pow R h) uₕ haₕ]
    exact theorem_2_2_harmonic_phase_lock R _ _ h hR (hnz a₁ u₁ ha₁ h₁) (hnz aₕ uₕ haₕ hₕ)
      _ _ (hq a₁ b₁ ha₁ hb₁) (hq aₕ bₕ haₕ hbₕ)

/-! ## 定理 2.4 -/

/-- 変調の軌道つきの音符。`amp t`・`tilt t` は、音符の頭から `t` フレーム目の大きさとスペクトルの傾き -/
structure ModNote where
  pitch : Nat
  start : Nat
  len : Nat
  amp : Nat → Rat
  tilt : Nat → Rat

/-- 音符 1 つが作るエネルギー: 高さ `p`・フレーム `t`・倍音 `h` で `amp · tilt^h` -/
def renderNote (n : ModNote) (p t h : Nat) : Rat :=
  if p = n.pitch ∧ n.start ≤ t ∧ t < n.start + n.len then
    n.amp (t - n.start) * n.tilt (t - n.start) ^ h
  else 0

/-- 音符の並びが作るエネルギー(重なれば足す) -/
def renderAll : List ModNote → Nat → Nat → Nat → Rat
  | [], _, _, _ => 0
  | n :: l, p, t, h => renderNote n p t h + renderAll l p t h

/-- 途切れずに続く 2 つの区間を 1 つの音符にまとめる(軌道はそのままつなぐ) -/
def join (a b : ModNote) : ModNote where
  pitch := a.pitch
  start := a.start
  len := a.len + b.len
  amp := fun t => if t < a.len then a.amp t else b.amp (t - a.len)
  tilt := fun t => if t < a.len then a.tilt t else b.tilt (t - a.len)

/-- `a` の後に、同じ高さの区間 `l` が途切れずに続いている -/
def Contiguous : ModNote → List ModNote → Prop
  | _, [] => True
  | a, b :: l => b.pitch = a.pitch ∧ b.start = a.start + a.len ∧ Contiguous b l

/-- 続いている区間を、頭から順に 1 つの音符へまとめる -/
def joinAll : ModNote → List ModNote → ModNote
  | a, [] => a
  | a, b :: l => joinAll (join a b) l

theorem renderNote_in {n : ModNote} {p t : Nat} (h : Nat)
    (c : p = n.pitch ∧ n.start ≤ t ∧ t < n.start + n.len) :
    renderNote n p t h = n.amp (t - n.start) * n.tilt (t - n.start) ^ h := by
  unfold renderNote; exact ite_eq_left c

theorem renderNote_out {n : ModNote} {p t : Nat} (h : Nat)
    (c : ¬ (p = n.pitch ∧ n.start ≤ t ∧ t < n.start + n.len)) : renderNote n p t h = 0 := by
  unfold renderNote; exact ite_eq_right c

theorem render_join (a b : ModNote) (hp : b.pitch = a.pitch) (hs : b.start = a.start + a.len)
    (p t h : Nat) :
    renderNote (join a b) p t h = renderNote a p t h + renderNote b p t h := by
  have j1 : (join a b).pitch = a.pitch := rfl
  have j2 : (join a b).start = a.start := rfl
  have j3 : (join a b).len = a.len + b.len := rfl
  by_cases ha : p = a.pitch ∧ a.start ≤ t ∧ t < a.start + a.len
  · -- 前の区間の中
    have hj : p = (join a b).pitch ∧ (join a b).start ≤ t ∧
        t < (join a b).start + (join a b).len := by omega
    have hb : ¬ (p = b.pitch ∧ b.start ≤ t ∧ t < b.start + b.len) := by omega
    have hi : t - a.start < a.len := by omega
    have e1 : (join a b).amp (t - a.start) = a.amp (t - a.start) := ite_eq_left hi
    have e2 : (join a b).tilt (t - a.start) = a.tilt (t - a.start) := ite_eq_left hi
    rw [renderNote_in h hj, renderNote_in h ha, renderNote_out h hb, j2, e1, e2]
    grind
  · by_cases hb : p = b.pitch ∧ b.start ≤ t ∧ t < b.start + b.len
    · -- 後の区間の中
      have hj : p = (join a b).pitch ∧ (join a b).start ≤ t ∧
          t < (join a b).start + (join a b).len := by omega
      have hi : ¬ t - a.start < a.len := by omega
      have hk : t - a.start - a.len = t - b.start := by omega
      have e1 : (join a b).amp (t - a.start) = b.amp (t - b.start) := by
        rw [← hk]; exact ite_eq_right hi
      have e2 : (join a b).tilt (t - a.start) = b.tilt (t - b.start) := by
        rw [← hk]; exact ite_eq_right hi
      rw [renderNote_in h hj, renderNote_out h ha, renderNote_in h hb, j2, e1, e2]
      grind
    · -- どちらの外でもある
      have hj : ¬ (p = (join a b).pitch ∧ (join a b).start ≤ t ∧
          t < (join a b).start + (join a b).len) := by omega
      rw [renderNote_out h hj, renderNote_out h ha, renderNote_out h hb]
      grind

theorem contiguous_join (a b : ModNote) (l : List ModNote) (hp : b.pitch = a.pitch)
    (hs : b.start = a.start + a.len) (h : Contiguous b l) : Contiguous (join a b) l := by
  cases l with
  | nil => trivial
  | cons c l =>
    obtain ⟨h1, h2, h3⟩ := h
    refine ⟨?_, ?_, h3⟩
    · simp only [join]; omega
    · simp only [join]; omega

theorem render_joinAll (l : List ModNote) : ∀ (a : ModNote), Contiguous a l →
    ∀ p t h, renderNote (joinAll a l) p t h = renderAll (a :: l) p t h := by
  induction l with
  | nil => intro a _ p t h; simp only [joinAll, renderAll]; grind
  | cons b l ih =>
    intro a hc p t h
    obtain ⟨hp, hs, hc⟩ := hc
    simp only [joinAll]
    rw [ih _ (contiguous_join a b l hp hs hc)]
    simp only [renderAll]
    rw [render_join a b hp hs]
    grind

/-- 2 つの描き出しの差の 2 乗の和(フレーム `T`・倍音 `H` まで) -/
def renderError (x y : List ModNote) (p T H : Nat) : Rat :=
  sumTo T (fun t => sumTo H (fun h => (renderAll x p t h - renderAll y p t h) ^ 2))

theorem sumTo_zero (n : Nat) : sumTo n (fun _ => 0) = 0 := by
  induction n with
  | zero => rfl
  | succ n ih => simp only [sumTo, ih]; grind

/-- **定理 2.4** 途切れずに続く同じ高さの `N = 1 + l.length` 個の区間を、軌道つきの 1 つの音符にまとめても、
どの高さ・フレーム・倍音のエネルギーも変わらず、誤差はちょうど 0。音符の数は `N` から 1 に減る(`N ≥ 2` なら必ず減る)。

仮定: 区間がすき間なく続き、本当に 1 つの音であること(定理 2.1 で確かめる側)。本物の弾き直しをまとめても
エネルギーの誤差は 0 のままなので、**この定理は「まとめてよいか」の判断の根拠にはならない**。
軌道をフレームごとに持つので、減るのは音符の数で、値の数ではない -/
theorem theorem_2_4_carrier_modulation_lossless (a : ModNote) (l : List ModNote)
    (hc : Contiguous a l) :
    (∀ p t h, renderAll [joinAll a l] p t h = renderAll (a :: l) p t h) ∧
    (∀ p T H, renderError [joinAll a l] (a :: l) p T H = 0) ∧
    [joinAll a l].length = 1 ∧
    [joinAll a l].length ≤ (a :: l).length ∧
    (2 ≤ (a :: l).length → [joinAll a l].length < (a :: l).length) := by
  have key : ∀ p t h, renderAll [joinAll a l] p t h = renderAll (a :: l) p t h := by
    intro p t h
    rw [← render_joinAll l a hc p t h]
    simp only [renderAll]
    grind
  refine ⟨key, ?_, rfl, ?_, ?_⟩
  · intro p T H
    unfold renderError
    rw [← sumTo_zero T]
    apply sumTo_congr
    intro t _
    rw [← sumTo_zero H]
    apply sumTo_congr
    intro h _
    rw [key]
    grind
  · simp only [List.length_cons, List.length_nil]; omega
  · simp only [List.length_cons, List.length_nil]; omega

/-! ## 定理 2.5 -/

/-- 調波の割合: 倍音の位置の和 / (倍音の位置の和 + 倍音の間の和) -/
def harmonicity (H : Nat) (harm inter : Nat → Rat) : Rat :=
  sumTo H harm / (sumTo H harm + sumTo H inter)

theorem sumTo_const_pos {H : Nat} (hH : 1 ≤ H) {c : Rat} (hc : 0 < c) :
    0 < sumTo H (fun _ => c) := by
  induction H with
  | zero => omega
  | succ n ih =>
    simp only [sumTo]
    rcases Nat.eq_zero_or_pos n with h | h
    · subst h; simp only [sumTo]; grind
    · have := ih h; grind

/-- **定理 2.5** 倍音の間に何も無い音の調波の割合はちょうど 1、すべての位置が同じ大きさの雑音ではちょうど 1/2。

仮定: 倍音の位置と間の位置を同じ数だけ見る。倍音の位置に少しでもエネルギーがある。
雑音の 1/2 は平均の値で、1 フレームだけでは 1/2 の周りに散る。密な和音では、ほかの音の倍音が間に入って下がる -/
theorem theorem_2_5_harmonicity_separation (H : Nat) (hH : 1 ≤ H) :
    (∀ harm inter : Nat → Rat, 0 < sumTo H harm → (∀ i, i < H → inter i = 0) →
      harmonicity H harm inter = 1) ∧
    (∀ c : Rat, 0 < c →
      harmonicity H (fun _ => c) (fun _ => c) = 1 / 2 ∧
      harmonicity H (fun _ => c) (fun _ => c) < 1) := by
  refine ⟨?_, ?_⟩
  · intro harm inter hpos h0
    have h1 : sumTo H inter = 0 := by rw [← sumTo_zero H]; exact sumTo_congr h0
    unfold harmonicity
    rw [h1, Rat.add_zero, Rat.div_def]
    exact Rat.mul_inv_cancel _ (by grind)
  · intro c hc
    have hs := sumTo_const_pos hH hc
    have h1 : harmonicity H (fun _ => c) (fun _ => c) = 1 / 2 := by
      unfold harmonicity
      generalize sumTo H (fun _ => c) = E at hs ⊢
      have h2 : E * E⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
      have h3 : E + E = 2 * E := by grind
      rw [h3, Rat.div_def, Rat.inv_mul_rev]
      grind
    exact ⟨h1, by rw [h1]; grind⟩

end GlauxTheory
