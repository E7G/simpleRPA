use crate::{target::Target, vision};
use anyhow::{ensure, Context, Result};
use image::{
    imageops::{self, FilterType},
    GrayImage,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::Path,
    thread,
    time::{Duration, Instant},
};

type BoxPx = [u32; 4];

#[derive(Deserialize)]
struct Profile {
    reference_header: u32,
    markers: BTreeMap<String, Marker>,
    tasks: Vec<Task>,
}

#[derive(Deserialize)]
struct Marker {
    file: String,
    crop: BoxPx,
    search: BoxPx,
    #[serde(default = "threshold")]
    confidence: f32,
}

#[derive(Deserialize)]
struct Task {
    id: String,
    page: Vec<String>,
    click: String,
    #[serde(default)]
    after: Vec<String>,
}

struct Patch {
    image: GrayImage,
    search: BoxPx,
    confidence: f32,
}

pub struct Visual {
    task: Task,
    patches: BTreeMap<String, Patch>,
    header: u32,
    width: u32,
    height: u32,
    viewport: Option<BoxPx>,
    digest: String,
}

#[derive(Debug, Serialize)]
pub struct Observation {
    pub page: bool,
    pub button: Option<(u32, u32)>,
    pub confirmed: bool,
}

fn threshold() -> f32 {
    0.93
}

impl Visual {
    pub fn load(
        profile: &Path,
        references: &Path,
        id: &str,
        viewport: Option<BoxPx>,
    ) -> Result<Self> {
        let raw = crate::legacy::bytes(profile)?;
        Self::load_from_bytes(&raw, references, id, viewport)
    }

    pub(crate) fn load_from_bytes(
        raw: &[u8],
        references: &Path,
        id: &str,
        viewport: Option<BoxPx>,
    ) -> Result<Self> {
        let profile: Profile = serde_json::from_slice(raw)?;
        let mut digest = Sha256::new();
        digest.update(Sha256::digest(raw));
        let task = profile
            .tasks
            .into_iter()
            .find(|task| task.id == id)
            .with_context(|| format!("找不到视觉任务 {id}"))?;
        ensure!(!task.page.is_empty(), "视觉任务至少需要一个页面锚点");
        let references = references
            .canonicalize()
            .with_context(|| format!("缺少本地视觉参考图目录：{}", references.display()))?;
        let mut patches = BTreeMap::new();
        let mut references_by_file = BTreeMap::new();
        let mut width = 0;
        let mut height = 0;
        for name in task.page.iter().chain([&task.click]).chain(&task.after) {
            if patches.contains_key(name) {
                continue;
            }
            let marker = profile
                .markers
                .get(name)
                .with_context(|| format!("未知锚点 {name}"))?;
            let file = Path::new(&marker.file);
            ensure!(
                file.components().count() == 1 && file.file_name().is_some(),
                "锚点图片须在参考图目录中"
            );
            let requested = references.join(file);
            let file = requested
                .canonicalize()
                .with_context(|| format!("缺少原始视觉参考图 {}", requested.display()))?;
            ensure!(file.starts_with(&references), "参考图不在选定的本地目录");
            let raw = match references_by_file.entry(file) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let raw = crate::legacy::bytes(entry.key())?;
                    digest.update(Sha256::digest(&raw));
                    let image = crate::legacy::gray(&raw)
                        .with_context(|| format!("打开参考图 {}", entry.key().display()))?;
                    entry.insert(image)
                }
            };
            width = width.max(raw.width());
            height = height.max(raw.height());
            let [x, y, w, h] = marker.crop;
            ensure!(
                y >= profile.reference_header && valid(marker.crop, raw.width(), raw.height()),
                "锚点裁剪超界 {name}"
            );
            let [sx, sy, sw, sh] = marker.search;
            ensure!(
                sy >= profile.reference_header
                    && valid(marker.search, raw.width(), raw.height())
                    && sw >= w
                    && sh >= h
                    && (0.5..=1.).contains(&marker.confidence),
                "锚点搜索范围无效 {name}"
            );
            patches.insert(
                name.clone(),
                Patch {
                    image: imageops::crop_imm(&*raw, x, y, w, h).to_image(),
                    search: [sx, sy - profile.reference_header, sw, sh],
                    confidence: marker.confidence,
                },
            );
        }
        ensure!(height > profile.reference_header, "锚点参考图为空");
        Ok(Self {
            task,
            patches,
            header: profile.reference_header,
            width,
            height,
            viewport,
            digest: format!("{:x}", digest.finalize()),
        })
    }

    pub(crate) fn fingerprint(&self) -> &str {
        &self.digest
    }

    fn view(&self, frame: &GrayImage) -> Result<(GrayImage, BoxPx)> {
        let (w, h) = frame.dimensions();
        let full = f64::from(self.height) / f64::from(self.width);
        let game = f64::from(self.height - self.header) / f64::from(self.width);
        let viewport = if let Some(explicit) = self.viewport {
            explicit
        } else {
            let ratio = f64::from(h) / f64::from(w);
            let y = if (ratio - full).abs() < (ratio - game).abs() {
                (h * self.header + self.height / 2) / self.height
            } else {
                0
            };
            [0, y, w, h - y]
        };
        ensure!(valid(viewport, w, h), "游戏视口超出截图");
        let [x, y, sw, sh] = viewport;
        ensure!(
            (f64::from(sh) / f64::from(sw) / game - 1.).abs() <= 0.035,
            "游戏视口比例变化，需校准 viewport"
        );
        let cropped = imageops::crop_imm(frame, x, y, sw, sh).to_image();
        let game = imageops::resize(
            &cropped,
            self.width,
            self.height - self.header,
            FilterType::Triangle,
        );
        Ok((game, viewport))
    }

    fn locate(&self, frame: &GrayImage, marker: &str) -> Result<Option<(u32, u32)>> {
        let patch = &self.patches[marker];
        let [x, y, w, h] = patch.search;
        let roi = imageops::crop_imm(frame, x, y, w, h).to_image();
        Ok(vision::find(&roi, &patch.image, patch.confidence)?.map(|(a, b)| (a + x, b + y)))
    }

    fn all(&self, frame: &GrayImage, markers: &[String]) -> Result<bool> {
        for marker in markers {
            if self.locate(frame, marker)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn observe(&self, frame: &GrayImage) -> Result<Observation> {
        let (frame, [x, y, w, h]) = self.view(frame)?;
        let page = self.all(&frame, &self.task.page)?;
        let button = if page {
            self.locate(&frame, &self.task.click)?.map(|(a, b)| {
                (
                    x + (a * w + self.width / 2) / self.width,
                    y + (b * h + (self.height - self.header) / 2) / (self.height - self.header),
                )
            })
        } else {
            None
        };
        let confirmed = !self.task.after.is_empty() && self.all(&frame, &self.task.after)?;
        Ok(Observation {
            page,
            button,
            confirmed,
        })
    }

    pub fn execute(&self, target: &Target) -> Result<(), (i32, anyhow::Error)> {
        let inspect = || -> Result<Observation> { self.observe(&target.screenshot()?) };
        let started = Instant::now();
        let mut last = None;
        loop {
            let state = inspect().map_err(|error| (75, error))?;
            if state.confirmed && state.button.is_none() {
                return Ok(());
            }
            if let Some(point) = state.button {
                if last.is_some_and(|(x, y): (u32, u32)| {
                    x.abs_diff(point.0) <= 5 && y.abs_diff(point.1) <= 5
                }) {
                    target
                        .click(point.0 as i32, point.1 as i32, "left")
                        .map_err(|error| (30, error))?;
                    break;
                }
            }
            last = state.button;
            if started.elapsed() >= Duration::from_secs(6) {
                if state.page {
                    return Err((20, anyhow::anyhow!("页面已识别，目标按钮未稳定出现")));
                }
                return Err((75, anyhow::anyhow!("未找到预期页面锚点，等待页面就绪")));
            }
            thread::sleep(Duration::from_millis(200));
        }
        if self.task.after.is_empty() {
            return Err((10, anyhow::anyhow!("已发送点击，当前没有对应的完成画面")));
        }
        {
            let started = Instant::now();
            loop {
                let state = inspect().map_err(|error| (30, error))?;
                if state.confirmed && state.button.is_none() {
                    break;
                }
                if started.elapsed() >= Duration::from_secs(8) {
                    return Err((30, anyhow::anyhow!("按钮已点击，后续画面未确认")));
                }
                thread::sleep(Duration::from_millis(250));
            }
        }
        Ok(())
    }
}

fn valid([x, y, w, h]: BoxPx, width: u32, height: u32) -> bool {
    w > 0
        && h > 0
        && x.checked_add(w).is_some_and(|end| end <= width)
        && y.checked_add(h).is_some_and(|end| end <= height)
}
