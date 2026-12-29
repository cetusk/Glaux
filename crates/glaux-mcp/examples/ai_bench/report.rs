//! 結果の形(JSON で保存する)と、Markdown のレポート(1 回分・複数の比較)。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 結果のファイルの印と形式の版
pub const FORMAT: &str = "glaux-ai-bench";
pub const FORMAT_VERSION: u32 = 1;
/// 合格に要る点数(必須の条件もすべて満たすこと)
pub const PASS_SCORE: u32 = 70;

/// AI の実行の終わり方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Completed,
    Timeout,
    Error,
}

/// 達成条件 1 つ
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub pass: bool,
    /// 必須(満たさなければ合格にしない。点の重みも 2 倍)
    pub required: bool,
    /// 測った値など
    pub detail: String,
}

/// 音楽の指標(課題に関係するものだけ)
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Musical {
    /// analyze_harmony が推定したキー
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// 課題の音階に入っている音の割合(長さで重み付け。0〜1)。課題に音階の指定が無ければ、推定したキーに対する割合
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_key_ratio: Option<f64>,
    /// check_clashes の warn / info の数
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clash_warns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clash_infos: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness_lufs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub true_peak_dbtp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipped: Option<bool>,
    /// 主役のトラックの check_distortion の判定(clean / musical / harsh / clipping)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distortion: Option<String>,
    /// critique_mix の warn の数(実行の前と後)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix_warns_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix_warns: Option<u64>,
}

/// 1 題の結果
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScenarioResult {
    pub id: String,
    pub title: String,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub elapsed_secs: f64,
    pub tool_calls: u32,
    pub tool_errors: u32,
    pub tools_used: BTreeMap<String, u32>,
    /// 失敗した呼び出しの例(道具の説明を直すときの手がかり)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_error_samples: Vec<String>,
    /// 曲の編集履歴の件数(実行中に増えた分)
    pub history_entries: usize,
    pub musical: Musical,
    pub checks: Vec<Check>,
    /// 0〜100
    pub score: u32,
    pub passed: bool,
}

/// 点数: 満たした条件の割合(必須は 2 倍に数える)。何も編集していなければ 0 点
/// (「既存の音を壊さない」のような条件は、何もしなくても満たすため)
pub fn score(checks: &[Check], history_entries: usize) -> u32 {
    let weight = |c: &Check| if c.required { 2 } else { 1 };
    let total: u32 = checks.iter().map(weight).sum();
    if total == 0 || history_entries == 0 {
        return 0;
    }
    let got: u32 = checks.iter().filter(|c| c.pass).map(weight).sum();
    (100.0 * f64::from(got) / f64::from(total)).round() as u32
}

/// 合否: 時間内に終わり、必須の条件をすべて満たし、[`PASS_SCORE`] 点以上
pub fn passed(status: RunStatus, checks: &[Check], score: u32) -> bool {
    status == RunStatus::Completed
        && score >= PASS_SCORE
        && checks.iter().all(|c| c.pass || !c.required)
}

/// 1 回の実行(1 つの AI で何題か)の結果。`--out` で保存し、`--compare` で読む
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchRun {
    pub format: String,
    pub version: u32,
    pub provider: String,
    /// `--model` の指定か、CLI が名乗った名前。分からなければ無し
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub glaux_version: String,
    /// 始めた日時(UTC、RFC 3339)
    pub started: String,
    pub timeout_secs: u64,
    pub scenarios: Vec<ScenarioResult>,
}

impl BenchRun {
    pub fn from_json(text: &str) -> anyhow::Result<BenchRun> {
        let run: BenchRun = serde_json::from_str(text)?;
        if run.format != FORMAT {
            anyhow::bail!("ai_bench の結果のファイルではありません");
        }
        if run.version > FORMAT_VERSION {
            anyhow::bail!("新しい版の ai_bench の結果です(形式の版 {})", run.version);
        }
        Ok(run)
    }

    fn label(&self) -> String {
        match &self.model {
            Some(m) => format!("{} ({m})", self.provider),
            None => self.provider.clone(),
        }
    }

    fn passed_count(&self) -> usize {
        self.scenarios.iter().filter(|s| s.passed).count()
    }

    fn average_score(&self) -> f64 {
        let n = self.scenarios.len().max(1) as f64;
        self.scenarios
            .iter()
            .map(|s| f64::from(s.score))
            .sum::<f64>()
            / n
    }

    fn calls(&self) -> u32 {
        self.scenarios.iter().map(|s| s.tool_calls).sum()
    }

    fn errors(&self) -> u32 {
        self.scenarios.iter().map(|s| s.tool_errors).sum()
    }

    fn seconds(&self) -> f64 {
        self.scenarios.iter().map(|s| s.elapsed_secs).sum()
    }
}

/// 表の 1 マスに入れる文字(区切りの `|` と改行を打ち消す)
fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn verdict(s: &ScenarioResult) -> &'static str {
    match (s.status, s.passed) {
        (_, true) => "合格",
        (RunStatus::Timeout, _) => "時間切れ",
        (RunStatus::Error, _) => "エラー",
        (RunStatus::Completed, false) => "不合格",
    }
}

fn row(cells: impl IntoIterator<Item = String>) -> String {
    let cells: Vec<String> = cells.into_iter().collect();
    format!("| {} |\n", cells.join(" | "))
}

/// 見出しの行と区切りの行(最初の列だけ左寄せ、ほかは右寄せ)
fn header(cells: &[String]) -> String {
    let rule = (0..cells.len()).map(|i| if i == 0 { "---" } else { "---:" }.to_owned());
    row(cells.iter().cloned()) + &row(rule)
}

/// 音楽の指標を 1 行に
fn musical_line(m: &Musical) -> String {
    let mut out = Vec::new();
    if let Some(k) = &m.key {
        out.push(format!("推定キー {k}"));
    }
    if let Some(r) = m.in_key_ratio {
        out.push(format!("調性一致 {:.0}%", r * 100.0));
    }
    if let (Some(w), Some(i)) = (m.clash_warns, m.clash_infos) {
        out.push(format!("衝突 warn {w}・info {i}"));
    }
    if let Some(l) = m.loudness_lufs {
        out.push(format!("{l:.1} LUFS"));
    }
    if let Some(p) = m.true_peak_dbtp {
        out.push(format!("{p:.1} dBTP"));
    }
    if m.clipped == Some(true) {
        out.push("音割れあり".to_owned());
    }
    if let Some(d) = &m.distortion {
        out.push(format!("歪み {d}"));
    }
    if let Some(w) = m.mix_warns {
        out.push(match m.mix_warns_before {
            Some(b) => format!("ミックスの警告 {b} → {w}"),
            None => format!("ミックスの警告 {w}"),
        });
    }
    out.join("、")
}

/// 1 回分のレポート
pub fn run_markdown(run: &BenchRun) -> String {
    let mut out = format!("# AI ベンチマーク: {}\n\n", run.label());
    out += &format!(
        "- 日時: {}\n- Glaux: {}\n- 1 題の制限時間: {} 秒\n- 合格 {}/{} 題、平均 {:.1} 点、道具 {} 回(失敗 {})、合計 {:.1} 秒\n\n",
        run.started,
        run.glaux_version,
        run.timeout_secs,
        run.passed_count(),
        run.scenarios.len(),
        run.average_score(),
        run.calls(),
        run.errors(),
        run.seconds(),
    );
    out += &header(&["課題", "合否", "点", "道具", "失敗", "編集", "秒"].map(str::to_owned));
    for s in &run.scenarios {
        out += &row([
            format!("`{}` {}", s.id, cell(&s.title)),
            verdict(s).to_owned(),
            s.score.to_string(),
            s.tool_calls.to_string(),
            s.tool_errors.to_string(),
            s.history_entries.to_string(),
            format!("{:.1}", s.elapsed_secs),
        ]);
    }
    for s in &run.scenarios {
        out += &format!("\n## `{}` {}\n\n", s.id, s.title);
        if let Some(e) = &s.error {
            out += &format!("- 実行: {}\n", cell(e));
        }
        let musical = musical_line(&s.musical);
        if !musical.is_empty() {
            out += &format!("- 指標: {musical}\n");
        }
        let tools: Vec<String> = s
            .tools_used
            .iter()
            .map(|(t, n)| format!("{t} ×{n}"))
            .collect();
        if !tools.is_empty() {
            out += &format!("- 道具: {}\n", tools.join("、"));
        }
        for e in &s.tool_error_samples {
            out += &format!("- 失敗した呼び出し: {}\n", cell(e));
        }
        out += "\n| 条件 | 結果 | 詳細 |\n| --- | --- | --- |\n";
        for c in &s.checks {
            out += &row([
                format!(
                    "{}{}",
                    cell(&c.name),
                    if c.required { "(必須)" } else { "" }
                ),
                if c.pass { "○" } else { "×" }.to_owned(),
                cell(&c.detail),
            ]);
        }
    }
    out
}

/// 複数の結果を横に並べる
pub fn compare_markdown(runs: &[BenchRun]) -> String {
    // 同じ AI・同じモデルの結果が並ぶときは番号で区別する
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let labels: Vec<String> = runs
        .iter()
        .map(|r| {
            let l = r.label();
            let n = seen.entry(l.clone()).or_default();
            *n += 1;
            cell(&if *n > 1 { format!("{l} #{n}") } else { l })
        })
        .collect();
    let head = |first: &str| {
        header(
            &std::iter::once(first.to_owned())
                .chain(labels.iter().cloned())
                .collect::<Vec<_>>(),
        )
    };
    let line = |name: &str, f: &dyn Fn(&BenchRun) -> String| {
        row(std::iter::once(name.to_owned()).chain(runs.iter().map(f)))
    };

    let mut out = "# AI ベンチマークの比較\n\n## 全体\n\n".to_owned();
    out += &head("");
    out += &line("合格", &|r| {
        format!("{}/{}", r.passed_count(), r.scenarios.len())
    });
    out += &line("平均点", &|r| format!("{:.1}", r.average_score()));
    out += &line("道具の呼び出し", &|r| r.calls().to_string());
    out += &line("道具の失敗", &|r| r.errors().to_string());
    out += &line("所要時間(秒)", &|r| format!("{:.1}", r.seconds()));
    out += &line("制限時間(秒/題)", &|r| r.timeout_secs.to_string());
    out += &line("Glaux", &|r| r.glaux_version.clone());

    // 課題の順は、最初に出てきた順
    let mut ids: Vec<(&str, &str)> = Vec::new();
    for s in runs.iter().flat_map(|r| &r.scenarios) {
        if !ids.iter().any(|(id, _)| *id == s.id) {
            ids.push((&s.id, &s.title));
        }
    }
    let find = |r: &'_ BenchRun, id: &str| r.scenarios.iter().find(|s| s.id == id).cloned();
    if runs
        .iter()
        .any(|r| ids.iter().any(|(id, _)| find(r, id).is_none()))
    {
        out += "\n※ 実行した課題が同じではありません(「—」は未実行)。合計と平均はそのまま比べられません。\n";
    }

    out += "\n## 課題ごと\n\n合否・点 / 道具の呼び出し(うち失敗)/ 所要時間\n\n";
    out += &head("課題");
    for (id, title) in &ids {
        out += &line(&format!("`{id}` {}", cell(title)), &|r| match find(r, id) {
            Some(s) => format!(
                "{} {} 点 / {} 回(失敗 {})/ {:.1} 秒",
                verdict(&s),
                s.score,
                s.tool_calls,
                s.tool_errors,
                s.elapsed_secs
            ),
            None => "—".to_owned(),
        });
    }

    out += "\n## 満たせなかった条件\n\n";
    let mut any = false;
    for (id, _) in &ids {
        for (r, label) in runs.iter().zip(&labels) {
            let Some(s) = find(r, id) else { continue };
            let failed: Vec<String> = s
                .error
                .iter()
                .map(|e| cell(e))
                .chain(
                    s.checks
                        .iter()
                        .filter(|c| !c.pass)
                        .map(|c| format!("{}({})", c.name, cell(&c.detail))),
                )
                .collect();
            if !failed.is_empty() {
                any = true;
                out += &format!("- `{id}` {label}: {}\n", failed.join("、"));
            }
        }
    }
    if !any {
        out += "なし\n";
    }
    out
}
