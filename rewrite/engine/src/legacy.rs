use crate::{target::Target, vision};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::GrayImage;
use serde::{Deserialize, Serialize};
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

#[derive(Deserialize)]
struct Action {
    #[serde(flatten)]
    kind: Kind,
    #[serde(default)]
    condition: String,
    #[serde(default)]
    delay_before: f64,
    #[serde(default)]
    delay_after: f64,
    #[serde(default = "one")]
    repeat_count: u32,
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

struct Loaded {
    script: Script,
    images: BTreeMap<String, GrayImage>,
    path: PathBuf,
    cost: usize,
}

pub struct Plan {
    steps: Vec<(Loaded, u32, f64)>,
    speed: f64,
    repeat: u32,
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

fn bytes(path: &Path) -> Result<Vec<u8>> {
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

fn gray(bytes: &[u8]) -> Result<GrayImage> {
    let reader = || image::ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let (w, h) = reader()?.into_dimensions()?;
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "图片超过尺寸上限"
    );
    Ok(reader()?.decode()?.into_luma8())
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = bytes(path)?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    serde_json::from_slice(bytes).with_context(|| format!("解析 {}", path.display()))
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
}
struct Live<'a>(&'a Target);
impl Backend for Live<'_> {
    fn pause(&mut self, duration: Duration) {
        thread::sleep(duration);
    }
    fn click(&mut self, x: i32, y: i32, button: &str) -> Result<()> {
        self.0.click(x, y, button)
    }
    fn find(
        &mut self,
        template: &GrayImage,
        confidence: f32,
        timeout: Duration,
    ) -> Result<Option<(u32, u32)>> {
        let started = std::time::Instant::now();
        loop {
            let point = vision::find(&self.0.screenshot()?, template, confidence)?;
            if point.is_some() || started.elapsed() >= timeout {
                return Ok(point);
            }
            thread::sleep(
                Duration::from_millis(150).min(timeout.saturating_sub(started.elapsed())),
            );
        }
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
    pub fn load(path: &Path) -> Result<Self> {
        if path.to_string_lossy().ends_with(".scripts.json") {
            let queue: Queue = read(path)?;
            ensure!(!queue.infinite, "定时队列需要有限的重复次数");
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
            })
        } else {
            Ok(Self {
                steps: vec![(Loaded::load(path.to_path_buf(), 1.)?, 1, 0.)],
                speed: 1.,
                repeat: 1,
            })
        }
    }

    pub fn execute(&self, target: &Target) -> Result<()> {
        self.run(&mut Live(target))
    }

    pub fn rehearse(&self, frames: &[PathBuf]) -> Result<Rehearsal> {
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
        let script: Script = read(&path)?;
        let mut loaded = Self {
            script,
            images: BTreeMap::new(),
            path,
            cost: 0,
        };
        let mut resources = BTreeSet::new();
        loaded.cost = loaded
            .inspect(
                &loaded.script.actions,
                speed,
                &mut Vec::new(),
                &mut resources,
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
    ) -> Result<usize> {
        let mut cost = 0usize;
        for action in actions {
            let mut unit_cost: usize = 1;
            validate_condition(&action.condition)?;
            ensure!(
                (1..=1000).contains(&action.repeat_count),
                "动作重复次数超出范围"
            );
            delay(action.delay_before, speed)?;
            delay(action.delay_after, speed)?;
            match &action.kind {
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
                    unit_cost = unit_cost.saturating_add(self.inspect(
                        &self.group(group_name)?.actions,
                        speed,
                        stack,
                        resources,
                    )?);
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
                let result = match &action.kind {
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
                        let wait = if matches!(action.kind, Kind::ImageWaitClick(_)) {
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
