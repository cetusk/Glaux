//! 多楽器自動譜起こし: **YourMT3+ (`YPTF.MoE+Multi`, Apache-2.0)** の純 Rust ONNX 推論。
//!
//! - 論文: Chang et al., *YourMT3+: Multi-instrument Music Transcription with Enhanced
//!   Transformer Architectures and Cross-dataset Stem Augmentation* (MLSP 2024, arXiv:2407.04822)
//! - 重み: Apache-2.0（`encoder.onnx` 約 93MB + `decoder_step.onnx` 約 88MB = 計 181MB）
//! - 推論: pure Rust の `tract-onnx`（ネイティブ DLL・Python 不要）。大きいので同梱せず、
//!   [`model_dir`] に取得されたファイルを読む（[`crate::clap`] と同じオンデマンド方式）。
//! - 処理: 16kHz リサンプル → 2.048 秒(32,767 サンプル)セグメント分割 → `f64` STFT
//!   (n_fft=2048, hop=300, periodic hann, center reflect pad, DC 除外 1024 ビン, log + min-max) →
//!   `encoder.onnx` → 13 チャンネル並列自己回帰デコード (`decoder_step.onnx` + KV キャッシュ +
//!   EOS 完了チャンネルの compaction) → MT3 `event2note` + セグメント跨ぎ `tie` 結合。

use crate::MlError;
use rustfft::{num_complex::Complex, FftPlanner};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tract_onnx::prelude::*;

pub const SAMPLE_RATE: f32 = 16_000.0;
const SEG_SAMPLES: usize = 32_767;
const N_FFT: usize = 2048;
const HOP: usize = 300;
const T_ENC: usize = 110;
const N_BINS: usize = 1024;
const L_LAYERS: usize = 8;
const N_HEADS: usize = 6;
const D_KV: usize = 64;
const CHANNELS: usize = 13;
const MAX_TOKENS: usize = 256;
const EOS_TOKEN: i64 = 1;
const TIE_TOKEN: i64 = 339;
const TPS: f64 = 100.0;

pub const ENCODER_FILE: &str = "encoder.onnx";
pub const DECODER_FILE: &str = "decoder_step.onnx";

/// 取得元（リビジョン固定）と SHA-256・バイト数
pub const ENCODER_URL: &str = "https://huggingface.co/ONLY4DarkKnight/YourMT3-plus-onnx/resolve/7f0d7c26a90ce1bcff74d3938f84db570a74abab/encoder.onnx";
pub const ENCODER_SHA256: &str = "c1bd9de8bb59e6320b6eaec51ae730ac22636024efd17c6329670bb82cddb307";
pub const ENCODER_BYTES: u64 = 97_415_964;

pub const DECODER_URL: &str = "https://huggingface.co/ONLY4DarkKnight/YourMT3-plus-onnx/resolve/7f0d7c26a90ce1bcff74d3938f84db570a74abab/decoder_step.onnx";
pub const DECODER_SHA256: &str = "cf03a33ffaaa54402b712df8637b2de0d03fb82600628edf958e1ae8ee5cb3f6";
pub const DECODER_BYTES: u64 = 92_788_188;

/// 合計ダウンロードサイズ（バイト）
pub const TOTAL_BYTES: u64 = ENCODER_BYTES + DECODER_BYTES;

/// YourMT3+ が出力する楽器付きノート（秒単位）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultiTrackNote {
    pub start_sec: f64,
    pub end_sec: f64,
    pub pitch: u8,
    /// GM プログラム番号（0..=127、ドラムは 128）
    pub program: u8,
    pub is_drum: bool,
}

/// YourMT3+ の GM プログラム大分類（`vocab.json` の `programs` 定義と 1 対 1）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InstrumentGroup {
    Drums,
    Bass,
    GuitarClean,
    GuitarDist,
    AcousticPiano,
    ElectricPiano,
    Organ,
    Strings,
    Brass,
    Reed,
    Pipe,
    SynthLead,
    SynthPad,
    Vocal,
    ChromaticPerc,
}

pub fn instrument_group(program: u8, is_drum: bool) -> InstrumentGroup {
    if is_drum || program >= 128 {
        return InstrumentGroup::Drums;
    }
    match program {
        0 | 1 | 3 | 6 | 7 => InstrumentGroup::AcousticPiano,
        2 | 4 | 5 => InstrumentGroup::ElectricPiano,
        8..=15 => InstrumentGroup::ChromaticPerc,
        16..=23 => InstrumentGroup::Organ,
        24..=27 => InstrumentGroup::GuitarClean,
        28..=31 => InstrumentGroup::GuitarDist,
        32..=39 => InstrumentGroup::Bass,
        40..=55 => InstrumentGroup::Strings,
        56..=63 => InstrumentGroup::Brass,
        64..=71 => InstrumentGroup::Reed,
        72..=79 => InstrumentGroup::Pipe,
        80..=87 => InstrumentGroup::SynthLead,
        88..=95 => InstrumentGroup::SynthPad,
        100 | 101 => InstrumentGroup::Vocal,
        _ => InstrumentGroup::SynthLead,
    }
}

/// モデル置き場。`GLAUX_YOURMT3_DIR` があればそのフォルダ、
/// 無ければ設定ディレクトリ（`%APPDATA%\glaux\models\yourmt3` / `~/.config/glaux/models/yourmt3`）。
pub fn model_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("GLAUX_YOURMT3_DIR") {
        return PathBuf::from(p);
    }
    let base = std::env::var("APPDATA")
        .or_else(|_| std::env::var("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .unwrap_or_else(|_| ".".to_owned());
            PathBuf::from(home).join(".config")
        });
    base.join("glaux").join("models").join("yourmt3")
}

pub fn encoder_path() -> PathBuf {
    model_dir().join(ENCODER_FILE)
}

pub fn decoder_path() -> PathBuf {
    model_dir().join(DECODER_FILE)
}

/// YourMT3+ モデルが利用可能か（encoder / decoder 両ファイルが揃っているか）
pub fn available() -> bool {
    encoder_path().is_file() && decoder_path().is_file()
}

type Plan = Arc<TypedSimplePlan>;

struct LoadedPlans {
    encoder: Plan,
    decoder: Plan,
    /// decoder が動的キャッシュ長 S を受け付けるか（false なら固定 S = MAX_TOKENS）
    dynamic_s: bool,
    /// decoder の入力スロット順（"ids", "pos", "pk_0", ...）
    dec_input_names: Vec<String>,
}

const IDLE_RELEASE: std::time::Duration = std::time::Duration::from_secs(5 * 60);
type Cached = Option<(PathBuf, Arc<LoadedPlans>, std::time::Instant)>;

fn cache() -> &'static Mutex<Cached> {
    static CACHE: OnceLock<Mutex<Cached>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("glaux-ymt3-release".into())
            .spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                if let Ok(mut c) = cache().lock() {
                    if c.as_ref()
                        .is_some_and(|(_, _, t)| t.elapsed() > IDLE_RELEASE)
                    {
                        *c = None;
                    }
                }
            });
        Mutex::new(None)
    })
}

fn load_plans(dir: &Path) -> TractResult<LoadedPlans> {
    let enc_path = dir.join(ENCODER_FILE);
    let dec_path = dir.join(DECODER_FILE);

    let enc = tract_onnx::onnx()
        .model_for_path(&enc_path)?
        .with_input_fact(0, f32::fact([1, T_ENC, N_BINS]).into())?
        .into_optimized()?
        .into_runnable()?;

    // まず動的 (N, S) での最適化を試み、未対応なら N のみ動的・S=256 固定へフォールバック
    let build_dec = |dynamic_s: bool| -> TractResult<(Plan, Vec<String>)> {
        let mut dm = tract_onnx::onnx().model_for_path(&dec_path)?;
        let sym_n = dm.symbols.sym("N");
        let s_dim = if dynamic_s {
            dm.symbols.sym("S").to_dim()
        } else {
            (MAX_TOKENS as i64).into()
        };
        let names: Vec<String> = dm
            .inputs
            .iter()
            .map(|i| dm.node(i.node).name.clone())
            .collect();
        for (i, name) in names.iter().enumerate() {
            let fact: InferenceFact = if name == "ids" {
                i64::fact(&[sym_n.to_dim()]).into()
            } else if name == "pos" {
                i64::fact([1]).into()
            } else if name.starts_with("pk_") {
                f32::fact(&[
                    sym_n.to_dim(),
                    (N_HEADS as i64).into(),
                    (D_KV as i64).into(),
                    s_dim.clone(),
                ])
                .into()
            } else if name.starts_with("pv_") {
                f32::fact(&[
                    sym_n.to_dim(),
                    (N_HEADS as i64).into(),
                    s_dim.clone(),
                    (D_KV as i64).into(),
                ])
                .into()
            } else if name.starts_with("ck_") {
                f32::fact(&[
                    sym_n.to_dim(),
                    (N_HEADS as i64).into(),
                    (D_KV as i64).into(),
                    (T_ENC as i64).into(),
                ])
                .into()
            } else if name.starts_with("cv_") {
                f32::fact(&[
                    sym_n.to_dim(),
                    (N_HEADS as i64).into(),
                    (T_ENC as i64).into(),
                    (D_KV as i64).into(),
                ])
                .into()
            } else {
                return Err(TractError::msg(format!("未知の decoder 入力: {name}")));
            };
            dm = dm.with_input_fact(i, fact)?;
        }
        let plan = dm.into_optimized()?.into_runnable()?;
        Ok((plan, names))
    };

    let (dec, names, dynamic_s) = match build_dec(true) {
        Ok((p, n)) => (p, n, true),
        Err(_) => {
            let (p, n) = build_dec(false)?;
            (p, n, false)
        }
    };

    Ok(LoadedPlans {
        encoder: enc,
        decoder: dec,
        dynamic_s,
        dec_input_names: names,
    })
}

fn plans() -> Result<Arc<LoadedPlans>, MlError> {
    let dir = model_dir();
    let mut guard = cache().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((p, loaded, t)) = guard.as_mut() {
        if *p == dir {
            *t = std::time::Instant::now();
            return Ok(Arc::clone(loaded));
        }
    }
    if !dir.join(ENCODER_FILE).is_file() || !dir.join(DECODER_FILE).is_file() {
        return Err(MlError::Model(format!(
            "YourMT3+ モデルが見つかりません: {}",
            dir.display()
        )));
    }
    // ロード中にロックを握り続けないよう一旦外す
    drop(guard);
    let loaded = Arc::new(load_plans(&dir).map_err(|e| MlError::Model(e.to_string()))?);
    let mut guard = cache().lock().unwrap_or_else(PoisonError::into_inner);
    *guard = Some((dir, Arc::clone(&loaded), std::time::Instant::now()));
    Ok(loaded)
}

/// 窓付き Sinc（Lanczos-4 相当・折り返し防止帯域制限付き）で 16kHz へリサンプルする
fn resample_to_16k(frames: &[f32], sr: f32) -> Vec<f32> {
    if frames.is_empty() || sr <= 0.0 {
        return Vec::new();
    }
    if (sr - SAMPLE_RATE).abs() < 1.0 {
        return frames.to_vec();
    }
    let ratio = sr as f64 / SAMPLE_RATE as f64;
    let out_len = ((frames.len() as f64) / ratio).round().max(1.0) as usize;
    let cutoff = (1.0 / ratio).min(1.0);
    let half_w = if ratio > 1.0 {
        (4.0 * ratio).ceil() as isize
    } else {
        4isize
    };
    let n = frames.len() as isize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let center = i as f64 * ratio;
        let c_i = center.floor() as isize;
        let mut sum = 0.0f64;
        let mut wsum = 0.0f64;
        for k in (c_i - half_w)..=(c_i + half_w) {
            if k < 0 || k >= n {
                continue;
            }
            let x = center - k as f64;
            let a = half_w as f64;
            let ax = x.abs();
            if ax >= a {
                continue;
            }
            let sinc_x = cutoff * x;
            let s = if sinc_x.abs() < 1e-9 {
                1.0
            } else {
                let px = std::f64::consts::PI * sinc_x;
                px.sin() / px
            };
            // Hann 窓
            let win = 0.5 * (1.0 + (std::f64::consts::PI * x / a).cos());
            let w = s * win;
            sum += frames[k as usize] as f64 * w;
            wsum += w;
        }
        out.push(if wsum.abs() > 1e-9 {
            (sum / wsum) as f32
        } else {
            0.0
        });
    }
    out
}

/// `ort_infer.py::spectrogram_np` と厳密一致する `f64` STFT + log + min-max 正規化。
/// 入力: 32,767 サンプル、出力: `[1, 110, 1024]` の `f32` フラット配列。
fn segment_spectrogram(seg: &[f32]) -> Vec<f32> {
    let pad = N_FFT / 2; // 1024
    let mut padded = vec![0.0f64; seg.len() + 2 * pad];
    // reflect パディング（numpy mode="reflect" と同一）
    let n = seg.len();
    for (i, slot) in padded.iter_mut().enumerate().take(pad) {
        let src = (pad - i).min(n.saturating_sub(1));
        *slot = seg[src] as f64;
    }
    for (i, &s) in seg.iter().enumerate() {
        padded[pad + i] = s as f64;
    }
    for i in 0..pad {
        let src = n.saturating_sub(2).saturating_sub(i);
        padded[pad + n + i] = seg[src] as f64;
    }

    let win: Vec<f64> = (0..N_FFT)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N_FFT as f64).cos())
        .collect();
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(N_FFT);
    let mut buf = vec![Complex::new(0.0f64, 0.0f64); N_FFT];

    let mut lg = vec![0.0f64; T_ENC * N_BINS];
    let mut mn = f64::INFINITY;
    let mut mx = f64::NEG_INFINITY;

    for t in 0..T_ENC {
        let off = t * HOP;
        for i in 0..N_FFT {
            let x = padded.get(off + i).copied().unwrap_or(0.0);
            buf[i] = Complex::new(x * win[i], 0.0);
        }
        fft.process(&mut buf);
        let row = &mut lg[t * N_BINS..(t + 1) * N_BINS];
        for b in 0..N_BINS {
            // DC (bin 0) を除いた bin 1..=1024
            let v = (buf[b + 1].norm() + 1e-5).ln();
            row[b] = v;
            if v < mn {
                mn = v;
            }
            if v > mx {
                mx = v;
            }
        }
    }

    let denom = mx - mn + 0.008;
    lg.into_iter().map(|v| ((v - mn) / denom) as f32).collect()
}

/// `[N, 6, 64, S]`（または `[N, 6, S, 64]`）の行 compaction（`keep_indices` の行だけ詰める）
fn compact_rows_4d(src: &[f32], stride_per_row: usize, keep: &[usize]) -> Vec<f32> {
    let mut dst = Vec::with_capacity(keep.len() * stride_per_row);
    for &r in keep {
        let off = r * stride_per_row;
        dst.extend_from_slice(&src[off..off + stride_per_row]);
    }
    dst
}

/// `pk`: `[N, 6, 64, S]` のキャッシュ長 `s_old` → `s_new` へ拡張
fn grow_pk(src: &[f32], n: usize, s_old: usize, s_new: usize) -> Vec<f32> {
    let mut dst = vec![0.0f32; n * N_HEADS * D_KV * s_new];
    let outer = n * N_HEADS * D_KV;
    for o in 0..outer {
        let s_off = o * s_old;
        let d_off = o * s_new;
        dst[d_off..d_off + s_old].copy_from_slice(&src[s_off..s_off + s_old]);
    }
    dst
}

/// `pv`: `[N, 6, S, 64]` のキャッシュ長 `s_old` → `s_new` へ拡張
fn grow_pv(src: &[f32], n: usize, s_old: usize, s_new: usize) -> Vec<f32> {
    let mut dst = vec![0.0f32; n * N_HEADS * s_new * D_KV];
    let outer = n * N_HEADS;
    for o in 0..outer {
        let s_off = o * s_old * D_KV;
        let d_off = o * s_new * D_KV;
        dst[d_off..d_off + s_old * D_KV].copy_from_slice(&src[s_off..s_off + s_old * D_KV]);
    }
    dst
}

/// 1 セグメント（2.048 秒）をエンコード＆13 チャンネル自己回帰デコードする
fn infer_segment(loaded: &LoadedPlans, seg: &[f32]) -> Result<[Vec<i64>; CHANNELS], MlError> {
    let spec_data = segment_spectrogram(seg);
    let spec = tract_ndarray::Array3::from_shape_vec((1, T_ENC, N_BINS), spec_data)
        .map_err(|e| MlError::Inference(e.to_string()))?
        .into_tensor();

    let kv = loaded
        .encoder
        .run(tvec!(spec.into()))
        .map_err(|e| MlError::Inference(e.to_string()))?;

    let to_f32_vec = |tv: &TValue| -> Result<Vec<f32>, MlError> {
        let view = tv
            .to_plain_array_view::<f32>()
            .map_err(|e| MlError::Inference(e.to_string()))?;
        Ok(match view.as_slice() {
            Some(s) => s.to_vec(),
            None => view.iter().copied().collect(),
        })
    };

    let mut ck: Vec<Vec<f32>> = (0..L_LAYERS)
        .map(|i| to_f32_vec(&kv[i]))
        .collect::<Result<_, _>>()?;
    let mut cv: Vec<Vec<f32>> = (0..L_LAYERS)
        .map(|i| to_f32_vec(&kv[L_LAYERS + i]))
        .collect::<Result<_, _>>()?;

    let mut alive: Vec<usize> = (0..CHANNELS).collect();
    let mut out: [Vec<i64>; CHANNELS] = std::array::from_fn(|_| Vec::new());
    let mut cur_s = if loaded.dynamic_s { 64 } else { MAX_TOKENS };
    let mut pk: Vec<Vec<f32>> = (0..L_LAYERS)
        .map(|_| vec![0.0f32; CHANNELS * N_HEADS * D_KV * cur_s])
        .collect();
    let mut pv: Vec<Vec<f32>> = (0..L_LAYERS)
        .map(|_| vec![0.0f32; CHANNELS * N_HEADS * cur_s * D_KV])
        .collect();
    let mut ids: Vec<i64> = vec![0; CHANNELS];

    for pos in 0..MAX_TOKENS {
        let n = alive.len();
        if n == 0 {
            break;
        }
        if pos >= cur_s {
            let next_s = (cur_s * 2).min(MAX_TOKENS);
            for i in 0..L_LAYERS {
                pk[i] = grow_pk(&pk[i], n, cur_s, next_s);
                pv[i] = grow_pv(&pv[i], n, cur_s, next_s);
            }
            cur_s = next_s;
        }

        let mut feeds: TVec<TValue> = TVec::with_capacity(loaded.dec_input_names.len());
        for name in &loaded.dec_input_names {
            if name == "ids" {
                let t = tract_ndarray::Array1::from_vec(ids.clone()).into_tensor();
                feeds.push(t.into());
            } else if name == "pos" {
                let t = tract_ndarray::Array1::from_vec(vec![pos as i64]).into_tensor();
                feeds.push(t.into());
            } else if let Some(idx_s) = name.strip_prefix("pk_") {
                let l: usize = idx_s.parse().unwrap_or(0);
                let t =
                    tract_ndarray::Array4::from_shape_vec((n, N_HEADS, D_KV, cur_s), pk[l].clone())
                        .map_err(|e| MlError::Inference(e.to_string()))?
                        .into_tensor();
                feeds.push(t.into());
            } else if let Some(idx_s) = name.strip_prefix("pv_") {
                let l: usize = idx_s.parse().unwrap_or(0);
                let t =
                    tract_ndarray::Array4::from_shape_vec((n, N_HEADS, cur_s, D_KV), pv[l].clone())
                        .map_err(|e| MlError::Inference(e.to_string()))?
                        .into_tensor();
                feeds.push(t.into());
            } else if let Some(idx_s) = name.strip_prefix("ck_") {
                let l: usize = idx_s.parse().unwrap_or(0);
                let t =
                    tract_ndarray::Array4::from_shape_vec((n, N_HEADS, D_KV, T_ENC), ck[l].clone())
                        .map_err(|e| MlError::Inference(e.to_string()))?
                        .into_tensor();
                feeds.push(t.into());
            } else if let Some(idx_s) = name.strip_prefix("cv_") {
                let l: usize = idx_s.parse().unwrap_or(0);
                let t =
                    tract_ndarray::Array4::from_shape_vec((n, N_HEADS, T_ENC, D_KV), cv[l].clone())
                        .map_err(|e| MlError::Inference(e.to_string()))?
                        .into_tensor();
                feeds.push(t.into());
            }
        }

        let res = loaded
            .decoder
            .run(feeds)
            .map_err(|e| MlError::Inference(e.to_string()))?;

        let nxt_view = res[0]
            .to_plain_array_view::<i64>()
            .map_err(|e| MlError::Inference(e.to_string()))?;
        let nxt: Vec<i64> = nxt_view.iter().copied().collect();

        // 新しい K/V をキャッシュの pos 列へ書き込む
        for l in 0..L_LAYERS {
            let nk = to_f32_vec(&res[2 + l])?;
            let nv = to_f32_vec(&res[2 + L_LAYERS + l])?;
            // pk[l]: [n, 6, 64, cur_s], nk: [n, 6, 64]
            let pk_l = &mut pk[l];
            for row in 0..(n * N_HEADS * D_KV) {
                pk_l[row * cur_s + pos] = nk[row];
            }
            // pv[l]: [n, 6, cur_s, 64], nv: [n, 6, 64]
            let pv_l = &mut pv[l];
            for nh in 0..(n * N_HEADS) {
                let dst_off = (nh * cur_s + pos) * D_KV;
                let src_off = nh * D_KV;
                pv_l[dst_off..dst_off + D_KV].copy_from_slice(&nv[src_off..src_off + D_KV]);
            }
        }

        // トークン記録と EOS 判定（第 0 ステップは原版仕様通り EOS 判定しない）
        let mut keep_local = Vec::with_capacity(n);
        let mut next_alive = Vec::with_capacity(n);
        let mut next_ids = Vec::with_capacity(n);
        for (j, &ch) in alive.iter().enumerate() {
            let tok = nxt[j];
            out[ch].push(tok);
            let done = pos >= 1 && tok == EOS_TOKEN;
            if !done {
                keep_local.push(j);
                next_alive.push(ch);
                next_ids.push(tok);
            }
        }

        if keep_local.is_empty() {
            break;
        }
        if keep_local.len() < n {
            // 完了チャンネルをバッチから即除外して以後のステップを高速化
            let ck_stride = N_HEADS * D_KV * T_ENC;
            let cv_stride = N_HEADS * T_ENC * D_KV;
            let pk_stride = N_HEADS * D_KV * cur_s;
            let pv_stride = N_HEADS * cur_s * D_KV;
            for l in 0..L_LAYERS {
                ck[l] = compact_rows_4d(&ck[l], ck_stride, &keep_local);
                cv[l] = compact_rows_4d(&cv[l], cv_stride, &keep_local);
                pk[l] = compact_rows_4d(&pk[l], pk_stride, &keep_local);
                pv[l] = compact_rows_4d(&pv[l], pv_stride, &keep_local);
            }
        }
        alive = next_alive;
        ids = next_ids;
    }

    Ok(out)
}

/// 13 チャンネル × 全セグメントのトークン列から、セグメント跨ぎ `tie` を結合しつつノート列を復元する。
pub fn decode_tokens_to_notes(
    seg_rows: &[[Vec<i64>; CHANNELS]],
    total_secs: f64,
) -> Vec<MultiTrackNote> {
    let mut notes = Vec::new();
    let seg_dur = SEG_SAMPLES as f64 / SAMPLE_RATE as f64;

    for ch in 0..CHANNELS {
        // 現在鳴り続けている音: (program, pitch) -> onset_sec
        let mut active: BTreeMap<(u8, u8), f64> = BTreeMap::new();

        for (seg_idx, seg) in seg_rows.iter().enumerate() {
            let seg_start = seg_idx as f64 * seg_dur;
            let tokens = &seg[ch];

            // セグメント内の `TIE_TOKEN (339)` の位置を探す
            let tie_pos = tokens.iter().position(|&t| t == TIE_TOKEN);

            // 1. Tie セクション（前セグメントから継続中の音を特定）
            let mut tied: BTreeSet<(u8, u8)> = BTreeSet::new();
            if let Some(tp) = tie_pos {
                let mut cur_prog = 0u8;
                for &tok in &tokens[..tp] {
                    if (340..=467).contains(&tok) {
                        cur_prog = (tok - 340) as u8;
                    } else if (209..=336).contains(&tok) {
                        tied.insert((cur_prog, (tok - 209) as u8));
                    }
                }
            }
            // Tie セクションに含まれなかった継続音は、このセグメント頭で音オフ
            let to_close: Vec<((u8, u8), f64)> = active
                .iter()
                .filter(|(k, _)| !tied.contains(*k))
                .map(|(&k, &on)| (k, on))
                .collect();
            for ((prog, pitch), on) in to_close {
                active.remove(&(prog, pitch));
                let off = seg_start.max(on + 0.03);
                notes.push(MultiTrackNote {
                    start_sec: on,
                    end_sec: off,
                    pitch,
                    program: prog,
                    is_drum: false,
                });
            }

            // 2. メインセクション（Tie の直後、無ければ先頭から）
            let body_start = tie_pos.map_or(0, |tp| tp + 1);
            let mut cur_time = seg_start;
            let mut cur_prog = 0u8;
            let mut cur_vel = 1u8;

            for &tok in &tokens[body_start..] {
                if tok == EOS_TOKEN || tok == 0 {
                    break;
                }
                match tok {
                    3..=208 => {
                        let shift = (tok - 3) as f64 / TPS;
                        cur_time = (seg_start + shift).min(seg_start + seg_dur);
                    }
                    340..=467 => {
                        cur_prog = (tok - 340) as u8;
                    }
                    337 => cur_vel = 0,
                    338 => cur_vel = 1,
                    209..=336 => {
                        let pitch = (tok - 209) as u8;
                        let key = (cur_prog, pitch);
                        if cur_vel > 0 {
                            // すでに鳴っていれば一旦閉じて再発音
                            if let Some(prev_on) = active.insert(key, cur_time) {
                                if cur_time > prev_on + 0.015 {
                                    notes.push(MultiTrackNote {
                                        start_sec: prev_on,
                                        end_sec: cur_time,
                                        pitch,
                                        program: cur_prog,
                                        is_drum: false,
                                    });
                                }
                            }
                        } else if let Some(on) = active.remove(&key) {
                            let off = cur_time.max(on + 0.03);
                            notes.push(MultiTrackNote {
                                start_sec: on,
                                end_sec: off,
                                pitch,
                                program: cur_prog,
                                is_drum: false,
                            });
                        }
                    }
                    468..=595 => {
                        let drum_pitch = (tok - 468) as u8;
                        notes.push(MultiTrackNote {
                            start_sec: cur_time,
                            end_sec: (cur_time + 0.05).min(total_secs.max(cur_time + 0.03)),
                            pitch: drum_pitch,
                            program: 128,
                            is_drum: true,
                        });
                    }
                    _ => {}
                }
            }
        }

        // 曲末で残っている継続音を閉じる
        let song_end = total_secs.max(0.05);
        for ((prog, pitch), on) in active {
            let off = song_end.min(on + 2.5).max(on + 0.04);
            notes.push(MultiTrackNote {
                start_sec: on,
                end_sec: off,
                pitch,
                program: prog,
                is_drum: false,
            });
        }
    }

    // 重複チャンネル由来の完全同一ノート（±15ms・同一 program/pitch/is_drum）を整理
    notes.sort_by(|a, b| {
        a.start_sec
            .total_cmp(&b.start_sec)
            .then(a.is_drum.cmp(&b.is_drum))
            .then(a.program.cmp(&b.program))
            .then(a.pitch.cmp(&b.pitch))
    });
    let mut deduped: Vec<MultiTrackNote> = Vec::with_capacity(notes.len());
    for n in notes {
        let dup = deduped.iter().rev().take(16).any(|p| {
            p.is_drum == n.is_drum
                && p.program == n.program
                && p.pitch == n.pitch
                && (p.start_sec - n.start_sec).abs() <= 0.018
        });
        if !dup && n.start_sec < total_secs + 0.05 {
            deduped.push(n);
        }
    }
    deduped
}

/// モノラル音声から YourMT3+ で多楽器ノート列（ドラム・ベース・ギター・ピアノ・シンセ等）を直接起こす。
pub fn transcribe(frames: &[f32], sample_rate: f32) -> Result<Vec<MultiTrackNote>, MlError> {
    if frames.is_empty() || sample_rate <= 0.0 {
        return Ok(Vec::new());
    }
    let loaded = plans()?;
    let total_secs = frames.len() as f64 / sample_rate as f64;
    let audio_16k = resample_to_16k(frames, sample_rate);
    let n_segs = audio_16k.len().div_ceil(SEG_SAMPLES).max(1);

    let mut segs: Vec<Vec<f32>> = Vec::with_capacity(n_segs);
    for i in 0..n_segs {
        let start = i * SEG_SAMPLES;
        let end = (start + SEG_SAMPLES).min(audio_16k.len());
        let mut s = vec![0.0f32; SEG_SAMPLES];
        if start < end {
            s[..end - start].copy_from_slice(&audio_16k[start..end]);
        }
        segs.push(s);
    }

    // 最大 4 スレッドでセグメント並列推論（tract の 1 推論が軽量・独立なので線形に高速化）
    let n_threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4))
        .unwrap_or(2)
        .min(n_segs);

    type SegSlot = Option<Result<[Vec<i64>; CHANNELS], MlError>>;
    let results: Mutex<Vec<SegSlot>> = Mutex::new((0..n_segs).map(|_| None).collect());
    let next_idx = std::sync::atomic::AtomicUsize::new(0);

    std::thread::scope(|s| {
        for _ in 0..n_threads {
            let loaded_ref = Arc::clone(&loaded);
            let segs_ref = &segs;
            let results_ref = &results;
            let next_ref = &next_idx;
            s.spawn(move || loop {
                let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if idx >= segs_ref.len() {
                    break;
                }
                let r = infer_segment(&loaded_ref, &segs_ref[idx]);
                if let Ok(mut guard) = results_ref.lock() {
                    guard[idx] = Some(r);
                }
            });
        }
    });

    let raw = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    let mut rows = Vec::with_capacity(n_segs);
    for slot in raw {
        let r = slot.ok_or_else(|| MlError::Inference("セグメント推論が欠落しました".into()))??;
        rows.push(r);
    }

    Ok(decode_tokens_to_notes(&rows, total_secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_tie_and_drum_and_pitched_events_across_segments() {
        // セグメント 0: ch0 で program=33 (Bass), t=0.10s に pitch=40 を Note On（オフにせず跨ぐ）
        //               ch1 で t=0.50s に drum=36 (Kick)
        // セグメント 1: ch0 で tie 前に program=33, pitch=40 を継続宣言 → tie → t=+0.20s で Note Off
        let mut seg0: [Vec<i64>; CHANNELS] = std::array::from_fn(|_| vec![TIE_TOKEN, EOS_TOKEN]);
        seg0[0] = vec![
            TIE_TOKEN,
            3 + 10,   // shift 0.10s
            340 + 33, // program 33 (Bass)
            338,      // vel 1 (on)
            209 + 40, // pitch 40 (E2)
            EOS_TOKEN,
        ];
        seg0[1] = vec![
            TIE_TOKEN,
            3 + 50,   // shift 0.50s
            468 + 36, // drum 36 (Kick)
            EOS_TOKEN,
        ];

        let mut seg1: [Vec<i64>; CHANNELS] = std::array::from_fn(|_| vec![TIE_TOKEN, EOS_TOKEN]);
        seg1[0] = vec![
            340 + 33, // tie: program 33
            209 + 40, // tie: pitch 40 継続中
            TIE_TOKEN,
            3 + 20,   // shift +0.20s (2.0479 + 0.20 = 2.2479s)
            340 + 33, // program 33
            337,      // vel 0 (off)
            209 + 40, // pitch 40
            EOS_TOKEN,
        ];

        let notes = decode_tokens_to_notes(&[seg0, seg1], 4.10);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0].program, 33);
        assert_eq!(notes[0].pitch, 40);
        assert!(!notes[0].is_drum);
        assert!((notes[0].start_sec - 0.10).abs() < 1e-4);
        let seg_dur = SEG_SAMPLES as f64 / SAMPLE_RATE as f64;
        assert!((notes[0].end_sec - (seg_dur + 0.20)).abs() < 1e-4);

        assert!(notes[1].is_drum);
        assert_eq!(notes[1].pitch, 36);
        assert!((notes[1].start_sec - 0.50).abs() < 1e-4);
    }

    #[test]
    fn segment_spectrogram_has_expected_shape_and_range() {
        let seg: Vec<f32> = (0..SEG_SAMPLES)
            .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / SAMPLE_RATE).sin() * 0.5)
            .collect();
        let spec = segment_spectrogram(&seg);
        assert_eq!(spec.len(), T_ENC * N_BINS);
        assert!(spec
            .iter()
            .all(|v| v.is_finite() && *v >= -1e-4 && *v <= 1.001));
    }

    #[test]
    fn smoke_transcribe_chord_when_model_is_installed() {
        if !available() {
            return;
        }
        // ピアノ風の倍音減衰を持つ C4(60) + E4(64) + G4(67) 和音（1.8 秒）
        let sr = 44_100.0f32;
        let n = (sr * 1.8) as usize;
        let freqs = [261.63f32, 329.63, 392.00];
        let mut audio = vec![0.0f32; n];
        for (i, slot) in audio.iter_mut().enumerate() {
            let t = i as f32 / sr;
            if t < 0.08 {
                continue;
            }
            let age = t - 0.08;
            let env = (-age * 2.5).exp() * (age / 0.01).min(1.0);
            let mut s = 0.0f32;
            for &f in &freqs {
                s += (std::f32::consts::TAU * f * age).sin()
                    + 0.45 * (std::f32::consts::TAU * 2.0 * f * age).sin() * (-age * 3.0).exp()
                    + 0.2 * (std::f32::consts::TAU * 3.0 * f * age).sin() * (-age * 5.0).exp();
            }
            *slot = 0.22 * env * s;
        }
        let t0 = std::time::Instant::now();
        let notes = transcribe(&audio, sr).unwrap();
        println!(
            "YourMT3+ smoke ({:.2}s): notes={:?}",
            t0.elapsed().as_secs_f64(),
            notes
        );
        let pitches: Vec<u8> = notes
            .iter()
            .filter(|n| !n.is_drum)
            .map(|n| n.pitch)
            .collect();
        assert!(
            pitches.contains(&60) && pitches.contains(&64) && pitches.contains(&67),
            "C4/E4/G4 が YourMT3+ で検出されるはず: {notes:?}"
        );
    }
}
