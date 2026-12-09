//! Bounded, local compatibility for the exported daily_rewards_auto action.
//! No generic agent, network access, backup replay, or fixed-coordinate fallback.
use crate::{
    legacy::{bytes, gray},
    target::Target,
    visual::{Observation, Visual},
};
use anyhow::{anyhow, ensure, Context, Result};
use image::GrayImage;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const PROFILE: &[u8] = include_bytes!("../../config/sanguosha-visual.json");
const TASKS: [&str; 3] = ["home-open-daily", "daily-open-tree", "tree-harvest"];
pub const COVERED: [&str; 3] = ["进入日常", "进入元宝树", "收获元宝树并检查浇水状态"];
pub const SKIPPED: [&str; 8] = [
    "签到领取",
    "抽签",
    "游戏圈",
    "俸禄",
    "战令",
    "商城及招募",
    "公告、广告及未知弹窗",
    "其他无可靠领取后画面的活动",
];

/// The profile is compiled in; list only the files the three known gates need.
pub fn reference_names() -> Vec<String> {
    let profile: serde_json::Value =
        serde_json::from_slice(PROFILE).expect("valid built-in visual profile");
    let tasks = profile["tasks"].as_array().expect("built-in visual tasks");
    let names: BTreeSet<String> = tasks
        .iter()
        .filter(|t| t["id"].as_str().is_some_and(|id| TASKS.contains(&id)))
        .flat_map(|t| {
            t["page"]
                .as_array()
                .into_iter()
                .flatten()
                .chain([&t["click"]])
                .chain(t["after"].as_array().into_iter().flatten())
        })
        .filter_map(|m| m.as_str())
        .filter_map(|m| profile["markers"][m]["file"].as_str())
        .map(str::to_owned)
        .collect();
    names.into_iter().collect()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(default)]
    pub dry_run: bool,
    pub max_duration: u64,
}

impl Params {
    pub fn validate(self) -> Result<Self> {
        ensure!(
            (1..=600).contains(&self.max_duration),
            "安全日常 max_duration 必须在 1 至 600 秒内"
        );
        Ok(self)
    }
}

pub struct Daily {
    pub params: Params,
    gates: [Visual; 3],
    fingerprint: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Proposed {
    pub stage: &'static str,
    pub x: u32,
    pub y: u32,
}

#[derive(Debug, Serialize)]
pub struct Replay {
    pub result: &'static str,
    pub frame_count: usize,
    pub proposed_clicks: Vec<Proposed>,
    pub verified_in_supplied_frames: bool,
    pub skipped: &'static [&'static str],
}

#[derive(Default)]
struct State {
    expected: Option<usize>,
    waiting_for: Option<usize>,
    consecutive_after: u8,
    candidate: Option<(usize, (u32, u32))>,
    steps: usize,
}
enum Tick {
    Wait,
    Candidate(usize, (u32, u32)),
    Finished,
    Conflicting,
}

impl Daily {
    pub fn load(references: &Path, params: Params) -> Result<Self> {
        let missing: Vec<_> = reference_names()
            .into_iter()
            .filter(|n| !references.join(n).is_file())
            .collect();
        ensure!(
            missing.is_empty(),
            "安全日常缺少原始参考图：{}。放在 {}，或用 --daily-references 指定目录。",
            missing.join("、"),
            references.display()
        );
        Self::load_with_profile(PROFILE, references, params)
    }
    fn load_with_profile(profile: &[u8], references: &Path, params: Params) -> Result<Self> {
        let mut gates = Vec::new();
        for task in TASKS {
            gates.push(Visual::load_from_bytes(profile,references,task,None).with_context(|| {
                format!("安全日常需要原始参考截图（{task}）；将原名图片放在 {}，或用 --daily-references 选择目录",references.display())
            })?);
        }
        let gates: [Visual; 3] = gates.try_into().ok().expect("three compiled gates");
        let mut hash = Sha256::new();
        for g in &gates {
            hash.update(g.fingerprint().as_bytes());
        }
        Ok(Self {
            params: params.validate()?,
            gates,
            fingerprint: format!("{:x}", hash.finalize()),
        })
    }
    pub fn digest(&self) -> &str {
        &self.fingerprint
    }

    fn inspect(&self, frame: &GrayImage, state: &mut State) -> Result<Tick> {
        let observations: [Observation; 3] = [
            self.gates[0].observe(frame)?,
            self.gates[1].observe(frame)?,
            self.gates[2].observe(frame)?,
        ];
        if let Some(n) = state.waiting_for {
            if observations[n].confirmed && observations[n].button.is_none() {
                state.consecutive_after += 1;
                // Two independent observations also gate the final result.
                if state.consecutive_after >= 2 {
                    if n == 2 {
                        return Ok(Tick::Finished);
                    }
                    state.expected = Some(n + 1);
                    state.waiting_for = None;
                    state.candidate = None;
                    state.consecutive_after = 0;
                } else {
                    return Ok(Tick::Wait);
                }
            } else {
                state.consecutive_after = 0;
                return Ok(Tick::Wait);
            }
        }
        if state.expected.is_none() && observations[2].confirmed {
            if observations.iter().any(|o| o.button.is_some()) {
                return Ok(Tick::Conflicting);
            }
            state.consecutive_after += 1;
            if state.consecutive_after >= 2 {
                return Ok(Tick::Finished);
            }
            return Ok(Tick::Wait);
        }
        state.consecutive_after = 0;
        let mut valid = observations
            .iter()
            .enumerate()
            .filter_map(|(i, o)| o.button.map(|p| (i, p)));
        let Some((id, point)) = valid.next() else {
            state.candidate = None;
            return Ok(Tick::Wait);
        };
        if valid.next().is_some() || observations[id].confirmed {
            return Ok(Tick::Conflicting);
        }
        if state.expected.is_some_and(|expected| expected != id) {
            state.candidate = None;
            return Ok(Tick::Wait); // Never go backwards or replay a prior step.
        }
        let stable = state.candidate.is_some_and(|(old, (x, y))| {
            old == id && x.abs_diff(point.0) <= 5 && y.abs_diff(point.1) <= 5
        });
        state.candidate = Some((id, point));
        Ok(if stable {
            Tick::Candidate(id, point)
        } else {
            Tick::Wait
        })
    }

    fn accepted(state: &mut State, id: usize) -> Result<()> {
        ensure!(state.steps < TASKS.len(), "安全日常已到达最多三次输入限制");
        state.steps += 1;
        state.waiting_for = Some(id);
        state.candidate = None;
        state.consecutive_after = 0;
        Ok(())
    }

    pub fn rehearsal(&self, frames: &[PathBuf]) -> Result<Replay> {
        ensure!(frames.len() <= 40, "安全日常离线演练最多 40 帧");
        let mut state = State::default();
        let mut proposed_clicks = Vec::new();
        let mut frame_count = 0;
        let mut finished = false;
        let mut result = "awaiting_frame";
        for path in frames {
            let frame =
                gray(&bytes(path)?).with_context(|| format!("读取离线帧 {}", path.display()))?;
            frame_count += 1;
            match self.inspect(&frame, &mut state)? {
                Tick::Wait => {}
                Tick::Conflicting => {
                    result = "ambiguous";
                    break;
                }
                Tick::Finished => {
                    finished = true;
                    result = "supported_part_confirmed";
                    break;
                }
                Tick::Candidate(id, (x, y)) => {
                    proposed_clicks.push(Proposed {
                        stage: TASKS[id],
                        x,
                        y,
                    });
                    Self::accepted(&mut state, id)?;
                }
            }
        }
        if !finished && result == "awaiting_frame" && state.waiting_for.is_some() {
            result = "awaiting_result_frame";
        }
        Ok(Replay {
            result,
            frame_count,
            proposed_clicks,
            verified_in_supplied_frames: finished,
            skipped: &SKIPPED,
        })
    }

    /// Both started apps and click steps share one hard deadline owned by scheduler.
    /// A submitted receipt is deliberately not the same as full daily completion.
    pub fn execute(
        &self,
        target: &Target,
        deadline: Instant,
        app_started: bool,
    ) -> (i32, anyhow::Error) {
        let mut state = State::default();
        let mut window = Instant::now();
        loop {
            let bound = deadline.min(window + Duration::from_secs(8));
            let failure = |state: &State, reason: &str| {
                (
                    if state.steps > 0 || app_started {
                        30
                    } else {
                        20
                    },
                    anyhow!(
                        "{reason}；已提交 {} 次窗口输入，未核对的状态不会自动重放；未覆盖：{}",
                        state.steps,
                        SKIPPED.join("、")
                    ),
                )
            };
            if Instant::now() >= bound {
                return failure(
                    &state,
                    if state.waiting_for.is_some() {
                        "安全日常未确认输入后的状态，已停止"
                    } else if Instant::now() >= deadline {
                        "达到安全日常的 max_duration，已停止"
                    } else {
                        "未识别到支持的首页、日常或元宝树；请检查弹窗、窗口内容或重校准参考图"
                    },
                );
            }
            let frame = match snapshot(target, bound) {
                Ok(f) => f,
                Err(e) => return failure(&state, &format!("读取隔离窗口画面失败：{e:#}")),
            };
            let old = state.waiting_for;
            let obs = match self.inspect(&frame, &mut state) {
                Ok(obs) => obs,
                Err(e) => return failure(&state, &format!("画面与原始参考不匹配：{e:#}")),
            };
            if Instant::now() >= bound {
                continue;
            }
            if old.is_some() && state.waiting_for.is_none() {
                window = Instant::now();
            }
            match obs {
                Tick::Conflicting => return failure(&state, "同时出现冲突锚点；不点击"),
                Tick::Finished => {
                    let prefix = if self.params.dry_run {
                        "只读演练（未启动程序或发送输入）"
                    } else {
                        "安全日常部分完成"
                    };
                    return (
                        10,
                        anyhow!(
                            "{prefix}：已识别元宝树浇水状态。其他活动未执行：{}",
                            SKIPPED.join("、")
                        ),
                    );
                }
                Tick::Candidate(id, (x, y)) => {
                    if self.params.dry_run {
                        return (
                            10,
                            anyhow!(
                                "只读演练：下一步是「{}」。未启动程序或发送输入；无实际领取回执。",
                                COVERED[id]
                            ),
                        );
                    }
                    if let Err(e) = Self::accepted(&mut state, id) {
                        return failure(&state, &format!("{e:#}"));
                    }
                    if let Err(e) = target.click(x as i32, y as i32, "left") {
                        return failure(&state, &format!("安全窗口输入未确认：{e:#}"));
                    }
                    window = Instant::now();
                }
                Tick::Wait => {}
            }
            thread::sleep(
                Duration::from_millis(180).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }
}

fn snapshot(target: &Target, deadline: Instant) -> Result<GrayImage> {
    let Target::Win32 { title } = target else {
        return Err(anyhow!("安全日常只支持明确的原生 Windows 隔离窗口"));
    };
    let owned = Target::Win32 {
        title: title.clone(),
    };
    // PrintWindow may block inside another app. The worker can abandon this single capture
    // at deadline, with no input or retry; the parent will reclaim the worker process.
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("safe-daily-capture".into())
        .spawn(move || {
            let _ = tx.send(owned.screenshot());
        })?;
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .context("截图超过安全截止时间")?
}
