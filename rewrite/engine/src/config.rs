use crate::{
    legacy::Imported,
    process::{invoke, Scope},
    session::{Location, Settings},
    target::Target,
};
use anyhow::{bail, ensure, Context, Result};
use chrono::NaiveTime;
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Deserialize)]
pub struct Config {
    pub database: PathBuf,
    #[serde(default)]
    pub jobs: Vec<Job>,
    pub wmpf: Option<Wmpf>,
    pub child_session: Option<Settings>,
    #[serde(skip)]
    pub directory: PathBuf,
    #[serde(skip)]
    pub revision: String,
}

#[derive(Deserialize)]
pub struct Wmpf {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "cdp_port")]
    pub cdp_port: u16,
}

fn cdp_port() -> u16 {
    62666
}

impl Wmpf {
    pub fn listening(&self) -> bool {
        self.enabled
            && TcpStream::connect_timeout(
                &SocketAddr::from(([127, 0, 0, 1], self.cdp_port)),
                Duration::from_millis(250),
            )
            .is_ok()
    }
}

#[derive(Deserialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub location: Location,
    pub schedule: Option<Schedule>,
    #[serde(default = "catch_up")]
    pub catch_up_seconds: u64,
    #[serde(default = "retry_window")]
    pub retry_window_seconds: u64,
    #[serde(default = "run_timeout")]
    pub timeout_seconds: u64,
    #[serde(default = "retry_limit")]
    pub retry_limit: u32,
    pub network: Option<SocketAddr>,
    pub update_probe: Option<Command>,
    pub ready_file: Option<PathBuf>,
    pub action: Action,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Schedule {
    pub time: NaiveTime,
    pub timezone: Tz,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Legacy {
        script: PathBuf,
        target: Target,
        launch: Option<Command>,
        imported: Option<Imported>,
    },
    Project {
        command: Command,
        #[serde(default)]
        retry_safe: bool,
    },
    Visual {
        profile: PathBuf,
        references: PathBuf,
        task: String,
        #[serde(default)]
        then: Vec<String>,
        viewport: Option<[u32; 4]>,
        target: Target,
    },
    Catalog {
        project: String,
        install: PathBuf,
    },
}

#[derive(Deserialize)]
pub struct Command {
    program: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    cwd: Option<PathBuf>,
}

impl Command {
    pub fn check(&self, dir: &Path) -> Result<()> {
        ensure!(
            self.program.is_absolute() || self.program.components().count() > 1,
            "命令路径应为绝对路径或带目录的相对路径（例如 ./runner）"
        );
        ensure!(
            dir.join(&self.program).is_file(),
            "命令文件不存在：{}",
            self.program.display()
        );
        if let Some(cwd) = &self.cwd {
            ensure!(
                dir.join(cwd).is_dir(),
                "命令工作目录不存在：{}",
                cwd.display()
            );
        }
        Ok(())
    }

    pub fn run(&self, dir: &Path, seconds: u64, scope: Scope) -> Result<Option<i32>> {
        self.check(dir)?;
        let cwd = self
            .cwd
            .as_ref()
            .map_or_else(|| dir.to_path_buf(), |p| dir.join(p));
        let (status, _) = invoke(
            &dir.join(&self.program),
            &self.args,
            Some(&cwd),
            Duration::from_secs(seconds),
            false,
            scope,
        )?;
        Ok(status.code())
    }
}

impl Action {
    pub fn required_location(&self) -> Option<Location> {
        match self {
            Self::Legacy {
                imported: Some(plan),
                ..
            } => Some(if plan.isolated_host {
                Location::Host
            } else {
                Location::ChildSession
            }),
            _ => None,
        }
    }

    pub fn isolated_only(&self) -> bool {
        matches!(
            self,
            Self::Project { .. }
                | Self::Catalog { .. }
                | Self::Legacy {
                    launch: Some(_),
                    ..
                }
                | Self::Legacy {
                    imported: Some(_),
                    ..
                }
        )
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("读取配置 {}", path.display()))?;
        let bytes = crate::legacy::bytes(&path)?;
        Self::from_bytes(&path, &bytes)
    }

    pub fn from_bytes(path: &Path, bytes: &[u8]) -> Result<Self> {
        let mut config: Self = crate::legacy::read_bytes(bytes, path)?;
        config.revision = format!("{:x}", Sha256::digest(bytes));
        config.directory = path.parent().context("配置缺少上级目录")?.to_path_buf();
        config.database = config.directory.join(&config.database);
        if let Some(settings) = &mut config.child_session {
            ensure!(
                (640..=3840).contains(&settings.width) && (480..=2160).contains(&settings.height),
                "子会话分辨率超出范围"
            );
            settings.helper = config.directory.join(&settings.helper);
        }
        let mut ids = BTreeSet::new();
        for job in &mut config.jobs {
            ensure!(
                !job.id.is_empty()
                    && job
                        .id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    && ids.insert(&job.id),
                "任务 ID 重复或格式无效：{}",
                job.id
            );
            ensure!(
                job.catch_up_seconds <= 86_400 && (1..=86_400).contains(&job.retry_window_seconds),
                "{} 的补跑或重试窗口超出范围",
                job.id
            );
            ensure!(
                (1..=21_600).contains(&job.timeout_seconds) && job.retry_limit <= 20,
                "{} 的超时或重试次数无效",
                job.id
            );
            if let Some(required) = job.action.required_location() {
                ensure!(
                    job.location == required,
                    "导入任务的位置必须与已确认的隔离环境一致"
                );
                ensure!(
                    required != Location::ChildSession || config.child_session.is_some(),
                    "导入任务需要配置 Windows 子会话控制器"
                );
            }
            let target = match &mut job.action {
                Action::Legacy {
                    script,
                    target,
                    launch,
                    imported,
                } => {
                    if let Some(plan) = imported {
                        ensure!(
                            launch.is_none() && matches!(target, Target::Win32 { .. }),
                            "导入任务必须使用单一原生 Windows 目标及专用启动配置"
                        );
                        ensure!(
                            plan.schema == crate::legacy::IMPORT_SCHEMA
                                && plan.fingerprint.len() == 64,
                            "导入计划版本或校验值无效"
                        );
                        if let Some(startup) = &plan.startup {
                            crate::legacy_launch::delay_valid(startup.delay_after_launch)?;
                        }
                    }
                    *script = config.directory.join(&script);
                    Some(target)
                }
                Action::Visual {
                    profile,
                    references,
                    target,
                    ..
                } => {
                    *profile = config.directory.join(&profile);
                    *references = config.directory.join(&references);
                    Some(target)
                }
                _ => None,
            };
            if let Some(target) = target {
                if let Target::Adb { adb, .. } = target {
                    if adb.components().count() > 1 || adb.starts_with(".") {
                        *adb = config.directory.join(&adb);
                    }
                }
                target.validate()?;
            }
        }
        ensure!(
            config.wmpf.as_ref().is_none_or(|w| w.cdp_port != 0),
            "WMPF 端口不可为 0"
        );
        Ok(config)
    }

    pub fn job(&self, id: &str) -> Result<&Job> {
        self.jobs
            .iter()
            .find(|job| job.id == id)
            .with_context(|| format!("未知任务 {id}"))
    }
}

impl Job {
    pub fn check_network(&self) -> Result<()> {
        if let Some(address) = self.network {
            if TcpStream::connect_timeout(&address, Duration::from_secs(3)).is_err() {
                bail!("网络探测失败：{address}");
            }
        }
        Ok(())
    }
}

fn catch_up() -> u64 {
    3600
}
fn retry_window() -> u64 {
    3600
}
fn run_timeout() -> u64 {
    1800
}
fn retry_limit() -> u32 {
    8
}

#[derive(Deserialize)]
struct ProjectPreset {
    id: String,
    program: Option<PathBuf>,
    #[serde(default)]
    args: Vec<String>,
}

impl Command {
    pub fn preset(id: &str, install: &Path) -> Result<Self> {
        ensure!(
            cfg!(windows),
            "目录预设需要 Windows，其他环境可提供自定义适配器"
        );
        let catalog: Vec<ProjectPreset> =
            serde_json::from_str(include_str!("../../app/assets/projects.json"))?;
        let entry = catalog
            .into_iter()
            .find(|project| project.id == id)
            .with_context(|| format!("项目目录中没有 {id}"))?;
        let program = entry
            .program
            .with_context(|| format!("{id} 需要自定义适配器"))?;
        Ok(Self {
            program: install.join(program),
            args: entry.args,
            cwd: Some(install.to_owned()),
        })
    }
}
