import GlauxTheory.TensorFold
import GlauxTheory.PhaseCarrier
import GlauxTheory.InverseRender
import GlauxTheory.TrackPartition
import GlauxTheory.HomomorphicPitch
import GlauxTheory.SelfMetricPartition
import GlauxTheory.OffsetKnee
import GlauxTheory.StudioAcoustics
import GlauxTheory.AcousticString
import GlauxTheory.BowedWind
import GlauxTheory.AcousticPerc
import GlauxTheory.ElectricString
import GlauxTheory.TubeAmp
import GlauxTheory.AnalogFx
import GlauxTheory.ArticulationPhysics

/-!
77 定理と、それを支える 11 個(定理 7.5 の系・純音に倍音の間隔の証拠が無いこと・部屋の残りの受動性・バイアス付きの飽和曲線の有界性・
損のある輪の有界性・動く読み出し・リードの弁の受動性・円すい管の有界性・
鳴りどうしのやりとりのエネルギー保存・位相の回転のエネルギー保存・鳴りごとの減りの受動性)が使う公理の確かめ。Lean の標準の 3 つ(`propext`・`Classical.choice`・`Quot.sound`)だけに頼る。
`sorryAx` や独自の公理が混ざると、下の期待する出力と食い違って `lake build` が失敗する
-/

/-- info: 'GlauxTheory.theorem_1_1_fold_bijective_energy' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_1_fold_bijective_energy

/-- info: 'GlauxTheory.theorem_1_2_depump_exact' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_2_depump_exact

/-- info: 'GlauxTheory.theorem_1_3_section_difference' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_3_section_difference

/-- info: 'GlauxTheory.theorem_1_4_pan_invariant_mid_side' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_4_pan_invariant_mid_side

/-- info: 'GlauxTheory.theorem_1_5_median_majority' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_5_median_majority

/-- info: 'GlauxTheory.theorem_2_1_phase_continuity_vs_reset' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_2_1_phase_continuity_vs_reset

/-- info: 'GlauxTheory.theorem_2_2_harmonic_phase_lock' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_2_2_harmonic_phase_lock

/-- info: 'GlauxTheory.theorem_2_3_harmonic_ghost_necessary' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_2_3_harmonic_ghost_necessary

/-- info: 'GlauxTheory.theorem_2_4_carrier_modulation_lossless' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_2_4_carrier_modulation_lossless

/-- info: 'GlauxTheory.theorem_2_5_harmonicity_separation' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_2_5_harmonicity_separation

/-- info: 'GlauxTheory.theorem_3_1_greedy_monotone_finite' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_3_1_greedy_monotone_finite

/-- info: 'GlauxTheory.theorem_3_2_ghost_elimination' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_3_2_ghost_elimination

/-- info: 'GlauxTheory.theorem_3_3_true_octave_vs_ghost' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_3_3_true_octave_vs_ghost

/-- info: 'GlauxTheory.theorem_3_4_sub_oscillator_vs_octave_down' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_3_4_sub_oscillator_vs_octave_down

/-- info: 'GlauxTheory.theorem_3_5_nonneg_projection' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_3_5_nonneg_projection

/-- info: 'GlauxTheory.theorem_4_1_percussive_subtraction' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_4_1_percussive_subtraction

/-- info: 'GlauxTheory.theorem_4_2_shared_timbre_octave' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_4_2_shared_timbre_octave

/-- info: 'GlauxTheory.theorem_4_3_alternating_finite' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_4_3_alternating_finite

/-- info: 'GlauxTheory.theorem_4_4_track_count_recovery' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_4_4_track_count_recovery

/-- info: 'GlauxTheory.theorem_4_5_pipeline_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_4_5_pipeline_sound

/-- info: 'GlauxTheory.theorem_5_1_homomorphic_filter_invariance' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_5_1_homomorphic_filter_invariance

/-- info: 'GlauxTheory.theorem_5_2_missing_fundamental_acf' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_5_2_missing_fundamental_acf

/-- info: 'GlauxTheory.theorem_5_3_nacf_gain_invariance' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_5_3_nacf_gain_invariance

/-- info: 'GlauxTheory.theorem_5_4_modulated_carrier_residual' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_5_4_modulated_carrier_residual

/-- info: 'GlauxTheory.theorem_5_5_multiband_lower_bound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_5_5_multiband_lower_bound

/-- info: 'GlauxTheory.theorem_6_1_constraint_soundness' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_6_1_constraint_soundness

/-- info: 'GlauxTheory.theorem_6_2_invariant_axis_priority' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_6_2_invariant_axis_priority

/-- info: 'GlauxTheory.theorem_6_3_scale_invariance' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_6_3_scale_invariance

/-- info: 'GlauxTheory.theorem_6_4_constrained_split_converges' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_6_4_constrained_split_converges

/-- info: 'GlauxTheory.theorem_6_5_multi_membership_bounds' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_6_5_multi_membership_bounds

/-- info: 'GlauxTheory.theorem_7_1_release_knee_unique' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_7_1_release_knee_unique

/-- info: 'GlauxTheory.theorem_7_2_coherence_step_unique' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_7_2_coherence_step_unique

/-- info: 'GlauxTheory.theorem_7_3_safe_clamp' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_7_3_safe_clamp

/-- info: 'GlauxTheory.theorem_7_4_tail_removal' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_7_4_tail_removal

/-- info: 'GlauxTheory.theorem_7_5_track_m_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_7_5_track_m_sound

/-- info: 'GlauxTheory.track_m_after_split_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.track_m_after_split_sound

/-- info: 'GlauxTheory.pure_tone_has_no_spacing' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.pure_tone_has_no_spacing

/-- info: 'GlauxTheory.theorem_7_6_pure_tone_floor' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_7_6_pure_tone_floor

/-- info: 'GlauxTheory.theorem_7_7_keep_bass_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_7_7_keep_bass_sound

/-- info: 'GlauxTheory.theorem_8_1_wall_reflection_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_8_1_wall_reflection_passive

/-- info: 'GlauxTheory.theorem_8_2_polar_pattern_exact' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_8_2_polar_pattern_exact

/-- info: 'GlauxTheory.theorem_8_3_proximity_monotone' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_8_3_proximity_monotone

/-- info: 'GlauxTheory.theorem_8_4_coincident_mono_compatible' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_8_4_coincident_mono_compatible

/-- info: 'GlauxTheory.theorem_8_5_preamp_saturation_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_8_5_preamp_saturation_bounded

/-- info: 'GlauxTheory.biased_sat_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.biased_sat_bounded

/-- info: 'GlauxTheory.late_field_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.late_field_passive

/-- info: 'GlauxTheory.theorem_9_1_dual_polarization_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_9_1_dual_polarization_passive

/-- info: 'GlauxTheory.theorem_9_2_dispersion_allpass_lossless' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_9_2_dispersion_allpass_lossless

/-- info: 'GlauxTheory.theorem_9_3_contact_force_nonlinear' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_9_3_contact_force_nonlinear

/-- info: 'GlauxTheory.theorem_9_4_sympathetic_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_9_4_sympathetic_bounded

/-- info: 'GlauxTheory.theorem_9_5_body_modes_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_9_5_body_modes_bounded

/-- info: 'GlauxTheory.theorem_10_1_bowed_string_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_10_1_bowed_string_bounded

/-- info: 'GlauxTheory.theorem_10_2_reed_valve_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_10_2_reed_valve_bounded

/-- info: 'GlauxTheory.theorem_10_3_air_jet_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_10_3_air_jet_bounded

/-- info: 'GlauxTheory.theorem_10_4_brass_bell_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_10_4_brass_bell_passive

/-- info: 'GlauxTheory.theorem_10_5_legato_glide_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_10_5_legato_glide_bounded

/-- info: 'GlauxTheory.loop_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.loop_bounded

/-- info: 'GlauxTheory.tapLine_returns' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.tapLine_returns

/-- info: 'GlauxTheory.reed_junction' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.reed_junction

/-- info: 'GlauxTheory.cone_bore_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.cone_bore_bounded

/-- info: 'GlauxTheory.theorem_11_1_modal_exchange_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_11_1_modal_exchange_passive

/-- info: 'GlauxTheory.theorem_11_2_tension_pitch_drop' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_11_2_tension_pitch_drop

/-- info: 'GlauxTheory.theorem_11_3_snare_contact_gate' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_11_3_snare_contact_gate

/-- info: 'GlauxTheory.theorem_11_4_foley_contact_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_11_4_foley_contact_bounded

/-- info: 'GlauxTheory.theorem_11_5_restrike_superposition' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_11_5_restrike_superposition

/-- info: 'GlauxTheory.exchange_energy' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.exchange_energy

/-- info: 'GlauxTheory.spin_keeps_energy' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.spin_keeps_energy

/-- info: 'GlauxTheory.damped_energy' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.damped_energy

/-- info: 'GlauxTheory.theorem_12_1_pickup_flux_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_12_1_pickup_flux_bounded

/-- info: 'GlauxTheory.theorem_12_2_humbucker_comb_bounds' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_12_2_humbucker_comb_bounds

/-- info: 'GlauxTheory.theorem_12_3_rlc_tone_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_12_3_rlc_tone_passive

/-- info: 'GlauxTheory.theorem_12_4_palm_mute_damping' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_12_4_palm_mute_damping

/-- info: 'GlauxTheory.theorem_12_5_body_coupling_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_12_5_body_coupling_passive

/-- info: 'GlauxTheory.theorem_13_1_triode_grid_bias_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_13_1_triode_grid_bias_bounded

/-- info: 'GlauxTheory.theorem_13_2_wdf_adaptor_power_conservation' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_13_2_wdf_adaptor_power_conservation

/-- info: 'GlauxTheory.theorem_13_3_fmv_tonestack_passive_bounds' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_13_3_fmv_tonestack_passive_bounds

/-- info: 'GlauxTheory.theorem_13_4_power_sag_gain_monotone' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_13_4_power_sag_gain_monotone

/-- info: 'GlauxTheory.theorem_13_5_speaker_cone_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_13_5_speaker_cone_passive

/-- info: 'GlauxTheory.theorem_14_1_pedal_clip_and_klon_blend_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_14_1_pedal_clip_and_klon_blend_bounded

/-- info: 'GlauxTheory.theorem_14_2_analog_comp_gain_and_opto_release' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_14_2_analog_comp_gain_and_opto_release

/-- info: 'GlauxTheory.theorem_14_3_dispersive_allpass_unit_gain' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_14_3_dispersive_allpass_unit_gain

/-- info: 'GlauxTheory.theorem_14_4_householder_plate_fdn_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_14_4_householder_plate_fdn_passive

/-- info: 'GlauxTheory.theorem_14_5_tape_bbd_feedback_bibo_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_14_5_tape_bbd_feedback_bibo_bounded

/-- info: 'GlauxTheory.theorem_15_1_scoop_fall_pitch_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_15_1_scoop_fall_pitch_bounded

/-- info: 'GlauxTheory.theorem_15_2_trill_trapezoid_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_15_2_trill_trapezoid_bounded

/-- info: 'GlauxTheory.theorem_15_3_slap_fret_clip_passive' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_15_3_slap_fret_clip_passive

/-- info: 'GlauxTheory.theorem_15_4_tremolo_reexcitation_bounded' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_15_4_tremolo_reexcitation_bounded

/-- info: 'GlauxTheory.theorem_15_5_legato_period_interpolation_pos' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_15_5_legato_period_interpolation_pos
