//! トラックの音源とエフェクトで 1 音を、つまみを変えながら何度も鳴らす(感覚の実測用。[`crate::perceptual`])。
//!
//! [`crate::export::render_track_note`] との違い:
//! - 左右を別々に返す(広がり・残響を測るため)。音量・パン・マスターは通さない
//! - プラグイン(CLAP / VST3)は 1 度だけ作って使い回す。鳴らすたびに、動かしたことのあるつまみを全部送り直し、
//!   前の音の余韻が消えるまで空回ししてから鳴らす(前の試し鳴らしが次に残らない)
//! - 内蔵だけのトラックは、試し鳴らしを並べて行う
//!
//! プラグインは作ったスレッドから動かせないので、作る・鳴らす・捨てるを 1 つのスレッドで行うこと。

use crate::data::{build_playback_data, SampleBank};
use crate::plugins::{
    new_slots, no_slots, param_key, parse_param_key, project_plugins, OfflinePlugins, PluginOwner,
    PluginSlot, Processor, MAX_PLUGINS,
};
use crate::render::{Renderer, Shared};
use glaux_clap::{NoteMsg, ParamInfo};
use glaux_core::{
    Clip, ClipContent, ClipId, Note, NoteId, ParamPath, ParamValue, PluginSource, Project,
    TempoEvent, TempoMap, Tick, Track, TrackId, TrackKind,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// 1 音の鳴らし方
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeNote {
    pub pitch: u8,
    pub velocity: u8,
    /// 鍵盤を押している秒数
    pub hold: f64,
    /// 測る長さ(秒。押している間 + 余韻)
    pub total: f64,
    pub sample_rate: f64,
}

impl ProbeNote {
    /// 感覚の実測に使う標準の鳴らし方(1 秒押し、余韻込みで 2.5 秒)
    pub fn standard(pitch: u8) -> Self {
        ProbeNote {
            pitch: pitch.min(127),
            velocity: 100,
            hold: 1.0,
            total: 2.5,
            sample_rate: 44_100.0,
        }
    }
}

/// 左右の音
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stereo {
    pub l: Vec<f32>,
    pub r: Vec<f32>,
}

/// つまみの変更(道と、つまみの単位の値)
pub type Change = (ParamPath, f64);

/// 空回しの 1 ブロックの長さと、長さの上限(秒)
const QUIET_BLOCK: usize = 512;
const QUIET_SECS: f64 = 4.0;
/// 描き出しの 1 ブロックの長さ
const BLOCK: usize = 2048;

/// 載せたプラグイン 1 つ
struct Hosted {
    owner: PluginOwner,
    slot: usize,
    gen: u64,
    /// 曲が上書きしているつまみと、動かしたことのあるつまみの、元の値
    base: BTreeMap<u32, f64>,
    infos: Vec<(ParamInfo, f64)>,
}

/// 1 音を何度も鳴らす台
pub struct NoteProbe {
    /// 鳴らすトラックだけの曲
    project: Project,
    note: ProbeNote,
    bank: SampleBank,
    slots: Arc<[PluginSlot; MAX_PLUGINS]>,
    offline: Option<OfflinePlugins>,
    procs: Pooled,
    hosted: Vec<Hosted>,
}

/// 測る対象のトラックを、つまみを直に動かせる形にする: マクロは今の値を焼き込んで外し、オートメーション・
/// 音量・パン・ミュート・送りは外す
pub fn bare_track(track: &Track) -> Track {
    let mut t = track.shell();
    t.automation.clear();
    let mut t = t.with_macros_applied().into_owned();
    t.macros.clear();
    // プラグインのつまみに割り当てたマクロは、一定値のレーンとして焼き込まれている。それも値にする
    for lane in std::mem::take(&mut t.automation) {
        if let Some(p) = lane.points.first() {
            set_param(&mut t, &lane.target, p.value);
        }
    }
    t.mute = false;
    t.solo = false;
    t.volume_db = 0.0;
    t.pan = 0.0;
    t.sends.clear();
    t.output = None;
    if t.device.is_none() {
        t.device = Some(glaux_core::Device::builtin(glaux_dsp::DEFAULT_INSTRUMENT));
    }
    t
}

/// `track`([`bare_track`] を通したもの)のつまみ `path` の値を置く
fn set_param(track: &mut Track, path: &ParamPath, value: f64) {
    let map = match path {
        ParamPath::Device { name } => track.device.as_mut().map(|d| (&mut d.params, name)),
        ParamPath::Effect { id, name } => track
            .effects
            .iter_mut()
            .find(|e| &e.id == id)
            .map(|e| (&mut e.params, name)),
        _ => None,
    };
    if let Some((map, name)) = map {
        map.insert(name.clone(), ParamValue::Float(value));
    }
}

impl NoteProbe {
    /// `track` を鳴らす用意をする。`source` は曲(拍子と PPQ を借りる)
    pub fn new(
        source: &Project,
        track: &Track,
        note: ProbeNote,
        bank: &SampleBank,
    ) -> Result<NoteProbe, String> {
        if track.kind != TrackKind::Midi {
            return Err("音源のあるトラックだけを測れます".to_owned());
        }
        let mut p = Project::new("");
        p.ppq = source.ppq;
        p.assets = source.assets.clone();
        p.time_sig_map = source.time_sig_map.clone();
        // 120 BPM 固定(1 秒 = 1920 tick)
        p.tempo_map = TempoMap::new(vec![TempoEvent {
            tick: Tick::ZERO,
            bpm: 120.0,
        }])
        .map_err(|e| e.to_string())?;
        let mut t = bare_track(track);
        let ticks = |s: f64| Tick(((s * 1920.0) as u64).max(1));
        // 測り終わるまで止まらないように、クリップは測る長さより長く
        let mut clip = Clip::new_midi(ClipId::new(), "probe", Tick::ZERO, ticks(note.total + 1.0));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            notes.push(Note {
                locked: false,
                // 音の揺らぎの種はノートの ID から作るので、決まった ID にする
                id: NoteId::parse("nt_audition").map_err(|e| e.to_string())?,
                pos: Tick::ZERO,
                dur: ticks(note.hold),
                pitch: note.pitch,
                vel: note.velocity.clamp(1, 127),
                articulation: Default::default(),
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            });
        }
        t.clips = vec![clip];
        p.tracks = vec![t];

        let used = project_plugins(&p);
        if used.is_empty() {
            return Ok(NoteProbe {
                project: p,
                note,
                bank: bank.clone(),
                slots: no_slots().clone(),
                offline: None,
                procs: vec![],
                hosted: vec![],
            });
        }
        // 見つからないプラグインがあると、その分が無音・素通しのまま測ってしまう
        for (_, id, _, _) in &used {
            if crate::plugins::find(id).is_none() {
                return Err(format!("プラグインが見つかりません: {id}"));
            }
        }
        let slots = Arc::new(new_slots());
        let (mut offline, map) = OfflinePlugins::create(&p, note.sample_rate, &slots);
        let mut hosted = Vec::new();
        for (owner, _, _, params) in &used {
            let Some(&(slot, gen)) = map.get(owner) else {
                continue;
            };
            hosted.push(Hosted {
                owner: owner.clone(),
                slot: slot as usize,
                gen,
                base: params
                    .iter()
                    .filter_map(|(k, v)| Some((parse_param_key(k)?, v.as_f64()?)))
                    .collect(),
                infos: offline.params_of(gen),
            });
        }
        let all_ready = hosted.len() == used.len();
        let mut bank = bank.clone();
        bank.plugin_slots = map;
        let mut procs: Pooled = slots.iter().filter_map(|s| s.take_incoming()).collect();
        procs.sort_by_key(|p| p.gen);
        // 用意のときに積まれた上書き値は、鳴らすたびに自分で送るので捨てる
        for s in slots.iter() {
            while s.params.pop().is_some() {}
        }
        if !all_ready {
            offline.finish(procs);
            return Err("プラグインを起動できませんでした".to_owned());
        }
        Ok(NoteProbe {
            project: p,
            note,
            bank,
            slots,
            offline: Some(offline),
            procs,
            hosted,
        })
    }

    /// 鳴らすトラック(マクロを焼き込み、オートメーションを外したもの)
    pub fn track(&self) -> &Track {
        &self.project.tracks[0]
    }

    pub fn note(&self) -> ProbeNote {
        self.note
    }

    /// プラグインを載せているか(載せていれば、試し鳴らしは 1 つずつ)
    pub fn has_plugins(&self) -> bool {
        !self.hosted.is_empty()
    }

    /// `owner` のプラグインのつまみと今の値(曲の上書き値を反映したもの)
    pub fn plugin_params(&self, owner: &PluginOwner) -> Vec<(ParamInfo, f64)> {
        let Some(h) = self.hosted.iter().find(|h| &h.owner == owner) else {
            return vec![];
        };
        h.infos
            .iter()
            .filter(|(p, _)| crate::plugins::is_public_param(p))
            .map(|(p, v)| (p.clone(), h.base.get(&p.id).copied().unwrap_or(*v)))
            .collect()
    }

    /// つまみ `changes` を変えて 1 音鳴らす(変えていないつまみは元の値)
    pub fn render(&mut self, changes: &[Change]) -> Result<Stereo, String> {
        let mut project = self.project.clone();
        for (path, v) in changes {
            set_param(&mut project.tracks[0], path, *v);
        }
        if self.hosted.is_empty() {
            return Ok(render_note(&project, self.note, &self.bank, &self.slots).0);
        }
        self.settle(changes);
        for p in std::mem::take(&mut self.procs) {
            let slot = (p.gen as usize).saturating_sub(1).min(MAX_PLUGINS - 1);
            // 渡し口は空のはず(前の描き出しで全部回収している)
            drop(self.slots[slot].put_incoming(p));
        }
        let (out, mut back) = render_note(&project, self.note, &self.bank, &self.slots);
        back.extend(self.slots.iter().filter_map(|s| s.take_incoming()));
        back.sort_by_key(|p| p.gen);
        self.procs = back;
        if self.procs.iter().any(|p| p.clap.has_failed()) {
            return Err("プラグインの処理に失敗しました".to_owned());
        }
        Ok(out)
    }

    /// [`Self::render`] をいくつも。内蔵だけなら並べて行う。鳴らした音はすぐ `then` で数にする
    pub fn render_many<T: Send>(
        &mut self,
        jobs: &[Vec<Change>],
        then: impl Fn(&Stereo) -> T + Sync,
    ) -> Result<Vec<T>, String> {
        if self.has_plugins() {
            return jobs
                .iter()
                .map(|c| self.render(c).map(|s| then(&s)))
                .collect();
        }
        // プラグインの入れ物(スレッドをまたげない)を係に渡さないよう、使うものだけを借りる
        let (project, note, bank, slots) = (&self.project, self.note, &self.bank, &self.slots);
        Ok(crate::budget::par_map(jobs.len(), 16, |i| {
            let mut project = project.clone();
            for (path, v) in &jobs[i] {
                set_param(&mut project.tracks[0], path, *v);
            }
            then(&render_note(&project, note, bank, slots).0)
        }))
    }

    /// プラグインにつまみを送り、前の音の余韻が消えるまで空回しする
    fn settle(&mut self, changes: &[Change]) {
        let blocks = ((QUIET_SECS * self.note.sample_rate) as usize).div_ceil(QUIET_BLOCK);
        for h in &mut self.hosted {
            let mut now = h.base.clone();
            for (path, v) in changes {
                let id = match (path, &h.owner) {
                    (ParamPath::Device { name }, PluginOwner::Track(_)) => parse_param_key(name),
                    (ParamPath::Effect { id, name }, PluginOwner::Effect(fx)) if id == fx => {
                        parse_param_key(name)
                    }
                    _ => None,
                };
                let Some(id) = id else { continue };
                // 初めて動かすつまみは、次から元の値も送る
                if let Some((_, first)) = h.infos.iter().find(|(p, _)| p.id == id) {
                    h.base.entry(id).or_insert(*first);
                }
                now.insert(id, *v);
            }
            let Some(p) = self.procs.iter_mut().find(|p| p.gen == h.gen) else {
                continue;
            };
            debug_assert_eq!(h.slot as u64 + 1, h.gen);
            let values: Vec<(u32, f64)> = now.into_iter().collect();
            let mut sends = values.chunks(MAX_SEND);
            let mut quiet = 0;
            for i in 0..blocks {
                let mut msgs = Vec::new();
                if i == 0 {
                    msgs.push(NoteMsg::AllOff { time: 0 });
                }
                let part = sends.next();
                msgs.extend(
                    part.into_iter()
                        .flatten()
                        .map(|&(id, value)| NoteMsg::Param { time: 0, id, value }),
                );
                p.clap.clear_input(QUIET_BLOCK);
                p.clap.process(QUIET_BLOCK, &msgs);
                let peak = p.clap.output().map_or(0.0f32, |(l, r)| {
                    l[..QUIET_BLOCK]
                        .iter()
                        .chain(&r[..QUIET_BLOCK])
                        .fold(0.0, |m, v| m.max(v.abs()))
                });
                quiet = if peak < 1e-5 { quiet + 1 } else { 0 };
                // つまみ・状態を次の処理で反映するプラグインがあるので、最初の数ブロックは必ず流す
                if i >= 8 && quiet >= 4 && part.is_none() {
                    break;
                }
            }
        }
    }
}

/// 1 ブロックで送るつまみの数
const MAX_SEND: usize = 128;

impl Drop for NoteProbe {
    fn drop(&mut self) {
        if let Some(o) = self.offline.take() {
            o.finish(std::mem::take(&mut self.procs));
        }
    }
}

/// プラグインの処理窓口の並び。描き出しの側と箱のまま受け渡しする(窓口は大きく、詰め替えない)
#[allow(clippy::vec_box)]
type Pooled = Vec<Box<Processor>>;

/// 1 音を描き出す。プラグインの窓口は止めて返す
fn render_note(
    project: &Project,
    note: ProbeNote,
    bank: &SampleBank,
    slots: &Arc<[PluginSlot; MAX_PLUGINS]>,
) -> (Stereo, Pooled) {
    let mut data = build_playback_data(project, note.sample_rate, bank);
    if let Some(t) = data.tracks.get_mut(0) {
        // エフェクトの後の音をそのまま出す(左右の釣り合いのパン、掛け算なし)
        t.stereo = true;
        (t.base_amp, t.base_pan, t.gain_l, t.gain_r) = (1.0, 0.0, 1.0, 1.0);
        t.vol_db_auto.clear();
        t.pan_auto.clear();
        t.sends.clear();
        t.output = None;
    }
    let shared = Arc::new(Shared::new_offline(data, slots.clone()));
    shared.playing.store(true, Ordering::Release);
    shared.no_master_clip.store(true, Ordering::Release);
    let mut renderer = Renderer::new_offline(shared.clone());
    let total = (note.total * note.sample_rate) as usize;
    let mut out = Stereo {
        l: Vec::with_capacity(total + BLOCK),
        r: Vec::with_capacity(total + BLOCK),
    };
    let mut buf = [0.0f32; BLOCK * 2];
    // エフェクトの遅れの分は後で頭から捨てるので、その分長く描く(遅れは最初のブロックの後で分かる)
    let mut want = total;
    while out.l.len() < want {
        renderer.process(&mut buf, 2);
        for c in buf.as_chunks::<2>().0 {
            // 壊れた音で測る計算まで壊さない
            out.l.push(if c[0].is_finite() { c[0] } else { 0.0 });
            out.r.push(if c[1].is_finite() { c[1] } else { 0.0 });
        }
        want = total + shared.out_latency.load(Ordering::Acquire) as usize;
    }
    let late = shared.out_latency.load(Ordering::Acquire) as usize;
    for ch in [&mut out.l, &mut out.r] {
        ch.drain(..late.min(ch.len()));
        ch.truncate(total);
    }
    let back = renderer.take_plugins();
    (out, back)
}

/// トラックを測るときの既定の音の高さ: クリップの音符の真ん中(ドラムは一番多い音)。音符が無ければ C3(48)〜C4(60)の
/// うち C4。極端な高さは 24〜96 に収める
pub fn default_pitch(track: &Track) -> u8 {
    let mut pitches: Vec<u8> = track
        .clips
        .iter()
        .filter_map(|c| match &c.content {
            ClipContent::Midi { notes, .. } => Some(notes.iter().map(|n| n.pitch)),
            _ => None,
        })
        .flatten()
        .collect();
    let drum = matches!(
        track.device.as_ref().map(|d| &d.source),
        Some(PluginSource::Builtin { name }) if name == "drum"
    );
    if pitches.is_empty() {
        return if drum { 36 } else { 60 };
    }
    pitches.sort_unstable();
    if drum {
        let mut count: HashMap<u8, usize> = HashMap::new();
        for p in &pitches {
            *count.entry(*p).or_default() += 1;
        }
        // 同じ数なら低い方(決まった答えになるように)
        return pitches
            .iter()
            .copied()
            .max_by_key(|p| (count[p], std::cmp::Reverse(*p)))
            .unwrap_or(36);
    }
    pitches[pitches.len() / 2].clamp(24, 96)
}

/// プラグインのつまみの道
pub(crate) fn plugin_path(owner: &PluginOwner, id: u32) -> ParamPath {
    match owner {
        PluginOwner::Track(_) => ParamPath::device(param_key(id)),
        PluginOwner::Effect(fx) => ParamPath::effect(fx.clone(), param_key(id)),
    }
}

/// `track` に載っているプラグインの持ち主(音源・外していないエフェクト)
pub fn plugin_owners(track: &Track) -> Vec<PluginOwner> {
    let is = |s: &PluginSource| matches!(s, PluginSource::Clap { .. });
    let device = track.device.iter().filter(|d| is(&d.source));
    let effects = track
        .effects
        .iter()
        .filter(|e| !e.bypass && !e.ui.parked && is(&e.source));
    let id: TrackId = track.id.clone();
    device
        .map(move |_| PluginOwner::Track(id.clone()))
        .chain(effects.map(|e| PluginOwner::Effect(e.id.clone())))
        .collect()
}
