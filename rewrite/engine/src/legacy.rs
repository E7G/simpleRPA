use crate::{target::Target, vision};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::GrayImage;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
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
        #[serde(default = "unit")]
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

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("读取 {}", path.display()))?;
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
    candidates.into_iter().find(|p| p.is_file())
}

fn delay(value: f64, speed: f64) -> Result<()> {
    let seconds = value / speed;
    ensure!(
        seconds.is_finite() && (0. ..=3600.).contains(&seconds),
        "无效动作等待时间：{seconds}"
    );
    Ok(())
}

fn pause(value: f64, speed: f64) {
    thread::sleep(Duration::from_secs_f64(value / speed));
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
        for _ in 0..self.repeat {
            for (script, repeats, wait) in &self.steps {
                pause(*wait, self.speed);
                for _ in 0..*repeats {
                    script
                        .execute(
                            &script.script.actions,
                            target,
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
        };
        let mut resources = BTreeSet::new();
        loaded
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
                    STANDARD.decode(encoded)?
                } else {
                    let parent = loaded.path.parent().unwrap_or(Path::new("."));
                    let path = resolve(parent, &source, true).context("缺少模板文件")?;
                    fs::read(path)?
                };
                Ok(image::load_from_memory(&bytes)?.into_luma8())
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
    ) -> Result<()> {
        for action in actions {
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
                    self.inspect(&self.group(group_name)?.actions, speed, stack, resources)?;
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
        }
        Ok(())
    }

    fn execute(
        &self,
        actions: &[Action],
        target: &Target,
        speed: f64,
        vars: &mut BTreeMap<String, bool>,
    ) -> Result<()> {
        for (index, action) in actions.iter().enumerate() {
            if !condition(&action.condition, vars) {
                continue;
            }
            pause(action.delay_before, speed);
            for _ in 0..action.repeat_count {
                let result = match &action.kind {
                    Kind::MouseClickRelative { x, y, button } => target.click(*x, *y, button),
                    Kind::ActionGroupRef { group_name } => {
                        self.execute(&self.group(group_name)?.actions, target, speed, vars)
                    }
                    Kind::Wait { duration } => {
                        pause(*duration, speed);
                        Ok(())
                    }
                    Kind::ImageCheck(image) => {
                        let point = self.locate(target, image, Duration::from_millis(350))?;
                        vars.insert(marker(&image.image_path), point.is_some());
                        Ok(())
                    }
                    Kind::ImageClick(image) | Kind::ImageWaitClick(image) => {
                        let wait = if matches!(action.kind, Kind::ImageWaitClick(_)) {
                            Duration::from_secs_f64(image.timeout)
                        } else {
                            Duration::from_secs(2)
                        };
                        let Some((x, y)) = self.locate(target, image, wait)? else {
                            bail!(
                                "第 {} 个动作找不到模板 {}",
                                index + 1,
                                basename(&image.image_path)
                            );
                        };
                        target.click(x as i32, y as i32, "left")
                    }
                };
                result.with_context(|| format!("第 {} 个动作", index + 1))?;
                pause(action.delay_after, speed);
            }
        }
        Ok(())
    }

    fn locate(
        &self,
        target: &Target,
        image: &ImageAction,
        wait: Duration,
    ) -> Result<Option<(u32, u32)>> {
        let template = &self.images[&image.image_path];
        let started = std::time::Instant::now();
        loop {
            let point = vision::find(&target.screenshot()?, template, image.confidence)?;
            if point.is_some() || started.elapsed() >= wait {
                return Ok(point);
            }
            thread::sleep(Duration::from_millis(150));
        }
    }
}

fn condition(expression: &str, vars: &BTreeMap<String, bool>) -> bool {
    let expression = expression.trim();
    let value = |text: &str| {
        let text = text.trim();
        if let Some(key) = text.strip_prefix('$') {
            vars.get(key)
                .map(|v| if *v { "True" } else { "False" })
                .unwrap_or("")
                .to_owned()
        } else {
            text.to_owned()
        }
    };
    if let Some((left, right)) = expression.split_once("==") {
        value(left) == value(right)
    } else if let Some((left, right)) = expression.split_once("!=") {
        value(left) != value(right)
    } else if let Some(key) = expression.strip_prefix('$') {
        vars.get(key).copied().unwrap_or(false)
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
