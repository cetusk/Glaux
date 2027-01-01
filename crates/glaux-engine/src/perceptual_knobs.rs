//! 感覚の軸([`Axis`])ごとに、内蔵の音源・エフェクトのどのつまみを動かすかの表。
//!
//! 使い道は 2 つ:
//! - 実測しないとき(set_character の calibrate: false と内蔵だけの音): 表の動かし方([`Span`])のままマクロにする
//! - 実測するとき([`crate::shaping`]): 候補として試し、効いたものだけを、測った効き方に合わせて動かす。
//!   表の向き・量は使わない(外れていても害は無い)
//!
//! 行は 3 種類([`Rows`])。前からある 7 つの軸の行(`classic`)は design_sound の音も決めているので、
//! 足し引きすると出来上がる音が変わる。新しい行は `extra`(どちらでも使う)か `probe`(実測の候補だけ)に足す。
//!
//! SoundFont と SFZ(どちらも音源 `sf2`)には音色のつまみが無いので行が無い。エフェクトで動かす。

use crate::perceptual::Axis::{self, *};
use Span::{Add, Ratio};

/// 動かし方
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Span {
    /// 比で ±2^oct 倍(周波数・時間)
    Ratio(f64),
    /// 差で ±amount
    Add(f64),
}

/// 表の 1 行
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub axis: Axis,
    /// つまみの名前。`+` でつないだものは一緒に動かす(FM の全部のオペレータの立ち上がりなど)
    pub param: &'static str,
    pub span: Span,
    /// false なら逆向き(つまみを上げると軸の値が下がる。attack など)
    pub up: bool,
}

const fn row(axis: Axis, param: &'static str, span: Span, up: bool) -> Row {
    Row {
        axis,
        param,
        span,
        up,
    }
}

/// 1 つの音源・エフェクトの行
#[derive(Clone, Copy, Debug)]
pub struct Rows {
    /// 前からある 7 つの軸の行(design_sound も使う)
    pub classic: &'static [Row],
    /// 後から足した行
    pub extra: &'static [Row],
    /// 実測の候補にだけ使う行
    pub probe: &'static [Row],
}

impl Rows {
    /// 表だけで動かすときの行
    pub fn table(&self) -> impl Iterator<Item = &'static Row> {
        self.classic.iter().chain(self.extra)
    }

    /// 実測の候補の行(効きそうな順)
    pub fn candidates(&self) -> impl Iterator<Item = &'static Row> {
        self.classic.iter().chain(self.extra).chain(self.probe)
    }
}

const NONE: &Rows = &Rows {
    classic: &[],
    extra: &[],
    probe: &[],
};

/// 内蔵の音源の行
pub fn instrument_rows(name: &str) -> &'static Rows {
    match name {
        "subtractive" => SUBTRACTIVE,
        "wavetable" => WAVETABLE,
        "fm" => FM,
        "fm4" => FM4,
        "pluck" => PLUCK,
        "acoustic_string" => ACOUSTIC_STRING,
        "acoustic_bow" => ACOUSTIC_BOW,
        "acoustic_wind" => ACOUSTIC_WIND,
        "acoustic_perc" => ACOUSTIC_PERC,
        "electric_string" => ELECTRIC_STRING,
        "drum" => DRUM,
        "additive" => ADDITIVE,
        "granular" => GRANULAR,
        "sampler" => SAMPLER,
        _ => NONE,
    }
}

/// 内蔵のエフェクトの行
pub fn effect_rows(name: &str) -> &'static Rows {
    match name {
        "eq" => FX_EQ,
        "reverb" => FX_REVERB,
        "convolution" => FX_CONVOLUTION,
        "delay" => FX_DELAY,
        "width" => FX_WIDTH,
        "chorus" => FX_CHORUS,
        "distortion" => FX_DISTORTION,
        "amp" => FX_AMP,
        "tube_amp" => FX_TUBE_AMP,
        "pedal_drive" => FX_PEDAL_DRIVE,
        "analog_comp" => FX_ANALOG_COMP,
        "analog_reverb" => FX_ANALOG_REVERB,
        "analog_delay" => FX_ANALOG_DELAY,
        "tape" => FX_TAPE,
        "transient" => FX_TRANSIENT,
        "eq8" => FX_EQ8,
        "saturation" => FX_SATURATION,
        "harmonizer" => FX_HARMONIZER,
        "resonator" => FX_RESONATOR,
        "ring_mod" => FX_RING_MOD,
        "freq_shift" => FX_FREQ_SHIFT,
        "disperser" => FX_DISPERSER,
        "multiband" => FX_MULTIBAND,
        "grain_delay" => FX_GRAIN_DELAY,
        "studio_mic" => FX_STUDIO_MIC,
        "phaser" => FX_PHASER,
        "flanger" => FX_FLANGER,
        "bitcrush" => FX_BITCRUSH,
        "clipper" => FX_CLIPPER,
        "compressor" => FX_COMPRESSOR,
        "virtual_bass" => FX_VIRTUAL_BASS,
        "auto_filter" => FX_AUTO_FILTER,
        "resonance" => FX_RESONANCE,
        "dynamic_eq" => FX_DYNAMIC_EQ,
        "deesser" => FX_DEESSER,
        "tremolo" => FX_TREMOLO,
        "volume_shaper" => FX_VOLUME_SHAPER,
        "trance_gate" => FX_TRANCE_GATE,
        "gate" => FX_GATE,
        "vocoder" => FX_VOCODER,
        _ => NONE,
    }
}

// ---- 音源 ----

const SUBTRACTIVE: &Rows = &Rows {
    classic: &[
        row(Brightness, "cutoff", Ratio(1.5), true),
        row(Brightness, "filter_env", Add(0.25), true),
        row(Body, "sub", Add(0.4), true),
        row(Body, "detune", Add(10.0), true),
        row(Motion, "analog", Add(0.35), true),
        row(Motion, "lfo1_depth", Add(0.2), true),
        row(Width, "spread", Add(0.5), true),
        row(Attack, "attack", Ratio(3.0), false),
        row(Attack, "filter_attack", Ratio(1.5), false),
        row(Grit, "drive", Add(0.45), true),
    ],
    extra: &[
        row(Presence, "cutoff", Ratio(1.0), true),
        row(Air, "cutoff", Ratio(1.0), true),
        row(Resonance, "resonance", Add(0.35), true),
        row(Noise, "noise", Add(0.35), true),
        row(Punch, "sustain", Add(0.3), false),
        row(Decay, "decay", Ratio(1.5), true),
        row(Decay, "sustain", Add(0.3), true),
        row(Release, "release", Ratio(2.0), true),
        row(Detune, "detune", Add(15.0), true),
        row(Detune, "osc2_level", Add(0.4), true),
    ],
    probe: &[
        row(Brightness, "filter_sustain", Add(0.3), true),
        row(Body, "cutoff", Ratio(1.5), false),
        row(Body, "osc2_level", Add(0.4), true),
        row(Presence, "filter_env", Add(0.25), true),
        row(Presence, "resonance", Add(0.3), true),
        row(Presence, "drive", Add(0.4), true),
        row(Air, "noise", Add(0.3), true),
        row(Air, "filter_env", Add(0.25), true),
        row(Grit, "cutoff", Ratio(1.5), true),
        row(Grit, "osc2_level", Add(0.4), true),
        row(Resonance, "cutoff", Ratio(1.5), false),
        row(Noise, "crackle", Add(0.3), true),
        row(Punch, "decay", Ratio(1.0), false),
        row(Punch, "filter_env", Add(0.3), true),
        row(Detune, "unison", Add(3.0), true),
        row(Width, "unison", Add(3.0), true),
        row(Motion, "lfo2_depth", Add(0.2), true),
        row(Motion, "filter_env", Add(0.3), true),
    ],
};

const WAVETABLE: &Rows = &Rows {
    classic: &[
        row(Brightness, "cutoff", Ratio(1.5), true),
        row(Brightness, "position", Add(0.2), true),
        row(Body, "detune", Add(10.0), true),
        row(Motion, "analog", Add(0.35), true),
        row(Motion, "lfo_depth", Add(0.3), true),
        row(Width, "spread", Add(0.5), true),
        row(Attack, "attack", Ratio(3.0), false),
        row(Grit, "drive", Add(0.45), true),
    ],
    extra: &[
        row(Presence, "cutoff", Ratio(1.0), true),
        row(Air, "cutoff", Ratio(1.0), true),
        row(Resonance, "resonance", Add(0.35), true),
        row(Metallic, "warp_amount", Add(0.3), true),
        row(Punch, "sustain", Add(0.3), false),
        row(Decay, "decay", Ratio(1.5), true),
        row(Decay, "sustain", Add(0.3), true),
        row(Release, "release", Ratio(2.0), true),
        row(Detune, "detune", Add(15.0), true),
    ],
    probe: &[
        row(Brightness, "filter_env", Add(0.3), true),
        row(Brightness, "warp_amount", Add(0.3), true),
        row(Body, "cutoff", Ratio(1.5), false),
        row(Body, "position", Add(0.3), false),
        row(Presence, "position", Add(0.3), true),
        row(Presence, "resonance", Add(0.3), true),
        row(Air, "position", Add(0.3), true),
        row(Grit, "position", Add(0.3), true),
        row(Grit, "warp_amount", Add(0.3), true),
        row(Grit, "cutoff", Ratio(1.5), true),
        row(Resonance, "position", Add(0.3), true),
        row(Metallic, "position", Add(0.3), true),
        row(Attack, "filter_attack", Ratio(1.5), false),
        row(Punch, "decay", Ratio(1.0), false),
        row(Detune, "unison", Add(3.0), true),
        row(Width, "unison", Add(3.0), true),
        row(Motion, "lfo1_depth", Add(0.2), true),
    ],
};

const FM: &Rows = &Rows {
    classic: &[
        row(Brightness, "index", Ratio(1.0), true),
        row(Body, "index_sustain", Add(0.25), true),
        row(Attack, "attack", Ratio(3.0), false),
        row(Grit, "feedback", Add(0.35), true),
    ],
    extra: &[
        row(Presence, "index", Ratio(1.0), true),
        row(Air, "index", Ratio(1.0), true),
        row(Air, "feedback", Add(0.35), true),
        row(Metallic, "ratio", Ratio(0.6), true),
        row(Noise, "feedback", Add(0.35), true),
        row(Punch, "sustain", Add(0.3), false),
        row(Decay, "decay", Ratio(1.5), true),
        row(Decay, "sustain", Add(0.3), true),
        row(Release, "release", Ratio(2.0), true),
    ],
    probe: &[
        row(Brightness, "index_sustain", Add(0.3), true),
        row(Brightness, "index_decay", Ratio(1.5), true),
        row(Brightness, "feedback", Add(0.3), true),
        row(Body, "index", Ratio(1.0), false),
        row(Body, "ratio", Ratio(0.6), false),
        row(Grit, "index", Ratio(1.0), true),
        row(Grit, "index_sustain", Add(0.3), true),
        row(Resonance, "index", Ratio(1.0), true),
        row(Punch, "index_decay", Ratio(1.0), false),
        row(Punch, "decay", Ratio(1.0), false),
        row(Motion, "index_decay", Ratio(1.5), true),
    ],
};

const FM4: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Brightness, "op2_level", Add(0.25), true),
        row(Brightness, "op4_level", Add(0.25), true),
        row(Body, "op3_level", Add(0.25), false),
        row(
            Attack,
            "op1_attack+op2_attack+op3_attack+op4_attack",
            Ratio(3.0),
            false,
        ),
        row(Grit, "feedback", Add(0.35), true),
        row(Presence, "op2_level", Add(0.25), true),
        row(Air, "op4_level", Add(0.25), true),
        row(Metallic, "op4_ratio", Ratio(0.6), true),
        row(Metallic, "op2_ratio", Ratio(0.6), true),
        row(Noise, "feedback", Add(0.35), true),
        row(Punch, "op1_sustain+op3_sustain", Add(0.3), false),
        row(Decay, "op1_decay+op3_decay", Ratio(1.5), true),
        row(Decay, "op1_sustain+op3_sustain", Add(0.3), true),
        row(Release, "release", Ratio(2.0), true),
    ],
    probe: &[
        row(Brightness, "op3_level", Add(0.25), true),
        row(Brightness, "op2_sustain+op4_sustain", Add(0.3), true),
        row(Brightness, "op2_decay+op4_decay", Ratio(1.5), true),
        row(Brightness, "feedback", Add(0.3), true),
        row(Body, "op2_level", Add(0.25), false),
        row(Body, "op1_level", Add(0.25), true),
        row(Body, "op4_level", Add(0.25), false),
        row(Grit, "op2_level", Add(0.25), true),
        row(Grit, "op3_level", Add(0.25), true),
        row(Grit, "op4_level", Add(0.25), true),
        row(Presence, "op3_level", Add(0.25), true),
        row(Presence, "op4_level", Add(0.25), true),
        row(Air, "op2_level", Add(0.25), true),
        row(Resonance, "op4_level", Add(0.25), true),
        row(Metallic, "op4_level", Add(0.25), true),
        row(Metallic, "op3_ratio", Ratio(0.6), true),
        row(Punch, "op1_decay+op3_decay", Ratio(1.0), false),
        row(Motion, "op2_decay+op4_decay", Ratio(1.5), true),
    ],
};

const PLUCK: &Rows = &Rows {
    classic: &[
        row(Brightness, "brightness", Add(0.3), true),
        row(Attack, "pick", Add(0.3), true),
    ],
    extra: &[
        row(Presence, "brightness", Add(0.3), true),
        row(Air, "pick", Add(0.3), true),
        row(Decay, "decay", Ratio(1.5), true),
    ],
    probe: &[
        row(Brightness, "pick", Add(0.3), true),
        row(Body, "brightness", Add(0.3), false),
        row(Body, "pick", Add(0.3), false),
        row(Grit, "brightness", Add(0.3), true),
        row(Grit, "pick", Add(0.3), true),
        row(Noise, "pick", Add(0.3), true),
        row(Punch, "decay", Ratio(1.0), false),
        row(Punch, "pick", Add(0.3), true),
    ],
};

/// `pluck_pos` と `distance_m` は 0 が「楽器の普通の値」で、つながって動かないので入れない
const ACOUSTIC_STRING: &Rows = &Rows {
    classic: &[
        row(Brightness, "brightness", Add(0.35), true),
        row(Body, "body_size", Add(0.35), true),
        row(Attack, "hammer_hardness", Add(0.35), true),
        row(Space, "room_mic", Add(0.3), true),
    ],
    extra: &[
        row(Presence, "hammer_hardness", Add(0.35), true),
        row(Air, "brightness", Add(0.35), true),
        row(Decay, "decay", Ratio(1.2), true),
        row(Resonance, "sympathetic", Add(0.4), true),
        row(Motion, "detune_2pol", Add(0.35), true),
        row(Noise, "noise_detail", Add(0.4), true),
        row(Metallic, "inharmonicity", Add(1.0), true),
    ],
    probe: &[
        row(Brightness, "hammer_hardness", Add(0.35), true),
        row(Brightness, "body_size", Add(0.35), false),
        row(Presence, "brightness", Add(0.35), true),
        row(Air, "hammer_hardness", Add(0.35), true),
        row(Grit, "preamp", Add(0.4), true),
        row(Grit, "hammer_hardness", Add(0.35), true),
        row(Decay, "sympathetic", Add(0.4), true),
        row(Release, "room_mic", Add(0.3), true),
        row(Release, "sympathetic", Add(0.4), true),
        row(Width, "room_mic", Add(0.3), true),
        row(Punch, "decay", Ratio(1.0), false),
        row(Punch, "hammer_hardness", Add(0.35), true),
    ],
};

/// `distance_m` は 0 が「楽器の普通の値」で、つながって動かないので入れない
const ACOUSTIC_BOW: &Rows = &Rows {
    classic: &[
        row(Brightness, "brightness", Add(0.35), true),
        row(Body, "body_size", Add(0.35), true),
        row(Attack, "attack", Add(0.35), true),
        row(Motion, "vibrato", Add(0.35), true),
        row(Space, "room_mic", Add(0.3), true),
    ],
    extra: &[
        row(Presence, "bow_position", Add(0.3), true),
        row(Air, "bow_position", Add(0.3), true),
        row(Noise, "rosin_noise", Add(0.4), true),
        row(Grit, "bow_pressure", Add(0.35), true),
        row(Release, "sympathetic", Add(0.4), true),
    ],
    probe: &[
        row(Brightness, "bow_position", Add(0.3), true),
        row(Brightness, "bow_pressure", Add(0.3), true),
        row(Body, "bow_position", Add(0.3), false),
        row(Presence, "brightness", Add(0.35), true),
        row(Presence, "bow_pressure", Add(0.3), true),
        row(Air, "rosin_noise", Add(0.4), true),
        row(Grit, "preamp", Add(0.4), true),
        row(Resonance, "body_size", Add(0.35), true),
        row(Release, "room_mic", Add(0.3), true),
        row(Width, "room_mic", Add(0.3), true),
        row(Punch, "attack", Add(0.35), true),
    ],
};

/// `distance_m` は 0 が「楽器の普通の値」で、つながって動かないので入れない
const ACOUSTIC_WIND: &Rows = &Rows {
    classic: &[
        row(Brightness, "brightness", Add(0.35), true),
        row(Body, "body_size", Add(0.35), true),
        row(Attack, "attack", Add(0.35), true),
        row(Motion, "vibrato", Add(0.35), true),
        row(Space, "room_mic", Add(0.3), true),
    ],
    extra: &[
        row(Presence, "breath", Add(0.3), true),
        row(Air, "breath_noise", Add(0.4), true),
        row(Noise, "breath_noise", Add(0.4), true),
        row(Grit, "growl", Add(0.35), true),
    ],
    probe: &[
        row(Brightness, "breath", Add(0.3), true),
        row(Brightness, "bell_flare", Add(0.35), true),
        row(Brightness, "mute", Add(0.4), false),
        row(Body, "mute", Add(0.4), false),
        row(Presence, "bell_flare", Add(0.35), true),
        row(Presence, "brightness", Add(0.35), true),
        row(Air, "brightness", Add(0.35), true),
        row(Grit, "breath", Add(0.3), true),
        row(Grit, "preamp", Add(0.4), true),
        row(Resonance, "body_size", Add(0.35), true),
        row(Width, "room_mic", Add(0.3), true),
        row(Punch, "attack", Add(0.35), true),
    ],
};

/// `distance_m` は 0 が「楽器の普通の値」で、つながって動かないので入れない
const ACOUSTIC_PERC: &Rows = &Rows {
    classic: &[
        row(Brightness, "mallet_hardness", Add(0.35), true),
        row(Body, "size", Add(0.35), true),
        row(Attack, "noise_detail", Add(0.35), true),
        row(Space, "room_mic", Add(0.3), true),
    ],
    extra: &[
        row(Presence, "strike_pos", Add(0.35), true),
        row(Air, "shimmer", Add(0.35), true),
        row(Noise, "snare_buzz", Add(0.35), true),
        row(Metallic, "material", Add(0.35), true),
        row(Punch, "tension_drop", Add(0.35), true),
        row(Decay, "damping", Add(0.3), false),
        row(Release, "damping", Add(0.3), false),
    ],
    probe: &[
        row(Brightness, "strike_pos", Add(0.35), true),
        row(Brightness, "shimmer", Add(0.35), true),
        row(Brightness, "snare_buzz", Add(0.35), true),
        row(Brightness, "material", Add(0.35), true),
        row(Body, "strike_pos", Add(0.35), false),
        row(Body, "tension_drop", Add(0.35), true),
        row(Attack, "mallet_hardness", Add(0.35), true),
        row(Presence, "mallet_hardness", Add(0.35), true),
        row(Air, "noise_detail", Add(0.35), true),
        row(Air, "snare_buzz", Add(0.35), true),
        row(Noise, "noise_detail", Add(0.35), true),
        row(Metallic, "shimmer", Add(0.35), true),
        row(Grit, "preamp", Add(0.4), true),
        row(Punch, "mallet_hardness", Add(0.35), true),
        row(Decay, "material", Add(0.35), true),
        row(Release, "room_mic", Add(0.3), true),
        row(Width, "room_mic", Add(0.3), true),
    ],
};

const ELECTRIC_STRING: &Rows = &Rows {
    classic: &[
        row(Brightness, "tone", Add(0.35), true),
        row(Body, "body_resonance", Add(0.35), true),
        row(Attack, "pick_hardness", Add(0.35), true),
    ],
    extra: &[
        row(Presence, "string_age", Add(0.35), false),
        row(Air, "tone", Add(0.35), true),
        row(Noise, "noise_detail", Add(0.35), true),
        row(Decay, "palm_mute", Add(0.35), false),
        row(Release, "sustain", Ratio(0.6), true),
        row(Punch, "pick_hardness", Add(0.35), true),
    ],
    probe: &[
        row(Brightness, "string_age", Add(0.35), false),
        row(Brightness, "pick_hardness", Add(0.35), true),
        row(Body, "tone", Add(0.35), false),
        row(Body, "palm_mute", Add(0.35), false),
        row(Presence, "tone", Add(0.35), true),
        row(Resonance, "body_resonance", Add(0.35), true),
        row(Decay, "sustain", Ratio(0.6), true),
    ],
};

const DRUM: &Rows = &Rows {
    classic: &[
        row(Brightness, "tone", Add(0.3), true),
        row(Body, "decay", Ratio(0.6), true),
        row(Attack, "kick_punch", Add(0.35), true),
    ],
    extra: &[
        row(Presence, "tone", Add(0.3), true),
        row(Air, "tone", Add(0.3), true),
        row(Noise, "snare_snappy", Add(0.3), true),
        row(Punch, "kick_punch", Add(0.35), true),
        row(Decay, "decay", Ratio(1.0), true),
        row(Release, "decay", Ratio(1.0), true),
    ],
    probe: &[
        row(Brightness, "snare_snappy", Add(0.3), true),
        row(Body, "kick_decay", Ratio(1.0), true),
        row(Body, "tune", Add(5.0), false),
        row(Body, "kick_tune", Add(5.0), false),
        row(Grit, "kick_punch", Add(0.35), true),
        row(Decay, "kick_decay", Ratio(1.0), true),
        row(Decay, "hat_decay", Ratio(1.0), true),
        row(Release, "kick_decay", Ratio(1.0), true),
        row(Release, "hat_decay", Ratio(1.0), true),
    ],
};

const ADDITIVE: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Brightness, "tilt", Add(6.0), true),
        row(Body, "odd_even", Add(0.5), false),
        row(Motion, "wobble", Add(0.35), true),
        row(Attack, "attack", Ratio(3.0), false),
        row(Grit, "tilt", Add(6.0), true),
        row(Presence, "formant_db", Add(8.0), true),
        row(Air, "tilt", Add(6.0), true),
        row(Resonance, "formant_db", Add(8.0), true),
        row(Metallic, "inharmonic", Add(0.35), true),
        row(Punch, "sustain", Add(0.3), false),
        row(Decay, "decay", Ratio(1.5), true),
        row(Decay, "sustain", Add(0.3), true),
        row(Release, "release", Ratio(2.0), true),
        row(Detune, "wobble", Add(0.35), true),
    ],
    probe: &[
        row(Brightness, "damping", Add(0.35), false),
        row(Brightness, "formant_hz", Ratio(1.0), true),
        row(Body, "tilt", Add(6.0), false),
        row(Body, "formant_db", Add(8.0), false),
        row(Air, "damping", Add(0.35), false),
        row(Grit, "partials", Add(24.0), true),
        row(Presence, "formant_hz", Ratio(1.0), true),
        row(Presence, "tilt", Add(6.0), true),
        row(Punch, "damping", Add(0.35), true),
        row(Decay, "damping", Add(0.35), false),
        row(Motion, "damping", Add(0.35), true),
    ],
};

const GRANULAR: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Motion, "spray_ms", Ratio(2.0), true),
        row(Motion, "scan", Add(0.6), true),
        row(Width, "spread", Add(0.4), true),
        row(Attack, "attack", Ratio(3.0), false),
        row(Grit, "density", Ratio(1.5), false),
        row(Noise, "pitch_rand", Ratio(2.0), true),
        row(Punch, "sustain", Add(0.3), false),
        row(Decay, "decay", Ratio(1.5), true),
        row(Decay, "sustain", Add(0.3), true),
        row(Release, "release", Ratio(2.0), true),
        row(Detune, "pitch_rand", Ratio(2.0), true),
    ],
    probe: &[
        row(Brightness, "position", Add(0.25), true),
        row(Brightness, "grain_ms", Ratio(1.5), false),
        row(Presence, "position", Add(0.25), true),
        row(Air, "position", Add(0.25), true),
        row(Body, "position", Add(0.25), false),
        row(Grit, "grain_ms", Ratio(1.5), false),
        row(Metallic, "grain_ms", Ratio(1.5), false),
        row(Noise, "grain_ms", Ratio(1.5), false),
        row(Noise, "spray_ms", Ratio(2.0), true),
        row(Motion, "density", Ratio(1.5), false),
        row(Detune, "spray_ms", Ratio(2.0), true),
    ],
};

const SAMPLER: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Brightness, "cutoff", Ratio(1.5), true),
        row(Attack, "attack_ms", Ratio(3.0), false),
        row(Presence, "cutoff", Ratio(1.0), true),
        row(Air, "cutoff", Ratio(1.0), true),
        row(Resonance, "resonance", Add(0.35), true),
        row(Punch, "sustain", Add(0.3), false),
        row(Decay, "decay_ms", Ratio(1.5), true),
        row(Decay, "sustain", Add(0.3), true),
        row(Release, "release_ms", Ratio(2.0), true),
    ],
    probe: &[
        row(Brightness, "filter_env", Add(0.3), true),
        row(Body, "cutoff", Ratio(1.5), false),
        row(Presence, "resonance", Add(0.3), true),
        row(Punch, "decay_ms", Ratio(1.0), false),
        row(Motion, "filter_env", Add(0.3), true),
    ],
};

// ---- エフェクト ----

const FX_EQ: &Rows = &Rows {
    classic: &[
        row(Brightness, "high_gain_db", Add(5.0), true),
        row(Body, "low_gain_db", Add(4.0), true),
    ],
    extra: &[
        row(Presence, "mid_gain_db", Add(5.0), true),
        row(Air, "high_gain_db", Add(5.0), true),
        row(Resonance, "mid_gain_db", Add(5.0), true),
    ],
    probe: &[
        row(Brightness, "lp_freq", Ratio(1.5), true),
        row(Body, "hp_freq", Ratio(1.5), false),
        row(Air, "lp_freq", Ratio(1.5), true),
        row(Presence, "high_gain_db", Add(5.0), true),
        row(Grit, "high_gain_db", Add(5.0), true),
    ],
};

const FX_REVERB: &Rows = &Rows {
    classic: &[
        row(Space, "mix", Add(0.25), true),
        row(Space, "size", Add(0.25), true),
    ],
    extra: &[row(Release, "size", Add(0.25), true)],
    probe: &[
        row(Release, "mix", Add(0.25), true),
        row(Width, "mix", Add(0.25), true),
        row(Motion, "modulation", Add(0.4), true),
    ],
};

const FX_CONVOLUTION: &Rows = &Rows {
    classic: &[row(Space, "mix", Add(0.25), true)],
    extra: &[row(Release, "length", Add(0.3), true)],
    probe: &[
        row(Release, "mix", Add(0.25), true),
        row(Width, "mix", Add(0.25), true),
    ],
};

const FX_DELAY: &Rows = &Rows {
    classic: &[row(Space, "mix", Add(0.2), true)],
    extra: &[row(Release, "feedback", Add(0.25), true)],
    probe: &[
        row(Release, "mix", Add(0.2), true),
        row(Space, "feedback", Add(0.25), true),
    ],
};

const FX_WIDTH: &Rows = &Rows {
    classic: &[row(Width, "width", Add(0.6), true)],
    extra: &[],
    probe: &[row(Width, "decorrelate", Add(0.4), true)],
};

const FX_CHORUS: &Rows = &Rows {
    classic: &[
        row(Motion, "mix", Add(0.3), true),
        row(Width, "mix", Add(0.2), true),
    ],
    extra: &[row(Detune, "depth_ms", Add(2.0), true)],
    probe: &[
        row(Detune, "mix", Add(0.3), true),
        row(Motion, "depth_ms", Add(2.0), true),
    ],
};

const FX_DISTORTION: &Rows = &Rows {
    classic: &[row(Grit, "drive_db", Add(12.0), true)],
    extra: &[
        row(Presence, "tone", Ratio(1.0), true),
        row(Air, "tone", Ratio(1.0), true),
    ],
    probe: &[
        row(Grit, "mix", Add(0.4), true),
        row(Grit, "tone", Ratio(1.0), true),
        row(Brightness, "tone", Ratio(1.5), true),
        row(Brightness, "drive_db", Add(12.0), true),
        row(Body, "low_cut", Add(120.0), false),
        row(Punch, "drive_db", Add(12.0), false),
    ],
};

const FX_AMP: &Rows = &Rows {
    classic: &[row(Grit, "gain_db", Add(12.0), true)],
    extra: &[
        row(Presence, "presence", Add(0.3), true),
        row(Air, "tone", Add(0.3), true),
    ],
    probe: &[
        row(Brightness, "tone", Add(0.3), true),
        row(Brightness, "presence", Add(0.3), true),
        row(Body, "tone", Add(0.3), false),
        row(Punch, "gain_db", Add(12.0), false),
    ],
};

const FX_TAPE: &Rows = &Rows {
    classic: &[
        row(Grit, "saturation", Add(0.3), true),
        row(Motion, "wow", Add(0.3), true),
    ],
    extra: &[
        row(Air, "tone", Ratio(1.0), true),
        row(Noise, "hiss", Add(0.3), true),
        row(Detune, "flutter", Add(0.3), true),
    ],
    probe: &[
        row(Brightness, "tone", Ratio(1.5), true),
        row(Noise, "crackle", Add(0.3), true),
        row(Motion, "flutter", Add(0.3), true),
    ],
};

const FX_TRANSIENT: &Rows = &Rows {
    classic: &[row(Attack, "attack_db", Add(6.0), true)],
    extra: &[
        row(Punch, "attack_db", Add(6.0), true),
        row(Decay, "sustain_db", Add(6.0), true),
        row(Release, "sustain_db", Add(6.0), true),
    ],
    probe: &[
        row(Space, "sustain_db", Add(6.0), true),
        row(Punch, "sustain_db", Add(6.0), false),
    ],
};

const FX_EQ8: &Rows = &Rows {
    classic: &[
        row(Brightness, "b7_gain_db", Add(5.0), true),
        row(Body, "b2_gain_db", Add(4.0), true),
    ],
    extra: &[
        row(Presence, "b6_gain_db", Add(5.0), true),
        row(Air, "b7_gain_db", Add(5.0), true),
        row(Resonance, "b5_gain_db", Add(6.0), true),
    ],
    probe: &[
        row(Brightness, "b8_freq", Ratio(1.5), true),
        row(Brightness, "b6_gain_db", Add(5.0), true),
        row(Body, "b1_freq", Ratio(1.5), false),
        row(Body, "b3_gain_db", Add(4.0), true),
        row(Presence, "b5_gain_db", Add(5.0), true),
        row(Air, "b8_freq", Ratio(1.5), true),
        row(Resonance, "b4_gain_db", Add(6.0), true),
    ],
};

const FX_SATURATION: &Rows = &Rows {
    classic: &[row(Grit, "drive_db", Add(12.0), true)],
    extra: &[row(Presence, "tone", Add(0.4), true)],
    probe: &[
        row(Grit, "mix", Add(0.4), true),
        row(Brightness, "tone", Add(0.4), true),
        row(Air, "tone", Add(0.4), true),
        row(Punch, "drive_db", Add(12.0), false),
    ],
};

const FX_HARMONIZER: &Rows = &Rows {
    classic: &[row(Body, "mix", Add(0.25), true)],
    extra: &[
        row(Detune, "mix", Add(0.25), true),
        row(Width, "spread", Add(0.4), true),
    ],
    probe: &[],
};

const FX_RESONATOR: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Resonance, "mix", Add(0.3), true),
        row(Metallic, "inharmonic", Add(0.35), true),
        row(Release, "decay", Add(0.15), true),
    ],
    probe: &[
        row(Metallic, "mix", Add(0.3), true),
        row(Brightness, "damping_hz", Ratio(1.5), true),
        row(Width, "stereo", Add(0.3), true),
    ],
};

const FX_RING_MOD: &Rows = &Rows {
    classic: &[],
    extra: &[row(Metallic, "mix", Add(0.3), true)],
    probe: &[
        row(Metallic, "freq_hz", Ratio(1.0), true),
        row(Motion, "lfo_depth", Add(0.3), true),
        row(Width, "stereo_offset", Add(40.0), true),
    ],
};

const FX_FREQ_SHIFT: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Metallic, "mix", Add(0.3), true),
        row(Detune, "fine_hz", Add(5.0), true),
    ],
    probe: &[
        row(Metallic, "shift_hz", Add(200.0), true),
        row(Motion, "fine_hz", Add(5.0), true),
    ],
};

const FX_DISPERSER: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Attack, "amount", Add(8.0), false),
        row(Punch, "amount", Add(8.0), false),
    ],
    probe: &[
        row(Attack, "mix", Add(0.4), false),
        row(Punch, "mix", Add(0.4), false),
    ],
};

const FX_MULTIBAND: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Brightness, "high_gain_db", Add(5.0), true),
        row(Body, "low_gain_db", Add(5.0), true),
        row(Presence, "mid_gain_db", Add(5.0), true),
        row(Air, "high_gain_db", Add(5.0), true),
        row(Punch, "depth", Add(0.35), false),
        row(Decay, "upward", Add(0.35), true),
    ],
    probe: &[row(Release, "upward", Add(0.35), true)],
};

const FX_TUBE_AMP: &Rows = &Rows {
    classic: &[
        row(Brightness, "treble", Add(0.3), true),
        row(Body, "bass", Add(0.3), true),
        row(Space, "room_mic", Add(0.25), true),
    ],
    extra: &[
        row(Grit, "gain", Add(0.3), true),
        row(Presence, "presence", Add(0.3), true),
        row(Punch, "tight", Add(0.3), true),
    ],
    probe: &[
        row(Brightness, "presence", Add(0.3), true),
        row(Brightness, "mic_pos", Add(0.35), false),
        row(Body, "mid", Add(0.3), true),
        row(Grit, "master", Add(0.3), true),
        row(Punch, "sag", Add(0.35), false),
    ],
};

const FX_PEDAL_DRIVE: &Rows = &Rows {
    classic: &[
        row(Grit, "drive", Add(0.3), true),
        row(Brightness, "tone", Add(0.3), true),
    ],
    extra: &[
        row(Presence, "tone", Add(0.3), true),
        row(Punch, "tight", Add(0.3), true),
    ],
    probe: &[
        row(Grit, "clean_blend", Add(0.35), false),
        row(Body, "tight", Add(0.3), false),
    ],
};

const FX_ANALOG_COMP: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Punch, "threshold_db", Add(8.0), true),
        row(Attack, "attack_ms", Ratio(1.5), true),
        row(Decay, "release_ms", Ratio(1.5), false),
        row(Grit, "color", Add(0.35), true),
    ],
    probe: &[
        row(Punch, "attack_ms", Ratio(1.5), true),
        row(Punch, "ratio", Ratio(1.0), false),
        row(Body, "color", Add(0.35), true),
    ],
};

const FX_ANALOG_REVERB: &Rows = &Rows {
    classic: &[
        row(Space, "mix", Add(0.22), true),
        row(Brightness, "damping", Add(0.35), false),
    ],
    extra: &[
        row(Decay, "decay_s", Ratio(1.5), true),
        row(Release, "decay_s", Ratio(1.5), true),
        row(Width, "width", Add(0.35), true),
        row(Metallic, "drip", Add(0.35), true),
    ],
    probe: &[
        row(Grit, "drive", Add(0.35), true),
        row(Body, "low_cut_hz", Ratio(1.5), false),
    ],
};

const FX_ANALOG_DELAY: &Rows = &Rows {
    classic: &[
        row(Space, "mix", Add(0.22), true),
        row(Brightness, "tone", Add(0.35), true),
    ],
    extra: &[
        row(Release, "feedback", Add(0.25), true),
        row(Motion, "wow_flutter", Add(0.35), true),
        row(Width, "width", Add(0.35), true),
        row(Grit, "saturation", Add(0.35), true),
    ],
    probe: &[
        row(Motion, "mod_rate_hz", Ratio(1.5), true),
        row(Detune, "wow_flutter", Add(0.35), true),
    ],
};

const FX_STUDIO_MIC: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Space, "room_mic", Add(0.3), true),
        row(Width, "width", Add(0.5), true),
    ],
    probe: &[
        row(Space, "distance_m", Ratio(1.5), true),
        row(Body, "distance_m", Ratio(1.5), false),
        row(Release, "room_mic", Add(0.3), true),
        row(Width, "room_mic", Add(0.3), true),
        row(Grit, "preamp", Add(0.4), true),
    ],
};

const FX_GRAIN_DELAY: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Space, "mix", Add(0.2), true),
        row(Motion, "spray", Add(0.25), true),
        row(Width, "spread", Add(0.3), true),
        row(Release, "feedback", Add(0.25), true),
    ],
    probe: &[
        row(Motion, "mix", Add(0.2), true),
        row(Width, "mix", Add(0.2), true),
        row(Release, "mix", Add(0.2), true),
    ],
};

const FX_PHASER: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Motion, "mix", Add(0.35), true),
        row(Resonance, "feedback", Add(0.35), true),
    ],
    probe: &[row(Motion, "depth", Add(0.3), true)],
};

const FX_FLANGER: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Motion, "mix", Add(0.35), true),
        row(Resonance, "feedback", Add(0.35), true),
        row(Metallic, "mix", Add(0.35), true),
    ],
    probe: &[
        row(Motion, "depth_ms", Add(2.0), true),
        row(Metallic, "feedback", Add(0.35), true),
    ],
};

const FX_BITCRUSH: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Grit, "bits", Add(4.0), false),
        row(Noise, "downsample", Add(6.0), true),
    ],
    probe: &[
        row(Grit, "mix", Add(0.35), true),
        row(Grit, "downsample", Add(6.0), true),
        row(Noise, "bits", Add(4.0), false),
        row(Noise, "mix", Add(0.35), true),
    ],
};

const FX_CLIPPER: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Grit, "drive_db", Add(8.0), true),
        row(Punch, "drive_db", Add(8.0), false),
    ],
    probe: &[row(Grit, "mix", Add(0.35), true)],
};

const FX_COMPRESSOR: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Punch, "threshold_db", Add(8.0), true),
        row(Attack, "attack_ms", Ratio(1.5), true),
        row(Decay, "release_ms", Ratio(1.5), false),
    ],
    probe: &[
        row(Punch, "attack_ms", Ratio(1.5), true),
        row(Punch, "ratio", Ratio(1.0), false),
    ],
};

const FX_VIRTUAL_BASS: &Rows = &Rows {
    classic: &[],
    extra: &[row(Body, "amount", Add(0.3), true)],
    probe: &[],
};

const FX_AUTO_FILTER: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Brightness, "cutoff", Ratio(1.5), true),
        row(Motion, "depth", Add(1.5), true),
        row(Resonance, "resonance", Add(0.3), true),
    ],
    probe: &[],
};

const FX_RESONANCE: &Rows = &Rows {
    classic: &[],
    extra: &[row(Resonance, "depth_db", Add(6.0), false)],
    probe: &[row(Resonance, "mix", Add(0.4), false)],
};

const FX_DYNAMIC_EQ: &Rows = &Rows {
    classic: &[],
    extra: &[row(Presence, "range_db", Add(6.0), false)],
    probe: &[],
};

const FX_DEESSER: &Rows = &Rows {
    classic: &[],
    extra: &[row(Air, "range_db", Add(6.0), false)],
    probe: &[],
};

const FX_TREMOLO: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Motion, "depth", Add(0.35), true),
        row(Width, "stereo", Add(0.4), true),
    ],
    probe: &[],
};

const FX_VOLUME_SHAPER: &Rows = &Rows {
    classic: &[],
    extra: &[row(Motion, "depth_db", Add(8.0), true)],
    probe: &[],
};

const FX_TRANCE_GATE: &Rows = &Rows {
    classic: &[],
    extra: &[row(Motion, "depth", Add(0.4), true)],
    probe: &[],
};

const FX_GATE: &Rows = &Rows {
    classic: &[],
    extra: &[row(Release, "release_ms", Ratio(1.5), true)],
    probe: &[],
};

const FX_VOCODER: &Rows = &Rows {
    classic: &[],
    extra: &[
        row(Noise, "unvoiced", Add(0.25), true),
        row(Release, "release_ms", Add(40.0), true),
    ],
    probe: &[],
};

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::ParamRange;

    /// 表のつまみは全部、数のつまみとして本当にある
    #[test]
    fn every_row_names_a_real_numeric_param() {
        let check = |device: &str, rows: &Rows, specs: Option<&[glaux_core::ParamSpec]>| {
            for r in rows.candidates() {
                for p in r.param.split('+') {
                    let ok = specs.unwrap_or(&[]).iter().any(|s| {
                        s.name == p
                            && matches!(s.range, ParamRange::Float { .. } | ParamRange::Int { .. })
                    });
                    assert!(ok, "{device}: {p} が無い");
                }
            }
        };
        let mut without = Vec::new();
        for i in glaux_dsp::instrument_catalog() {
            check(i.name, instrument_rows(i.name), Some(i.params));
            if instrument_rows(i.name).table().next().is_none() {
                without.push(i.name);
            }
        }
        // SFZ も同じ音源で鳴る
        assert_eq!(without, ["sf2"], "音色のつまみが無いのは sf2 だけ");
        for e in glaux_dsp::effect_catalog() {
            check(e.name, effect_rows(e.name), Some(e.params));
        }
    }

    /// 1 つの音源の中で、同じ軸に同じつまみを 2 回書かない
    #[test]
    fn no_duplicate_rows() {
        let instruments = glaux_dsp::instrument_catalog();
        let effects = glaux_dsp::effect_catalog();
        let rows = instruments.iter().map(|i| instrument_rows(i.name));
        for rows in rows.chain(effects.iter().map(|e| effect_rows(e.name))) {
            let all: Vec<_> = rows.candidates().map(|r| (r.axis, r.param)).collect();
            for (i, a) in all.iter().enumerate() {
                assert!(!all[..i].contains(a), "{a:?} が 2 回ある");
            }
        }
    }
}
