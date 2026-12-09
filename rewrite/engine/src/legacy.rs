use crate::{daily, legacy_input::Handler, legacy_launch, target::Target, vision};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::GrayImage;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

#[derive(Deserialize)]
struct Script {
    actions: Vec<Action>,
    #[serde(default)]
    action_groups: BTreeMap<String, Group>,
    #[serde(default)]
    local_action_groups: BTreeMap<String, Group>,
    #[serde(default)]
    embedded_images: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Group {
    actions: Vec<Action>,
}

struct Action {
    kind: ActionKind,
    condition: String,
    window_title: Option<String>,
    delay_before: f64,
    delay_after: f64,
    repeat_count: u32,
    relative: bool,
}

enum ActionKind {
    Basic(Kind),
    Extended(Handler),
    Daily(daily::Params),
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            action_type: String,
            #[serde(default = "empty_params")]
            params: serde_json::Value,
            #[serde(default)]
            condition: Option<String>,
            window_title: Option<String>,
            #[serde(default)]
            delay_before: f64,
            #[serde(default)]
            delay_after: f64,
            #[serde(default = "one")]
            repeat_count: u32,
            #[serde(default)]
            use_relative_coords: bool,
        }
        fn empty_params() -> serde_json::Value {
            serde_json::json!({})
        }
        let raw = Raw::deserialize(deserializer)?;
        let data = || serde_json::json!({"action_type":raw.action_type,"params":raw.params});
        let k = raw.action_type.as_str();
        if k == "ai_visual_task" {
            return Err(serde::de::Error::custom(
                "ai_visual_task（开放式 AI 视觉指令）未迁移；不上传画面或自动执行旧指令",
            ));
        }
        let kind = if k == "daily_rewards_auto" {
            serde_json::from_value(raw.params.clone()).map(ActionKind::Daily)
        } else if matches!(
            k,
            "mouse_click_relative"
                | "action_group_ref"
                | "image_check"
                | "image_click"
                | "image_wait_click"
                | "wait"
        ) {
            serde_json::from_value(data()).map(ActionKind::Basic)
        } else {
            serde_json::from_value(data()).map(ActionKind::Extended)
        }
        .map_err(|e| serde::de::Error::custom(format!("旧动作 {k} 的类型或参数不受支持：{e}")))?;
        Ok(Self {
            kind,
            condition: raw.condition.unwrap_or_default(),
            window_title: raw.window_title,
            delay_before: raw.delay_before,
            delay_after: raw.delay_after,
            repeat_count: raw.repeat_count,
            relative: raw.use_relative_coords,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "action_type", content = "params", rename_all = "snake_case")]
enum Kind {
    MouseClickRelative {
        x: i32,
        y: i32,
        #[serde(default = "left")]
        button: String,
    },
    ActionGroupRef {
        group_name: String,
    },
    ImageCheck(ImageAction),
    ImageClick(ImageAction),
    ImageWaitClick(ImageAction),
    Wait {
        #[serde(rename = "seconds", alias = "duration", default = "unit")]
        duration: f64,
    },
}

#[derive(Deserialize)]
struct ImageAction {
    image_path: String,
    #[serde(default = "confidence")]
    confidence: f32,
    #[serde(default = "image_timeout")]
    timeout: f64,
}

#[derive(Deserialize)]
struct Queue {
    scripts: Vec<Entry>,
    #[serde(default = "unit")]
    speed: f64,
    #[serde(default = "one")]
    repeat: u32,
    #[serde(default)]
    infinite: bool,
    #[serde(default)]
    window_client_size: Option<ClientSize>,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    delay_before: f64,
    #[serde(default = "one")]
    repeat_count: u32,
}

pub const IMPORT_SCHEMA: u32 = 1;

#[derive(Clone, Copy, Deserialize, Serialize, Debug)]
pub struct ClientSize {
    pub width: u32,
    pub height: u32,
}
impl ClientSize {
    pub fn validate(self) -> Result<()> {
        ensure!(
            self.width > 0
                && self.height > 0
                && u64::from(self.width) * u64::from(self.height) <= MAX_PIXELS,
            "旧队列保存的 window_client_size 无效"
        );
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Imported {
    pub schema: u32,
    pub speed: f64,
    pub repeat: u32,
    pub entries: Vec<ImportedEntry>,
    pub fingerprint: String,
    pub isolated_host: bool,
    pub startup: Option<legacy_launch::Approved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_client_size: Option<ClientSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_references: Option<PathBuf>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ImportedEntry {
    pub path: PathBuf,
    pub enabled: bool,
    pub repeat: u32,
    pub delay_before: f64,
}

struct Loaded {
    script: Script,
    images: BTreeMap<String, GrayImage>,
    path: PathBuf,
    cost: usize,
    digest: String,
    titles: BTreeSet<String>,
    requires_native: bool,
    screenshot_names: BTreeSet<String>,
    daily_params: Option<daily::Params>,
}

pub struct Plan {
    steps: Vec<(Loaded, u32, f64)>,
    speed: f64,
    repeat: u32,
    daily: Option<daily::Daily>,
    client_size: Option<ClientSize>,
}

fn yes() -> bool {
    true
}
fn one() -> u32 {
    1
}
fn unit() -> f64 {
    1.
}
fn confidence() -> f32 {
    0.9
}
fn image_timeout() -> f64 {
    10.
}
fn left() -> String {
    "left".into()
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or_default()
}

fn marker(path: &str) -> String {
    let name = basename(path);
    name.rsplit_once('.')
        .map_or(name, |(stem, _)| stem)
        .replace([' ', '-'], "_")
}

const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PIXELS: u64 = 8_388_608;
const MAX_ACTIONS: usize = 100_000;

pub(crate) fn bytes(path: &Path) -> Result<Vec<u8>> {
    ensure!(path.is_file(), "找不到普通文件：{}", path.display());
    let file = fs::File::open(path).with_context(|| format!("读取 {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "不是普通文件：{}",
        path.display()
    );
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        "文件过大：{}",
        path.display()
    );
    Ok(bytes)
}

pub(crate) fn gray(bytes: &[u8]) -> Result<GrayImage> {
    let reader = || image::ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let (w, h) = reader()?.into_dimensions()?;
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "图片超过尺寸上限"
    );
    Ok(reader()?.decode()?.into_luma8())
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    read_bytes(&bytes(path)?, path)
}

pub(crate) fn read_bytes<T: serde::de::DeserializeOwned>(bytes: &[u8], path: &Path) -> Result<T> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    serde_json::from_slice(bytes).with_context(|| format!("解析 {}", path.display()))
}

pub(crate) fn suggest_title(path: &Path) -> Result<Option<String>> {
    let script: Script = read(path)?;
    let titles: BTreeSet<_> = script
        .actions
        .iter()
        .chain(
            script
                .action_groups
                .values()
                .chain(script.local_action_groups.values())
                .flat_map(|g| g.actions.iter()),
        )
        .filter_map(|a| a.window_title.as_deref().map(str::trim))
        .filter(|s| !s.is_empty())
        .collect();
    Ok(if titles.len() == 1 {
        titles.iter().next().map(|s| (*s).to_owned())
    } else {
        None
    })
}

pub(crate) fn resolve_script(parent: &Path, raw: &str) -> Option<PathBuf> {
    resolve(parent, raw, false)
}

fn resolve(parent: &Path, raw: &str, image: bool) -> Option<PathBuf> {
    let normalized = raw.replace('\\', "/");
    let path = Path::new(&normalized);
    // Windows absolute paths exported on another PC can be rebased by filename.
    let portable = !path.is_absolute() && !normalized.as_bytes().get(1).is_some_and(|b| *b == b':');
    let name = basename(raw);
    let plain = parent.join(name);
    let assets = parent.join(".images").join(name);
    let mut candidates = Vec::new();
    if portable
        && path.components().all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
    {
        candidates.push(parent.join(path));
    }
    candidates.push(plain);
    if image {
        candidates.push(assets);
    }
    let root = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    }
    .canonicalize()
    .ok()?;
    candidates
        .into_iter()
        .filter_map(|p| p.canonicalize().ok())
        .find(|p| p.starts_with(&root) && p.is_file())
}

fn delay(value: f64, speed: f64) -> Result<()> {
    let seconds = value / speed;
    ensure!(
        seconds.is_finite() && (0. ..=3600.).contains(&seconds),
        "无效动作等待时间：{seconds}"
    );
    Ok(())
}

/// Never holds a target, a window handle, or an ADB connection.
#[derive(Debug, Serialize, Default)]
pub struct Rehearsal {
    pub clicks: Vec<ProposedClick>,
    pub image_observations: usize,
    pub skipped_conditions: usize,
    pub simulated_wait_seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily: Option<daily::Replay>,
}

#[derive(Debug, Serialize)]
pub struct ProposedClick {
    pub x: i32,
    pub y: i32,
    pub button: String,
}

trait Backend {
    fn pause(&mut self, duration: Duration);
    fn click(&mut self, x: i32, y: i32, button: &str) -> Result<()>;
    fn find(
        &mut self,
        template: &GrayImage,
        confidence: f32,
        timeout: Duration,
    ) -> Result<Option<(u32, u32)>>;
    fn skip(&mut self) {}
    fn extended(&mut self, _: &Handler, _: bool) -> Result<()> {
        bail!("此动作需要原生 Windows 窗口，不在离线演练中模拟")
    }
}
struct Live<'a> {
    target: &'a Target,
    input_sent: bool,
}
impl Backend for Live<'_> {
    fn pause(&mut self, duration: Duration) {
        thread::sleep(duration);
    }
    fn click(&mut self, x: i32, y: i32, button: &str) -> Result<()> {
        self.target.click(x, y, button)?;
        self.input_sent = true;
        Ok(())
    }
    fn find(
        &mut self,
        template: &GrayImage,
        confidence: f32,
        timeout: Duration,
    ) -> Result<Option<(u32, u32)>> {
        let started = std::time::Instant::now();
        loop {
            let point = vision::find(&self.target.screenshot()?, template, confidence)?;
            if point.is_some() || started.elapsed() >= timeout {
                return Ok(point);
            }
            thread::sleep(
                Duration::from_millis(150).min(timeout.saturating_sub(started.elapsed())),
            );
        }
    }
    fn extended(&mut self, handler: &Handler, relative: bool) -> Result<()> {
        self.target.legacy_input(handler, relative)?;
        self.input_sent |= handler.is_input();
        Ok(())
    }
}
struct Replay<'a> {
    frames: &'a [PathBuf],
    result: Rehearsal,
}
impl Backend for Replay<'_> {
    fn pause(&mut self, duration: Duration) {
        self.result.simulated_wait_seconds += duration.as_secs_f64();
    }
    fn click(&mut self, x: i32, y: i32, button: &str) -> Result<()> {
        self.result.clicks.push(ProposedClick {
            x,
            y,
            button: button.to_owned(),
        });
        Ok(())
    }
    fn find(
        &mut self,
        template: &GrayImage,
        confidence: f32,
        _: Duration,
    ) -> Result<Option<(u32, u32)>> {
        // One supplied observation per evaluated image action. Never repeat stale frames.
        let index = self.result.image_observations;
        let path = self.frames.get(index).with_context(|| {
            format!(
                "离线演练缺少第 {} 帧；每个执行到的图片动作需要一帧",
                index + 1
            )
        })?;
        let frame = gray(&bytes(path)?).with_context(|| format!("读取离线第 {} 帧", index + 1))?;
        self.result.image_observations += 1;
        vision::find(&frame, template, confidence)
    }
    fn skip(&mut self) {
        self.result.skipped_conditions += 1;
    }
}

impl Plan {
    pub fn daily_hint(path: &Path) -> Result<Option<daily::Params>> {
        let value: serde_json::Value = read(path)?;
        let Some(record) = value["actions"].as_array().and_then(|a| {
            a.iter()
                .find(|a| a["action_type"].as_str() == Some("daily_rewards_auto"))
        }) else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_value(record["params"].clone())?))
    }

    pub fn daily(&self) -> Option<&daily::Daily> {
        self.daily.as_ref()
    }

    pub fn imported(doc: &Imported) -> Result<Self> {
        ensure!(doc.schema == IMPORT_SCHEMA, "不支持的导入计划版本");
        ensure!(
            doc.speed.is_finite() && (0.05..=20.).contains(&doc.speed),
            "队列速度超出范围"
        );
        ensure!((1..=1000).contains(&doc.repeat), "队列重复次数超出范围");
        ensure!(doc.entries.len() <= 1000, "队列超过 1000 个脚本");
        let mut steps = Vec::new();
        let mut errors = Vec::new();
        for entry in doc.entries.iter().filter(|e| e.enabled) {
            let loaded = (|| -> Result<Loaded> {
                ensure!((1..=1000).contains(&entry.repeat), "脚本重复次数超出范围");
                delay(entry.delay_before, doc.speed)?;
                ensure!(entry.path.is_absolute(), "找不到指定的脚本文件");
                Loaded::load(entry.path.clone(), doc.speed)
            })();
            match loaded {
                Ok(script) => steps.push((script, entry.repeat, entry.delay_before)),
                Err(error) => errors.push(format!("{}：{error:#}", entry.path.display())),
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        ensure!(!steps.is_empty(), "队列没有已启用的脚本");
        let cost = steps.iter().fold(0usize, |total, (script, n, _)| {
            total.saturating_add(script.cost.max(1).saturating_mul(*n as usize))
        });
        ensure!(
            cost.saturating_mul(doc.repeat as usize) <= MAX_ACTIONS,
            "队列动作展开后超过上限"
        );
        if let Some(size) = doc.recorded_client_size {
            size.validate()?;
        }
        let daily =
            if let Some(params) = steps.iter().find_map(|(script, _, _)| script.daily_params) {
                ensure!(
                    steps.len() == 1
                        && steps[0].1 == 1
                        && steps[0].2 == 0.
                        && doc.repeat == 1
                        && doc.speed == 1.,
                    "安全日常必须是唯一启用项，速度 1×、无附加延时且不重复"
                );
                ensure!(
                    !params.dry_run || doc.startup.is_none(),
                    "安全日常 dry_run 拒绝附带启动程序"
                );
                let refs = doc.daily_references.as_deref().context(
                    "安全日常需要原始视觉参考图；使用导入命令配置 references 或 --daily-references",
                )?;
                ensure!(refs.is_absolute(), "安全日常参考目录必须是绝对路径");
                Some(daily::Daily::load(refs, params)?)
            } else {
                None
            };
        let plan = Self {
            steps,
            speed: doc.speed,
            repeat: doc.repeat,
            daily,
            client_size: doc.recorded_client_size,
        };
        plan.validate_output_repeats()?;
        if !doc.fingerprint.is_empty() {
            ensure!(
                plan.fingerprint()? == doc.fingerprint,
                "已导入的脚本或模板已变更；请重新验证后以新任务导入"
            );
        }
        Ok(plan)
    }

    fn validate_output_repeats(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for (script, repeated, _) in &self.steps {
            for name in &script.screenshot_names {
                ensure!(
                    self.repeat == 1 && *repeated == 1 && seen.insert(name.to_lowercase()),
                    "重复计划会尝试覆盖截图 {name}，请使用独立文件名或关闭重复"
                );
            }
        }
        Ok(())
    }

    pub fn fingerprint(&self) -> Result<String> {
        let metadata: Vec<_> = self
            .steps
            .iter()
            .map(|(step, n, delay)| (&step.path, &step.digest, n, delay))
            .collect();
        let encoded = serde_json::to_vec(&(self.speed, self.repeat, metadata))?;
        if let Some(daily) = &self.daily {
            let mut scoped = Sha256::new();
            scoped.update(b"legacy.daily.local.references.v1");
            scoped.update(Sha256::digest(encoded));
            scoped.update(daily.digest().as_bytes());
            return Ok(format!("{:x}", scoped.finalize()));
        }
        if let Some(size) = self.client_size {
            let mut scoped = Sha256::new();
            scoped.update(b"legacy.recorded.client.size.v1");
            scoped.update(Sha256::digest(encoded));
            scoped.update(size.width.to_le_bytes());
            scoped.update(size.height.to_le_bytes());
            return Ok(format!("{:x}", scoped.finalize()));
        }
        Ok(format!("{:x}", Sha256::digest(encoded)))
    }

    pub fn titles(&self) -> BTreeSet<&str> {
        self.steps
            .iter()
            .flat_map(|(step, _, _)| step.titles.iter().map(String::as_str))
            .collect()
    }

    pub fn load_for_job(path: &Path, imported: Option<&Imported>) -> Result<Self> {
        if let Some(plan) = imported {
            ensure!(plan.fingerprint.len() == 64, "导入计划缺少内容校验值");
            Self::imported(plan)
        } else {
            Self::load(path)
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        if path.to_string_lossy().ends_with(".scripts.json") {
            let queue: Queue = read(path)?;
            ensure!(!queue.infinite, "定时队列需要有限的重复次数");
            if let Some(size) = queue.window_client_size {
                size.validate()?;
            }
            ensure!(
                queue.speed.is_finite() && (0.05..=20.).contains(&queue.speed),
                "队列速度超出范围"
            );
            ensure!((1..=1000).contains(&queue.repeat), "队列重复次数超出范围");
            let mut steps = Vec::new();
            let mut errors = Vec::new();
            for entry in queue.scripts.into_iter().filter(|e| e.enabled) {
                ensure!(
                    (1..=1000).contains(&entry.repeat_count),
                    "脚本重复次数超出范围"
                );
                ensure!(steps.len() < 1000, "队列超过 1000 个脚本");
                delay(entry.delay_before, queue.speed)?;
                let script = resolve(path.parent().unwrap_or(Path::new(".")), &entry.path, false)
                    .with_context(|| format!("未找到队列脚本 {}", basename(&entry.path)))
                    .and_then(|p| Loaded::load(p, queue.speed));
                match script {
                    Ok(script) => steps.push((script, entry.repeat_count, entry.delay_before)),
                    Err(error) => errors.push(format!("{error:#}")),
                }
            }
            ensure!(errors.is_empty(), "{}", errors.join("\n"));
            ensure!(!steps.is_empty(), "队列没有已启用的脚本");
            let cost = steps.iter().fold(0usize, |total, (script, n, _)| {
                total.saturating_add(script.cost.max(1).saturating_mul(*n as usize))
            });
            ensure!(
                cost.saturating_mul(queue.repeat as usize) <= MAX_ACTIONS,
                "队列动作展开后超过上限"
            );
            Ok(Self {
                steps,
                speed: queue.speed,
                repeat: queue.repeat,
                daily: None,
                client_size: queue.window_client_size,
            })
            .and_then(Self::require_direct_supported)
        } else {
            Ok(Self {
                steps: vec![(Loaded::load(path.to_path_buf(), 1.)?, 1, 0.)],
                speed: 1.,
                repeat: 1,
                daily: None,
                client_size: None,
            })
            .and_then(Self::require_direct_supported)
        }
    }

    fn require_direct_supported(self) -> Result<Self> {
        ensure!(
            self.steps.iter().all(|(x, _, _)| x.daily_params.is_none()),
            "daily_rewards_auto 必须通过 import-legacy 明确选定隔离目标与原始参考图"
        );
        Ok(self)
    }

    pub fn check_geometry(&self, target: &Target) -> Result<()> {
        if let Some(size) = self.client_size.filter(|_| self.daily.is_none()) {
            let actual = target.window_client_size()?;
            ensure!(
                actual == (size.width, size.height),
                "旧坐标脚本要求客户区 {}×{}，实测 {}×{}；请在隔离会话校准窗口，不会自动缩放坐标",
                size.width,
                size.height,
                actual.0,
                actual.1
            );
        }
        Ok(())
    }

    pub fn validate_target(&self, target: &Target, isolated: bool) -> Result<()> {
        if self
            .steps
            .iter()
            .any(|(script, _, _)| script.requires_native)
        {
            ensure!(
                matches!(target, Target::Win32 { .. }) && isolated,
                "此旧脚本包含需要独立 Windows 会话的鼠标、键盘或截图动作"
            );
        }
        let mut paths = BTreeSet::new();
        for (_, name) in self
            .steps
            .iter()
            .flat_map(|(step, _, _)| step.screenshot_names.iter().enumerate())
        {
            ensure!(paths.insert(name), "队列中同名截图会覆盖，需改名");
            Handler::check_screenshot_output(name)?;
        }
        Ok(())
    }

    pub fn execute(&self, target: &Target, isolated: bool) -> Result<bool> {
        ensure!(self.daily.is_none(), "安全日常必须走专用视觉执行器");
        self.validate_target(target, isolated)?;
        self.check_geometry(target)?;
        let mut live = Live {
            target,
            input_sent: false,
        };
        self.run(&mut live)?;
        Ok(live.input_sent)
    }

    pub fn rehearse(&self, frames: &[PathBuf]) -> Result<Rehearsal> {
        if let Some(daily) = &self.daily {
            let report = daily.rehearsal(frames)?;
            let clicks = report
                .proposed_clicks
                .iter()
                .map(|p| ProposedClick {
                    x: p.x as i32,
                    y: p.y as i32,
                    button: "left".into(),
                })
                .collect();
            return Ok(Rehearsal {
                clicks,
                image_observations: report.frame_count,
                daily: Some(report),
                ..Rehearsal::default()
            });
        }
        let mut replay = Replay {
            frames,
            result: Rehearsal::default(),
        };
        self.run(&mut replay)?;
        ensure!(
            frames.len() == replay.result.image_observations,
            "多余的离线帧：给定 {} 帧，执行路径只使用 {} 帧",
            frames.len(),
            replay.result.image_observations
        );
        Ok(replay.result)
    }

    fn run(&self, backend: &mut impl Backend) -> Result<()> {
        for _ in 0..self.repeat {
            for (script, repeats, wait) in &self.steps {
                backend.pause(Duration::from_secs_f64(*wait / self.speed));
                for _ in 0..*repeats {
                    script
                        .execute(
                            &script.script.actions,
                            backend,
                            self.speed,
                            &mut BTreeMap::new(),
                        )
                        .with_context(|| format!("执行 {}", script.path.display()))?;
                }
            }
        }
        Ok(())
    }
}

impl Loaded {
    fn load(path: PathBuf, speed: f64) -> Result<Self> {
        let raw = bytes(&path)?;
        let script: Script = read_bytes(&raw, &path)?;
        ensure!(!script.actions.is_empty(), "脚本没有动作");
        let daily_params = match script.actions.as_slice() {
            [a] if matches!(a.kind, ActionKind::Daily(_)) => {
                let ActionKind::Daily(params) = &a.kind else {
                    unreachable!()
                };
                ensure!(
                    a.condition.trim().is_empty()
                        && a.repeat_count == 1
                        && a.delay_before == 0.
                        && a.delay_after == 0.,
                    "安全日常动作不能附带条件、重复或其他等待"
                );
                Some(params.validate()?)
            }
            _ => None,
        };
        let mut hash = Sha256::new();
        hash.update(Sha256::digest(raw));
        let mut loaded = Self {
            script,
            images: BTreeMap::new(),
            path,
            cost: 0,
            digest: String::new(),
            titles: BTreeSet::new(),
            requires_native: false,
            screenshot_names: BTreeSet::new(),
            daily_params,
        };
        let mut resources = BTreeSet::new();
        let mut titles = BTreeSet::new();
        let mut requires_native = false;
        let mut screenshot_names = BTreeSet::new();
        loaded.cost = loaded
            .inspect(
                &loaded.script.actions,
                speed,
                &mut Vec::new(),
                &mut resources,
                &mut titles,
                &mut requires_native,
                &mut screenshot_names,
            )
            .with_context(|| format!("检查 {}", loaded.path.display()))?;
        let mut errors = Vec::new();
        for source in resources {
            let name = basename(&source);
            let decoded = (|| -> Result<GrayImage> {
                let bytes = if let Some(encoded) = loaded.script.embedded_images.get(name) {
                    ensure!(encoded.len() <= MAX_BYTES as usize, "内嵌模板过大");
                    STANDARD.decode(encoded)?
                } else {
                    let parent = loaded.path.parent().unwrap_or(Path::new("."));
                    let path = resolve(parent, &source, true).context("缺少模板文件")?;
                    bytes(&path)?
                };
                hash.update(Sha256::digest(source.as_bytes()));
                hash.update(Sha256::digest(&bytes));
                gray(&bytes)
            })();
            match decoded {
                Ok(image) => {
                    loaded.images.insert(source, image);
                }
                Err(error) => errors.push(format!("{name}：{error:#}")),
            }
        }
        ensure!(
            errors.is_empty(),
            "{}：{}",
            loaded.path.display(),
            errors.join("；")
        );
        loaded.digest = format!("{:x}", hash.finalize());
        loaded.titles = titles;
        loaded.requires_native = requires_native;
        loaded.screenshot_names = screenshot_names;
        Ok(loaded)
    }

    fn group(&self, name: &str) -> Result<&Group> {
        self.script
            .local_action_groups
            .get(name)
            .or_else(|| self.script.action_groups.get(name))
            .with_context(|| format!("找不到动作组 {name}"))
    }

    fn inspect<'a>(
        &'a self,
        actions: &'a [Action],
        speed: f64,
        stack: &mut Vec<&'a str>,
        resources: &mut BTreeSet<String>,
        titles: &mut BTreeSet<String>,
        requires_native: &mut bool,
        screenshot_names: &mut BTreeSet<String>,
    ) -> Result<usize> {
        let mut cost = 0usize;
        for action in actions {
            let mut unit_cost: usize = 1;
            validate_condition(&action.condition)?;
            if let Some(title) = action
                .window_title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                titles.insert(title.to_owned());
            }
            ensure!(
                (1..=1000).contains(&action.repeat_count),
                "动作重复次数超出范围"
            );
            delay(action.delay_before, speed)?;
            delay(action.delay_after, speed)?;
            let kind = match &action.kind {
                ActionKind::Basic(kind) => kind,
                ActionKind::Daily(params) => {
                    ensure!(
                        stack.is_empty() && self.daily_params.is_some(),
                        "安全日常必须是独立脚本的唯一动作，不可嵌入组中或混跑"
                    );
                    params.validate()?;
                    *requires_native = true;
                    cost = cost.saturating_add(1);
                    continue;
                }
                ActionKind::Extended(handler) => {
                    handler.validate(action.relative)?;
                    *requires_native = true;
                    if let Handler::Screenshot { filename, .. } = handler {
                        ensure!(
                            action.repeat_count == 1
                                && !screenshot_names
                                    .iter()
                                    .any(|n| n.eq_ignore_ascii_case(filename))
                                && screenshot_names.insert(filename.clone()),
                            "截图不能在同一计划中重复使用同一个文件名"
                        );
                    }
                    cost = cost.saturating_add(action.repeat_count as usize);
                    ensure!(cost <= MAX_ACTIONS, "动作展开后超过上限");
                    continue;
                }
            };
            match kind {
                Kind::MouseClickRelative { x, y, button } => {
                    ensure!(
                        *x >= 0
                            && *y >= 0
                            && matches!(button.as_str(), "left" | "right" | "middle"),
                        "无效的窗口点击参数"
                    );
                }
                Kind::ActionGroupRef { group_name } => {
                    ensure!(
                        stack.len() < 32 && !stack.contains(&group_name.as_str()),
                        "动作组循环引用或嵌套过深：{group_name}"
                    );
                    stack.push(group_name);
                    let output_count = screenshot_names.len();
                    unit_cost = unit_cost.saturating_add(self.inspect(
                        &self.group(group_name)?.actions,
                        speed,
                        stack,
                        resources,
                        titles,
                        requires_native,
                        screenshot_names,
                    )?);
                    ensure!(
                        output_count == screenshot_names.len() || action.repeat_count == 1,
                        "不能重复运行会写同一文件的截图组"
                    );
                    stack.pop();
                }
                Kind::ImageClick(image) | Kind::ImageCheck(image) | Kind::ImageWaitClick(image) => {
                    ensure!(
                        !basename(&image.image_path).is_empty()
                            && (0. ..=1.).contains(&image.confidence),
                        "无效图片匹配参数"
                    );
                    ensure!((0. ..=300.).contains(&image.timeout), "无效图片等待时间");
                    resources.insert(image.image_path.clone());
                }
                Kind::Wait { duration } => delay(*duration, speed)?,
            }
            cost = cost.saturating_add(unit_cost.saturating_mul(action.repeat_count as usize));
            ensure!(cost <= MAX_ACTIONS, "动作展开后超过上限");
        }
        Ok(cost)
    }

    fn execute(
        &self,
        actions: &[Action],
        backend: &mut impl Backend,
        speed: f64,
        vars: &mut BTreeMap<String, Value>,
    ) -> Result<()> {
        for (index, action) in actions.iter().enumerate() {
            if !condition(&action.condition, vars) {
                backend.skip();
                continue;
            }
            backend.pause(Duration::from_secs_f64(action.delay_before / speed));
            for repeat in 0..action.repeat_count {
                if repeat > 0 {
                    backend.pause(Duration::from_millis(100));
                }
                let kind = match &action.kind {
                    ActionKind::Basic(kind) => kind,
                    ActionKind::Daily(_) => bail!("安全日常不能通过旧坐标执行器运行"),
                    ActionKind::Extended(handler) => {
                        backend
                            .extended(handler, action.relative)
                            .with_context(|| format!("第 {} 个动作", index + 1))?;
                        backend.pause(Duration::from_secs_f64(action.delay_after / speed));
                        continue;
                    }
                };
                let result = match kind {
                    Kind::MouseClickRelative { x, y, button } => backend.click(*x, *y, button),
                    Kind::ActionGroupRef { group_name } => self
                        .execute(&self.group(group_name)?.actions, backend, speed, vars)
                        .with_context(|| format!("动作组 {group_name}")),
                    Kind::Wait { duration } => {
                        backend.pause(Duration::from_secs_f64(*duration / speed));
                        Ok(())
                    }
                    Kind::ImageCheck(image) => {
                        let template = &self.images[&image.image_path];
                        let point =
                            backend.find(template, image.confidence, Duration::from_millis(350))?;
                        let key = marker(&image.image_path);
                        vars.insert(key.clone(), Value::Flag(point.is_some()));
                        if let Some((cx, cy)) = point {
                            let (w, h) = template.dimensions();
                            for (suffix, number) in [
                                ("x", cx - w / 2),
                                ("y", cy - h / 2),
                                ("width", w),
                                ("height", h),
                            ] {
                                vars.insert(format!("{key}_{suffix}"), Value::Number(number));
                            }
                        }
                        Ok(())
                    }
                    Kind::ImageClick(image) | Kind::ImageWaitClick(image) => {
                        let wait = if matches!(kind, Kind::ImageWaitClick(_)) {
                            Duration::from_secs_f64(image.timeout)
                        } else {
                            Duration::from_secs(2)
                        };
                        let Some((x, y)) = backend.find(
                            &self.images[&image.image_path],
                            image.confidence,
                            wait,
                        )?
                        else {
                            bail!(
                                "第 {} 个动作找不到模板 {}",
                                index + 1,
                                basename(&image.image_path)
                            );
                        };
                        backend.click(x as i32, y as i32, "left")
                    }
                };
                result.with_context(|| format!("第 {} 个动作", index + 1))?;
                backend.pause(Duration::from_secs_f64(action.delay_after / speed));
            }
        }
        Ok(())
    }
}
enum Value {
    Flag(bool),
    Number(u32),
}
impl Value {
    fn text(&self) -> String {
        match self {
            Value::Flag(true) => "True".into(),
            Value::Flag(false) => "False".into(),
            Value::Number(v) => v.to_string(),
        }
    }
    fn truthy(&self) -> bool {
        matches!(self, Value::Flag(true)) || matches!(self, Value::Number(v) if *v != 0)
    }
}

fn validate_condition(expr: &str) -> Result<()> {
    let expr = expr.trim();
    if expr.is_empty() {
        return Ok(());
    }
    let terms = expr.matches("==").count() + expr.matches("!=").count();
    let operand = |s: &str| !s.trim().is_empty() && s.trim() != "$";
    if terms == 1 {
        if let Some((l, r)) = expr.split_once("==").or_else(|| expr.split_once("!=")) {
            ensure!(operand(l) && operand(r), "条件表达式缺少操作数：{expr}");
            return Ok(());
        }
    }
    ensure!(
        terms == 0
            && expr
                .strip_prefix('$')
                .is_some_and(|key| !key.is_empty() && !key.contains(['=', '!', '$', ' '])),
        "不支持的条件表达式：{expr}"
    );
    Ok(())
}

fn condition(expression: &str, vars: &BTreeMap<String, Value>) -> bool {
    let expression = expression.trim();
    let value = |text: &str| {
        let text = text.trim();
        if let Some(key) = text.strip_prefix('$') {
            vars.get(key).map(Value::text).unwrap_or_default()
        } else {
            text.to_owned()
        }
    };
    if let Some((left, right)) = expression.split_once("==") {
        value(left) == value(right)
    } else if let Some((left, right)) = expression.split_once("!=") {
        value(left) != value(right)
    } else if let Some(key) = expression.strip_prefix('$') {
        vars.get(key).is_some_and(Value::truthy)
    } else {
        expression.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebases_windows_queue_paths_and_rejects_group_cycles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let queue = dir.path().join("test.scripts.json");
        let script = dir.path().join("动作.rpa.json");
        fs::write(&queue, r#"{"scripts":[{"path":"C:\\old\\动作.rpa.json"}]}"#)?;
        fs::write(
            &script,
            r#"{"actions":[{"action_type":"mouse_click_relative","params":{"x":0,"y":0}}]}"#,
        )?;
        assert!(Plan::load(&queue).is_ok());
        fs::write(
            &script,
            r#"{"actions":[{"action_type":"action_group_ref","params":{"group_name":"A"}}],"local_action_groups":{"A":{"actions":[{"action_type":"action_group_ref","params":{"group_name":"A"}}]}}}"#,
        )?;
        assert!(format!("{:#}", Plan::load(&queue).err().unwrap()).contains("循环引用"));
        Ok(())
    }
}
