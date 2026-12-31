import GlauxTheory.TensorFold

/-!
# 録音スタジオとマイクの収音の 5 定理

部屋の壁の反射・マイクの指向性・近接効果・ステレオの立て方・プリアンプの飽和が、**どんなつまみでも発散せず、
仕様どおりの極性・距離の向き・モノラル互換を持つ**ことを確かめる。
`crates/glaux-dsp/src/studio_mic.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* 証明しているのは**式そのもの**の性質。実装は `f32` で計算するので、丸めの大きさ(1 サンプルあたり 10⁻⁷ 程度)は
  ここでは扱わない。カプセルの周波数特性(SVF)・小数の遅延の補間も対象外で、それらは実装側のテストで測る。
-/

namespace GlauxTheory

/-! ## 準備(絶対値) -/

theorem abs_le_iff {x b : Rat} : x.abs ≤ b ↔ -b ≤ x ∧ x ≤ b := by
  unfold Rat.abs
  split <;> constructor <;> intro h <;> grind

theorem abs_lt_iff {x b : Rat} : x.abs < b ↔ -b < x ∧ x < b := by
  unfold Rat.abs
  split <;> constructor <;> intro h <;> grind

theorem abs_mul_of_nonneg {a : Rat} (ha : 0 ≤ a) (x : Rat) : (a * x).abs = a * x.abs := by
  rcases Rat.le_total (a := 0) (b := x) with h | h
  · rw [Rat.abs_of_nonneg h, Rat.abs_of_nonneg (Rat.mul_nonneg ha h)]
  · have h1 := Rat.mul_nonneg ha (show 0 ≤ -x by grind)
    rw [Rat.abs_of_nonpos h, Rat.abs_of_nonpos (by grind)]
    grind

/-- 大きさ 1 以下のものを掛けても、`B` 以下のまま -/
theorem abs_mul_le {r y B : Rat} (hr : r.abs ≤ 1) (hy : y.abs ≤ B) : (r * y).abs ≤ B := by
  rw [abs_le_iff] at hr hy ⊢
  rcases Rat.le_total (a := 0) (b := r) with h | h
  · have h1 := Rat.mul_nonneg h (show 0 ≤ B - y by grind)
    have h2 := Rat.mul_nonneg h (show 0 ≤ B + y by grind)
    have h3 := Rat.mul_nonneg (show 0 ≤ 1 - r by grind) (show 0 ≤ B by grind)
    constructor <;> grind
  · have h1 := Rat.mul_nonneg (show 0 ≤ -r by grind) (show 0 ≤ B - y by grind)
    have h2 := Rat.mul_nonneg (show 0 ≤ -r by grind) (show 0 ≤ B + y by grind)
    have h3 := Rat.mul_nonneg (show 0 ≤ 1 + r by grind) (show 0 ≤ B by grind)
    constructor <;> grind

/-! ## 定理 8.1 -/

/-- 壁の吸音(1 次ローパス)を通した、時刻 `n` の値。`a` が大きいほど高い音を吸う壁 -/
def wallFilter (a y₀ : Rat) (x : Nat → Rat) : Nat → Rat
  | 0 => y₀
  | n + 1 => (1 - a) * x n + a * wallFilter a y₀ x n

/-- 反射(タップ)の集まりの出力。`g i` は距離による減衰、`r i` は壁の反射率、`d i` は届くまでの遅れ -/
def tapSum (m : Nat) (g r : Nat → Rat) (d : Nat → Nat) (y : Nat → Nat → Rat) (n : Nat) : Rat :=
  sumTo m (fun i => g i * (r i * y i (n - d i)))

theorem wallFilter_bounded {a y₀ B : Rat} {x : Nat → Rat} (h0 : 0 ≤ a) (h1 : a < 1)
    (hy : y₀.abs ≤ B) (hx : ∀ n, (x n).abs ≤ B) : ∀ n, (wallFilter a y₀ x n).abs ≤ B := by
  intro n
  induction n with
  | zero => exact hy
  | succ n ih =>
    have hx' := hx n
    rw [abs_le_iff] at ih hx' ⊢
    have p1 := Rat.mul_nonneg (show 0 ≤ 1 - a by grind) (show 0 ≤ B - x n by grind)
    have p2 := Rat.mul_nonneg (show 0 ≤ 1 - a by grind) (show 0 ≤ B + x n by grind)
    have p3 := Rat.mul_nonneg h0 (show 0 ≤ B - wallFilter a y₀ x n by grind)
    have p4 := Rat.mul_nonneg h0 (show 0 ≤ B + wallFilter a y₀ x n by grind)
    simp only [wallFilter]
    constructor <;> grind

/-- **定理 8.1(壁の反射は発散しない)** 吸音の係数 `0 ≤ a < 1`、反射率 `|r i| ≤ 1`、減衰 `g i ≥ 0` のとき:

* 入力と初期状態が `B` 以下なら、吸音フィルタの出力はいつまでも `B` 以下
* それを何本重ねても、出力は `(g の合計) × B` 以下(遅れの長さ・向きによらない)
* 入力が途切れると、フィルタの中の大きさは毎サンプルちょうど `a` 倍に減り、増えることは無い

鏡像の反射は入力から出口へ流れるだけで輪(帰還)を持たないので、これが反射の音全体の上限になる。
部屋の残り(輪を持つ 8 本の線)が 1 周でエネルギーを増やさないことは `late_field_passive` -/
theorem theorem_8_1_wall_reflection_passive (a y₀ B : Rat) (x : Nat → Rat) (h0 : 0 ≤ a) (h1 : a < 1)
    (hy : y₀.abs ≤ B) (hx : ∀ n, (x n).abs ≤ B) :
    (∀ n, (wallFilter a y₀ x n).abs ≤ B) ∧
    (∀ (m : Nat) (g r : Nat → Rat) (d : Nat → Nat), (∀ i, i < m → 0 ≤ g i) →
      (∀ i, i < m → (r i).abs ≤ 1) →
      ∀ n, (tapSum m g r d (fun _ => wallFilter a y₀ x) n).abs ≤ sumTo m g * B) ∧
    (∀ n, x n = 0 → (wallFilter a y₀ x (n + 1)).abs = a * (wallFilter a y₀ x n).abs ∧
      (wallFilter a y₀ x (n + 1)).abs ≤ (wallFilter a y₀ x n).abs) := by
  have hb := wallFilter_bounded h0 h1 hy hx
  refine ⟨hb, ?_, ?_⟩
  · intro m g r d hg hr n
    unfold tapSum
    induction m with
    | zero => simp only [sumTo]; rw [Rat.abs_zero]; grind
    | succ m ih =>
      have ih' := ih (fun i hi => hg i (Nat.lt_succ_of_lt hi)) (fun i hi => hr i (Nat.lt_succ_of_lt hi))
      have t := abs_mul_le (hr m (Nat.lt_succ_self m)) (hb (n - d m))
      have hgm := hg m (Nat.lt_succ_self m)
      simp only [sumTo]
      rw [abs_le_iff] at ih' t ⊢
      have q1 := Rat.mul_nonneg hgm (show 0 ≤ B - r m * wallFilter a y₀ x (n - d m) by grind)
      have q2 := Rat.mul_nonneg hgm (show 0 ≤ B + r m * wallFilter a y₀ x (n - d m) by grind)
      constructor <;> grind
  · intro n hn
    have e : wallFilter a y₀ x (n + 1) = a * wallFilter a y₀ x n := by
      simp only [wallFilter, hn]; grind
    have habs := abs_mul_of_nonneg h0 (wallFilter a y₀ x n)
    rw [e, habs]
    refine ⟨rfl, ?_⟩
    have := Rat.mul_nonneg (show 0 ≤ 1 - a by grind) (Rat.abs_nonneg (x := wallFilter a y₀ x n))
    grind

theorem sumTo_shift_sq (x : Nat → Rat) (c : Rat) (n : Nat) :
    sumTo n (fun i => (x i - c) ^ 2) = sumTo n (fun i => x i ^ 2) - 2 * c * sumTo n x + n * c ^ 2 := by
  induction n with
  | zero => simp only [sumTo]; grind
  | succ n ih =>
    have e : ((n + 1 : Nat) : Rat) = (n : Rat) + 1 := Rat.natCast_add _ _
    simp only [sumTo, ih, e]; grind

/-- 部屋の残りの 1 周: `n` 本の線をハウスホルダーで混ぜても(`x i - (2 / n) × 合計`)エネルギーはちょうど同じで、
線ごとに 1 以下の `g i` を掛けた後は増えない -/
theorem late_field_passive (n : Nat) (hn : 0 < n) (x g : Nat → Rat) (hg : ∀ i, (g i).abs ≤ 1) :
    sumTo n (fun i => (x i - 2 / n * sumTo n x) ^ 2) = sumTo n (fun i => x i ^ 2) ∧
    sumTo n (fun i => (g i * x i) ^ 2) ≤ sumTo n (fun i => x i ^ 2) := by
  constructor
  · have hp : (0 : Rat) < n := Rat.natCast_pos.mpr hn
    have hi : (n : Rat) * (n : Rat)⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
    rw [sumTo_shift_sq, Rat.div_def]
    generalize sumTo n x = S
    generalize (n : Rat)⁻¹ = w at hi
    generalize (n : Rat) = m at hi
    have : m * (2 * w * S) ^ 2 = 4 * (m * w) * (w * S ^ 2) := by grind
    rw [this, hi]; grind
  · clear hn
    induction n with
    | zero => simp only [sumTo]; exact Rat.le_refl
    | succ n ih =>
      have h := abs_le_iff.mp (hg n)
      have p := Rat.mul_nonneg (show 0 ≤ 1 - g n by grind) (show 0 ≤ 1 + g n by grind)
      have q : 0 ≤ x n ^ 2 := by
        rcases Rat.le_total (a := 0) (b := x n) with k | k
        · have := Rat.mul_nonneg k k; grind
        · have := Rat.mul_nonneg (show 0 ≤ -x n by grind) (show 0 ≤ -x n by grind); grind
      have r := Rat.mul_nonneg p q
      simp only [sumTo]
      grind

/-! ## 定理 8.2 -/

/-- 1 次の指向性の利得。`α` は指向性(0 = 無指向、1/2 = 単一指向、1 = 双指向)、`c` は正面からの角度の余弦 -/
def polarGain (α c : Rat) : Rat := (1 - α) + α * c

/-- **定理 8.2(指向性は 1 を超えず、3 つの型の極性は厳密)** `0 ≤ α ≤ 1`、`-1 ≤ c ≤ 1` なら `|利得| ≤ 1`。さらに:

* 無指向(`α = 0`): どの角度でも 1
* 単一指向(`α = 1/2`): 正面 1、真後ろはちょうど 0
* 双指向(`α = 1`): 正面 1、真横はちょうど 0、真後ろは -1(逆相) -/
theorem theorem_8_2_polar_pattern_exact :
    (∀ α c : Rat, 0 ≤ α → α ≤ 1 → -1 ≤ c → c ≤ 1 → (polarGain α c).abs ≤ 1) ∧
    (∀ c : Rat, polarGain 0 c = 1) ∧
    (polarGain (1 / 2) 1 = 1 ∧ polarGain (1 / 2) (-1) = 0) ∧
    (polarGain 1 1 = 1 ∧ polarGain 1 0 = 0 ∧ polarGain 1 (-1) = -1) := by
  refine ⟨?_, ?_, ⟨?_, ?_⟩, ?_, ?_, ?_⟩
  · intro α c h0 h1 hc0 hc1
    have p1 := Rat.mul_nonneg h0 (show 0 ≤ 1 - c by grind)
    have p2 := Rat.mul_nonneg h0 (show 0 ≤ 1 + c by grind)
    rw [abs_le_iff]
    unfold polarGain
    constructor <;> grind
  all_goals (try intro c); unfold polarGain; grind

/-! ## 定理 8.3 -/

/-- 近接効果で低域が持ち上がる量。`r` は音源までの距離、`r₀` は 0 で割らないための定数 -/
def proxGain (r₀ α r : Rat) : Rat := α / (r + r₀)

/-- **定理 8.3(近接効果は近いほど強く、無指向では起きない)** `r₀ > 0` のとき:

* 無指向(`α = 0`)では、どの距離でもちょうど 0
* 指向性のあるマイク(`α > 0`)では、`0 < r₁ < r₂` なら `r₁` の方が真に大きく、どちらも正 -/
theorem theorem_8_3_proximity_monotone (r₀ : Rat) (h0 : 0 < r₀) :
    (∀ r : Rat, proxGain r₀ 0 r = 0) ∧
    (∀ α r₁ r₂ : Rat, 0 < α → 0 < r₁ → r₁ < r₂ →
      proxGain r₀ α r₂ < proxGain r₀ α r₁ ∧ 0 < proxGain r₀ α r₂) := by
  constructor
  · intro r; unfold proxGain; rw [Rat.div_def]; grind
  · intro α r₁ r₂ hα h1 h12
    have p1 : 0 < r₁ + r₀ := by grind
    have p2 : 0 < r₂ + r₀ := by grind
    have i1 := Rat.inv_pos.mpr p1
    have i2 := Rat.inv_pos.mpr p2
    have c1 := Rat.mul_inv_cancel (r₁ + r₀) (by grind)
    have c2 := Rat.mul_inv_cancel (r₂ + r₀) (by grind)
    unfold proxGain
    rw [Rat.div_def, Rat.div_def]
    generalize (r₁ + r₀)⁻¹ = u at i1 c1 ⊢
    generalize (r₂ + r₀)⁻¹ = v at i2 c2 ⊢
    -- 逆数の差 = 距離の差 × 2 つの逆数
    have e : u - v = (r₂ - r₁) * (u * v) := by
      have e1 : u * ((r₂ + r₀) * v) = u := by rw [c2]; grind
      have e2 : v * ((r₁ + r₀) * u) = v := by rw [c1]; grind
      grind
    have huv : 0 < u - v := by
      rw [e]; exact Rat.mul_pos (by grind) (Rat.mul_pos i1 i2)
    have := Rat.mul_pos hα huv
    exact ⟨by grind, Rat.mul_pos hα i2⟩

/-! ## 定理 8.4 -/

/-- 左右対称に開いた 2 本の同じ場所のマイク(XY)。左は `(-e, f)`、右は `(e, f)` を向き、音源は `(p, q)` の方向 -/
def xyLeft (α e f p q s : Rat) : Rat := polarGain α (-e * p + f * q) * s
def xyRight (α e f p q s : Rat) : Rat := polarGain α (e * p + f * q) * s

/-- M/S の復号 -/
def msLeft (w m s : Rat) : Rat := m + w * s
def msRight (w m s : Rat) : Rat := m - w * s

/-- **定理 8.4(XY と M/S はモノラルにしても痩せない)**

* XY: 正面の音源(`p = 0`)では左右がちょうど同じ。単一指向までの指向性(`α ≤ 1/2`)なら、**どの方向の音源でも**
  左右の符号がそろい、`|L + R| = |L| + |R|`(足しても打ち消しが起きない)
* M/S: どんな幅 `w` でも `(L + R) / 2 = M`(モノラルにすると真ん中のマイクそのもの)。
  `w = 1` では `(L² + R²) / 2 = M² + S²`(大きさが保たれる)

XY の主張は、2 本が**同じ場所**にあって届く時刻の差が無いことに頼る。離して置く立て方(ORTF・AB)では、
モノラルにすると周波数によって打ち消しが起きうる -/
theorem theorem_8_4_coincident_mono_compatible :
    (∀ α e f q s : Rat, xyLeft α e f 0 q s = xyRight α e f 0 q s) ∧
    (∀ α e f p q s : Rat, 0 ≤ α → α ≤ 1 / 2 → -1 ≤ -e * p + f * q → -1 ≤ e * p + f * q →
      (xyLeft α e f p q s + xyRight α e f p q s).abs =
        (xyLeft α e f p q s).abs + (xyRight α e f p q s).abs) ∧
    (∀ w m s : Rat, (msLeft w m s + msRight w m s) / 2 = m) ∧
    (∀ m s : Rat, ((msLeft 1 m s) ^ 2 + (msRight 1 m s) ^ 2) / 2 = m ^ 2 + s ^ 2) := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro α e f q s; unfold xyLeft xyRight polarGain; grind
  · intro α e f p q s h0 h1 hl hr
    have g : ∀ c : Rat, -1 ≤ c → 0 ≤ polarGain α c := by
      intro c hc
      have := Rat.mul_nonneg h0 (show 0 ≤ 1 + c by grind)
      unfold polarGain; grind
    have gl := g _ hl
    have gr := g _ hr
    unfold xyLeft xyRight
    generalize polarGain α (-e * p + f * q) = u at gl ⊢
    generalize polarGain α (e * p + f * q) = v at gr ⊢
    rw [show u * s + v * s = (u + v) * s by grind, abs_mul_of_nonneg gl, abs_mul_of_nonneg gr,
      abs_mul_of_nonneg (show 0 ≤ u + v by grind)]
    grind
  · intro w m s; unfold msLeft msRight; grind
  · intro m s; unfold msLeft msRight; grind

/-! ## 定理 8.5 -/

/-- プリアンプの飽和曲線 -/
def sat (x : Rat) : Rat := x / (1 + x.abs)

theorem sat_neg (x : Rat) : sat (-x) = -sat x := by
  unfold sat; rw [Rat.abs_neg, Rat.div_def, Rat.div_def]; grind

theorem sat_strictMono {x₁ x₂ : Rat} (h : x₁ < x₂) : sat x₁ < sat x₂ := by
  have a1 := Rat.abs_nonneg (x := x₁)
  have a2 := Rat.abs_nonneg (x := x₂)
  have i1 := Rat.inv_pos.mpr (show 0 < 1 + x₁.abs by grind)
  have i2 := Rat.inv_pos.mpr (show 0 < 1 + x₂.abs by grind)
  have c1 := Rat.mul_inv_cancel (1 + x₁.abs) (by grind)
  have c2 := Rat.mul_inv_cancel (1 + x₂.abs) (by grind)
  -- 分母を払った形: x₁ (1 + |x₂|) < x₂ (1 + |x₁|)
  have key : 0 < x₂ * (1 + x₁.abs) - x₁ * (1 + x₂.abs) := by
    rcases Rat.le_total (a := 0) (b := x₁) with p | p <;>
      rcases Rat.le_total (a := 0) (b := x₂) with q | q
    · rw [Rat.abs_of_nonneg p, Rat.abs_of_nonneg q]; grind
    · grind
    · rw [Rat.abs_of_nonpos p, Rat.abs_of_nonneg q]
      have := Rat.mul_nonneg (show 0 ≤ -x₁ by grind) q
      grind
    · rw [Rat.abs_of_nonpos p, Rat.abs_of_nonpos q]; grind
  unfold sat
  rw [Rat.div_def, Rat.div_def]
  generalize (1 + x₁.abs)⁻¹ = u at i1 c1 ⊢
  generalize (1 + x₂.abs)⁻¹ = v at i2 c2 ⊢
  generalize 1 + x₁.abs = s at c1 key
  generalize 1 + x₂.abs = t at c2 key
  have e : x₂ * v - x₁ * u = (x₂ * s - x₁ * t) * (u * v) := by
    have e1 : (x₂ * v) * (s * u) = x₂ * v := by rw [c1]; grind
    have e2 : (x₁ * u) * (t * v) = x₁ * u := by rw [c2]; grind
    grind
  have := Rat.mul_pos key (Rat.mul_pos i1 i2)
  grind

theorem sat_abs_lt_one (x : Rat) : (sat x).abs < 1 := by
  have a1 := Rat.abs_nonneg (x := x)
  have hp : 0 < 1 + x.abs := by grind
  have b := abs_le_iff.mp (Rat.le_refl (a := x.abs))
  rw [abs_lt_iff]
  unfold sat
  refine ⟨?_, (Rat.div_lt_iff hp).mpr (by grind)⟩
  have := (Rat.div_lt_iff (a := -x) (c := 1) hp).mpr (by grind)
  rw [Rat.div_def] at this ⊢
  grind

/-- **定理 8.5(プリアンプの飽和は必ず収まる)** `sat x = x / (1 + |x|)` と、ドライブ `d > 0` を掛けた `sat (d x)` は:

* どんな大きさの入力でも `|sat| < 1`
* `sat 0 = 0`(無音は無音のまま。直流も出ない)
* 真に単調に増える(波形の山と谷の順番が入れ替わらない)
* 原点について対称(`sat (-x) = -sat x`)

対称な曲線からは奇数次の倍音だけが出る。偶数次は、実装が入力をわずかにずらして(バイアス)作る -/
theorem theorem_8_5_preamp_saturation_bounded :
    (∀ x : Rat, (sat x).abs < 1) ∧ sat 0 = 0 ∧
    (∀ x₁ x₂ : Rat, x₁ < x₂ → sat x₁ < sat x₂) ∧
    (∀ x : Rat, sat (-x) = -sat x) ∧
    (∀ d : Rat, 0 < d → (∀ x : Rat, (sat (d * x)).abs < 1) ∧ sat (d * 0) = 0 ∧
      (∀ x₁ x₂ : Rat, x₁ < x₂ → sat (d * x₁) < sat (d * x₂)) ∧
      (∀ x : Rat, sat (d * -x) = -sat (d * x))) := by
  have z : sat 0 = 0 := by unfold sat; rw [Rat.div_def]; grind
  refine ⟨sat_abs_lt_one, z, fun _ _ => sat_strictMono, sat_neg, ?_⟩
  intro d hd
  refine ⟨fun x => sat_abs_lt_one _, by rw [Rat.mul_zero]; exact z, ?_, ?_⟩
  · intro x₁ x₂ h
    exact sat_strictMono (Rat.mul_lt_mul_of_pos_left h hd)
  · intro x
    rw [show d * -x = -(d * x) by grind]
    exact sat_neg _

/-- 実装が使う、バイアス `b` でずらした曲線 `sat (d x + b) - sat b` も、`±2` に収まり、無音は無音のまま -/
theorem biased_sat_bounded (d b x : Rat) :
    (sat (d * x + b) - sat b).abs < 2 ∧ sat (d * 0 + b) - sat b = 0 := by
  have h1 := abs_lt_iff.mp (sat_abs_lt_one (d * x + b))
  have h2 := abs_lt_iff.mp (sat_abs_lt_one b)
  rw [abs_lt_iff]
  refine ⟨by constructor <;> grind, ?_⟩
  rw [show d * 0 + b = b by grind]; grind

end GlauxTheory
