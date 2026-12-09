use crate::{
    config::Config,
    daily,
    legacy::{self, ClientSize, Imported, ImportedEntry, Plan, IMPORT_SCHEMA},
    legacy_launch::{self, Approved, LaunchView, OldStartup, Registry},
    session::Location,
};
use anyhow::{ensure, Context, Result};
use clap::Args;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct Options {
    source: PathBuf,
    #[arg(long)]
    id: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long, value_enum, default_value = "child-session")]
    location: Location,
    #[arg(long)]
    isolated_vm: bool,
    #[arg(long)]
    draft: Option<PathBuf>,
    #[arg(long, value_name = "DIRECTORY")]
    daily_references: Option<PathBuf>,
    #[arg(long)]
    legacy_command_file: Option<PathBuf>,
    #[arg(long, requires = "legacy_command_file")]
    legacy_command_id: Option<String>,
    #[arg(long, conflicts_with = "skip_launch")]
    launch_exe: Option<PathBuf>,
    #[arg(long, requires = "launch_exe")]
    launch_arg: Vec<String>,
    #[arg(long, requires = "launch_exe")]
    launch_cwd: Option<PathBuf>,
    #[arg(long, requires = "launch_exe")]
    launch_delay: Option<f64>,
    #[arg(long, requires = "launch_exe")]
    approve_launch: bool,
    #[arg(long, conflicts_with = "approve_launch")]
    skip_launch: bool,
    #[arg(long, requires = "expected_revision")]
    apply: bool,
    #[arg(long, requires = "apply")]
    expected_revision: Option<String>,
}

#[derive(Deserialize, Default)]
struct Queue {
    scripts: Vec<QueueEntry>,
    #[serde(default = "unit")]
    speed: f64,
    #[serde(default = "one")]
    repeat: u32,
    #[serde(default)]
    infinite: bool,
    #[serde(default)]
    offscreen: Option<bool>,
    #[serde(default)]
    hide_taskbar: bool,
    #[serde(default)]
    keep_offscreen: Option<bool>,
    #[serde(default)]
    window_client_size: Option<ClientSize>,
    #[serde(default)]
    window: Option<SavedWindow>,
    #[serde(default)]
    launch_command_id: Option<String>,
    #[serde(default)]
    launch_command: Option<OldStartup>,
}
#[derive(Deserialize)]
struct SavedWindow {
    title: Option<String>,
}
#[derive(Deserialize)]
struct QueueEntry {
    path: String,
    #[serde(default)]
    name: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default = "one")]
    repeat_count: u32,
    #[serde(default)]
    delay_before: f64,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    speed: Option<f64>,
    repeat: Option<u32>,
    infinite: Option<bool>,
    #[serde(default)]
    entries: Vec<DraftEdit>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftEdit {
    index: usize,
    enabled: Option<bool>,
    #[serde(alias = "repeat_count")]
    repeat: Option<u32>,
    delay_before: Option<f64>,
    path: Option<PathBuf>,
}

#[derive(Serialize)]
struct EntryView {
    index: usize,
    name: String,
    path: PathBuf,
    resolved_path: Option<PathBuf>,
    enabled: bool,
    repeat: u32,
    delay_before: f64,
}

#[derive(Serialize)]
struct DailyPreview {
    dry_run: bool,
    max_duration: u64,
    references: PathBuf,
    missing_references: Vec<String>,
    covered: &'static [&'static str],
    skipped: &'static [&'static str],
}

#[derive(Serialize)]
pub struct Preview {
    revision: String,
    ready: bool,
    applied: bool,
    source: PathBuf,
    source_kind: &'static str,
    job_id: String,
    name: String,
    target_title: Option<String>,
    location: Location,
    speed: f64,
    repeat: u32,
    infinite: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorded_client_size: Option<ClientSize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keep_offscreen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    daily: Option<DailyPreview>,
    entries: Vec<EntryView>,
    launch: LaunchView,
    errors: Vec<String>,
    warnings: Vec<String>,
}

fn one() -> u32 {
    1
}
fn unit() -> f64 {
    1.
}
fn yes() -> bool {
    true
}

fn old_path_name(raw: &str) -> &str {
    raw.rsplit(['/', '\\']).next().unwrap_or(raw)
}

fn source_label(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or("legacy");
    let suffix = if name.to_ascii_lowercase().ends_with(".scripts.json") {
        ".scripts.json"
    } else {
        ".rpa.json"
    };
    let n = name.len().saturating_sub(suffix.len());
    let display = name
        .get(..n)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(name);
    display.to_owned()
}

fn guessed_id(path: &Path) -> String {
    let label = source_label(path);
    let s: String = label
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    if s.is_empty() {
        let hash = format!("{:x}", Sha256::digest(path.to_string_lossy().as_bytes()));
        format!("legacy-{}", &hash[..10])
    } else {
        format!("legacy-{s}")
    }
}

fn selected_entry(p: &Path, parent: &Path) -> Option<PathBuf> {
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        parent.join(p)
    };
    candidate
        .canonicalize()
        .ok()
        .filter(|p| p.is_file() && valid_script_file(p))
}

fn valid_script_file(p: &Path) -> bool {
    p.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.to_ascii_lowercase().ends_with(".rpa.json"))
}

fn list_entries(
    source: &Path,
    originals: Vec<QueueEntry>,
    draft: Vec<DraftEdit>,
    is_queue: bool,
    errors: &mut Vec<String>,
) -> Vec<EntryView> {
    let parent = source.parent().unwrap_or(Path::new("."));
    let mut edits = BTreeMap::new();
    let mut order = Vec::new();
    for edit in draft {
        let idx = edit.index;
        if idx >= originals.len() {
            errors.push(format!("编辑的序号超出原脚本列表：{idx}"));
            continue;
        }
        if edits.insert(idx, edit).is_some() {
            errors.push(format!("编辑序号重复：{idx}"));
            continue;
        }
        order.push(idx);
    }
    let set: BTreeSet<_> = order.iter().copied().collect();
    order.extend((0..originals.len()).filter(|n| !set.contains(n)));
    order
        .into_iter()
        .map(|index| {
            let orig = &originals[index];
            let edit = edits.get(&index);
            let path = edit
                .and_then(|e| e.path.clone())
                .unwrap_or_else(|| PathBuf::from(&orig.path));
            let resolved_path = if edit.is_some_and(|e| e.path.is_some()) {
                selected_entry(&path, parent)
            } else if is_queue {
                legacy::resolve_script(parent, &orig.path).filter(|p| valid_script_file(p))
            } else {
                Some(source.to_path_buf())
            };
            EntryView {
                index,
                name: if orig.name.trim().is_empty() {
                    old_path_name(&orig.path).to_owned()
                } else {
                    orig.name.clone()
                },
                path,
                resolved_path,
                enabled: edit.and_then(|e| e.enabled).unwrap_or(orig.enabled),
                repeat: edit.and_then(|e| e.repeat).unwrap_or(orig.repeat_count),
                delay_before: edit
                    .and_then(|e| e.delay_before)
                    .unwrap_or(orig.delay_before),
            }
        })
        .collect()
}

fn select_old(
    args: &Options,
    queue: &mut Queue,
    registry_bytes: Option<&[u8]>,
) -> Result<Option<OldStartup>> {
    if let Some(file) = &args.legacy_command_file {
        let id = args
            .legacy_command_id
            .as_deref()
            .or(queue.launch_command_id.as_deref())
            .filter(|s| !s.is_empty())
            .context("请明确选择旧启动命令 ID")?;
        let mut registry: Registry = legacy::read_bytes(registry_bytes.unwrap_or_default(), file)?;
        let entry = registry
            .commands
            .remove(id)
            .with_context(|| format!("启动命令列表没有 ID {id}"))?;
        ensure!(
            entry.id.is_empty() || entry.id == id,
            "启动命令记录 ID 不一致"
        );
        Ok(Some(entry))
    } else {
        if queue.launch_command.is_none()
            && queue
                .launch_command_id
                .as_deref()
                .is_some_and(|v| !v.is_empty())
        {
            return Err(anyhow::anyhow!(
                "队列只保存了启动命令 ID。请选择原启动命令列表，或明确不导入启动命令。"
            ));
        }
        if let (Some(entry), Some(id)) = (&queue.launch_command, queue.launch_command_id.as_deref())
        {
            ensure!(
                id.is_empty() || entry.id.is_empty() || entry.id == id,
                "队列启动命令 ID 不一致，请手动核对"
            );
        }
        Ok(queue.launch_command.take())
    }
}

fn startup_view(args: &Options, old: Result<Option<OldStartup>>) -> (LaunchView, Option<Approved>) {
    let mut launch = match old {
        Ok(Some(value)) => value.view(None),
        Ok(None) => LaunchView::new("none", "未配置启动程序"),
        Err(error) => LaunchView::new("unsupported", format!("{error:#}")),
    };
    if args.skip_launch {
        launch.state = "skipped";
        launch.reason = "按你的选择不导入启动程序，执行前需要目标窗口已就绪。".to_owned();
        return (launch, None);
    }
    if let Some(path) = &args.launch_exe {
        launch.suggested_exe = Some(path.clone());
        launch.suggested_args = args.launch_arg.clone();
        if let Some(d) = args.launch_delay {
            launch.delay_after_launch = d;
        }
        if let Err(error) = legacy_launch::path_args_valid(path, &args.launch_arg)
            .and_then(|_| legacy_launch::delay_valid(launch.delay_after_launch))
        {
            launch.state = "unsupported";
            launch.reason = format!("{error:#}");
            // Invalid numerical proposals serialize cleanly for UI.
            if !launch.delay_after_launch.is_finite() {
                launch.delay_after_launch = 0.;
            }
            return (launch, None);
        }
        if !path.is_file() {
            launch.state = "stale";
            launch.reason = "选中的启动程序不存在，请重新选择。".to_owned();
            return (launch, None);
        }
        if !args.approve_launch {
            launch.state = "needs_approval";
            launch.reason = "请核对选定程序与每一项参数，并明确批准这次配置。".to_owned();
            return (launch, None);
        }
        match Approved::create(
            path.clone(),
            args.launch_arg.clone(),
            args.launch_cwd.clone(),
            launch.delay_after_launch,
        ) {
            Ok(approved) => {
                launch.state = "approved";
                launch.reason =
                    "已核对直接程序和参数，只会由配置的 Windows 隔离执行器启动。".to_owned();
                return (launch, Some(approved));
            }
            Err(error) => {
                launch.state = "stale";
                launch.reason = format!("{error:#}");
            }
        }
    }
    (launch, None)
}

pub fn list_commands(file: &Path) -> Result<Value> {
    let registry: Registry = legacy::read_bytes(&legacy::bytes(file)?, file)?;
    let commands: Vec<_> = registry
        .commands
        .iter()
        .map(|(id, c)| c.view(Some(id)))
        .collect();
    Ok(json!({"commands": commands, "errors": []}))
}

pub fn run(config_path: &Path, args: Options) -> Result<Preview> {
    let cfg_path = config_path
        .canonicalize()
        .context("找不到现有 Rust 任务配置")?;
    let cfg_dir = cfg_path.parent().context("配置没有父目录")?;
    let lock = if args.apply {
        let cfg_name = cfg_path
            .file_name()
            .context("配置缺少文件名")?
            .to_string_lossy();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(cfg_dir.join(format!(".{cfg_name}.legacy-import.lock")))?;
        FileExt::try_lock_exclusive(&file).context("另一导入正在保存，请刷新当前预览")?;
        Some(file)
    } else {
        None
    };
    let config_bytes = legacy::bytes(&cfg_path)?;
    let config = Config::from_bytes(&cfg_path, &config_bytes)?;
    let source = args
        .source
        .canonicalize()
        .context("找不到要导入的旧脚本或队列")?;
    ensure!(source != cfg_path, "不能把当前配置当作旧脚本导入");
    let source_bytes = legacy::bytes(&source)?;
    let is_queue = source
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        && source
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".scripts.json"));
    if source
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().contains(".scripts.json."))
    {
        anyhow::bail!("这是历史队列备份，不能代替目前启用的 .scripts.json；请选择当前队列")
    }
    ensure!(
        is_queue || valid_script_file(&source),
        "只支持 .rpa.json 或 .scripts.json"
    );
    let mut queue = if is_queue {
        legacy::read_bytes(&source_bytes, &source)?
    } else {
        Queue {
            speed: 1.,
            repeat: 1,
            scripts: vec![QueueEntry {
                path: source.to_string_lossy().into_owned(),
                name: source_label(&source),
                enabled: true,
                repeat_count: 1,
                delay_before: 0.,
            }],
            ..Queue::default()
        }
    };
    ensure!(queue.scripts.len() <= 1000, "队列超过 1000 个脚本");
    let draft = if let Some(path) = &args.draft {
        legacy::read_bytes(&legacy::bytes(path)?, path)?
    } else {
        Draft::default()
    };
    let registry_bytes = args
        .legacy_command_file
        .as_deref()
        .map(legacy::bytes)
        .transpose()?;
    let (launch, mut approved) = startup_view(
        &args,
        select_old(&args, &mut queue, registry_bytes.as_deref()),
    );
    let job_id = args.id.clone().unwrap_or_else(|| guessed_id(&source));
    let name = args.name.clone().unwrap_or_else(|| source_label(&source));
    let mut result = Preview {
        revision: String::new(),
        ready: false,
        applied: false,
        source: source.clone(),
        source_kind: if is_queue { "queue" } else { "script" },
        job_id,
        name,
        target_title: args.title.clone().or_else(|| {
            queue
                .window
                .and_then(|w| w.title)
                .filter(|t| !t.trim().is_empty())
        }),
        location: args.location,
        speed: draft.speed.unwrap_or(queue.speed),
        repeat: draft.repeat.unwrap_or(queue.repeat),
        infinite: draft.infinite.unwrap_or(queue.infinite),
        recorded_client_size: queue.window_client_size,
        keep_offscreen: queue.keep_offscreen,
        daily: None,
        entries: Vec::new(),
        launch,
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    if queue.hide_taskbar {
        result
            .warnings
            .push("旧队列要求隐藏任务栏。不会改动任何桌面或系统任务栏。".to_owned());
    }
    if queue.offscreen == Some(false) {
        result
            .warnings
            .push("旧队列未开启离屏。新版仍只在指定的隔离环境运行，不会回退到主桌面。".to_owned());
    }
    if result.infinite {
        result
            .errors
            .push("原队列要求无限循环。请明确把副本改成有限次数后再导入。".to_owned());
    }
    if result.job_id.is_empty()
        || result.job_id.len() > 96
        || !result
            .job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        result
            .errors
            .push("任务 ID 只能含英文字母、数字、连字符或下划线。".to_owned());
    } else if config.jobs.iter().any(|j| j.id == result.job_id) {
        result
            .errors
            .push("任务 ID 已存在；不会覆盖，换一个新 ID 再保存。".to_owned());
    }
    if result.name.trim().is_empty() || result.name.chars().count() > 200 {
        result
            .errors
            .push("请输入 1 到 200 字的任务名称。".to_owned());
    }
    if args.location == Location::ChildSession {
        if config.child_session.is_none() {
            result
                .errors
                .push("配置未设置 Windows 子会话控制器。".to_owned());
        }
        if args.isolated_vm {
            result
                .errors
                .push("--isolated-vm 只适用于明确选择的 host 独立 Windows VM。".to_owned());
        }
    } else if !args.isolated_vm {
        result.errors.push(
            "不允许在主桌面执行旧脚本。请选择子会话，或明确指定已隔离的 Windows VM。".to_owned(),
        );
    }
    if queue.keep_offscreen == Some(true) {
        result
            .warnings
            .push("保留隔离执行，不恢复旧位置、不隐藏任务栏，也不会移动主桌面窗口。".into());
    }
    let source_parent = source.parent().unwrap_or(cfg_dir);
    let edition_has_safe_entry = if is_queue {
        queue
            .scripts
            .iter()
            .filter(|e| e.enabled)
            .filter_map(|e| legacy::resolve_script(source_parent, &e.path))
            .any(|f| Plan::daily_hint(&f).ok().flatten().is_some())
    } else {
        Plan::daily_hint(&source).ok().flatten().is_some()
    };
    result.entries = list_entries(
        &source,
        queue.scripts,
        draft.entries,
        is_queue,
        &mut result.errors,
    );
    for e in &result.entries {
        if e.enabled && e.resolved_path.is_none() {
            result.errors.push(format!(
                "第 {} 项「{}」找不到脚本；请选择本地 .rpa.json 路径。",
                e.index + 1,
                e.name
            ));
        }
    }
    let daily = result
        .entries
        .iter()
        .filter(|e| e.enabled)
        .filter_map(|e| e.resolved_path.as_deref())
        .find_map(|p| Plan::daily_hint(p).ok().flatten());
    if edition_has_safe_entry && daily.is_none() {
        result.errors.push(
            "新版安全日常入口不能被旧固定坐标项目替换。保留原安全入口并单独安排其他受支持任务。"
                .into(),
        );
    }
    let daily_references = daily.map(|params|{
        let references = args.daily_references.as_ref().map(|p|cfg_dir.join(p)).unwrap_or_else(||cfg_dir.join("references"));
        let references=references.canonicalize().unwrap_or(references);
        result.daily=Some(DailyPreview {dry_run:params.dry_run,max_duration:params.max_duration,
            references:references.clone(),
            missing_references:daily::reference_names().into_iter().filter(|n|!references.join(n).is_file()).collect(),
            covered:&daily::COVERED,skipped:&daily::SKIPPED});
        result.warnings.push("安全日常仅支持有画面凭据的元宝树流程；其他活动跳过。需要本地原始参考截图，不会调用 AI、执行购买或消耗道具。".into());
        if params.dry_run {
            approved=None;
            result.launch=LaunchView::new("skipped","此安全日常是 dry_run：不启动程序，也不发送输入。");
        }
        references
    });
    if !matches!(result.launch.state, "none" | "approved" | "skipped") {
        result.errors.push(result.launch.reason.clone());
    }
    if result.recorded_client_size.is_some() && daily.is_none() {
        result.warnings.push(
            "导入的固定坐标会检查旧版记录的客户区大小；不同尺寸时停止。请在独立会话内手动调整。"
                .into(),
        );
    }
    let mut imported = Imported {
        schema: IMPORT_SCHEMA,
        speed: result.speed,
        repeat: result.repeat,
        fingerprint: String::new(),
        isolated_host: args.isolated_vm,
        startup: approved,
        recorded_client_size: result.recorded_client_size,
        daily_references,
        entries: result
            .entries
            .iter()
            .map(|e| ImportedEntry {
                path: e.resolved_path.clone().unwrap_or_else(|| e.path.clone()),
                enabled: e.enabled,
                repeat: e.repeat,
                delay_before: e.delay_before,
            })
            .collect(),
    };
    let plan_available = result
        .entries
        .iter()
        .all(|e| !e.enabled || e.resolved_path.is_some());
    if plan_available {
        match Plan::imported(&imported) {
            Ok(plan) => {
                imported.fingerprint = plan.fingerprint()?;
                let titles = plan.titles();
                if result.target_title.is_none() && titles.len() == 1 {
                    result.target_title = titles.iter().next().map(|s| (*s).to_owned());
                }
                if titles.len() > 1 {
                    result.errors.push("旧脚本包含多个不同窗口目标。为避免投递到错误应用，请拆分为各自单窗口的任务。".to_owned());
                } else if result
                    .target_title
                    .as_deref()
                    .is_some_and(|s| !titles.is_empty() && !titles.contains(s))
                {
                    result
                        .warnings
                        .push("使用你确认的精确标题重新绑定旧脚本窗口。".to_owned());
                }
            }
            Err(error) => result.errors.push(format!("{error:#}")),
        }
    }
    if result.target_title.is_none() {
        // Metadata from valid present scripts can propose the old exact title even while
        // a missing template prevents verification; readiness still remains blocked.
        let titles: BTreeSet<_> = result
            .entries
            .iter()
            .filter(|e| e.enabled)
            .filter_map(|e| e.resolved_path.as_deref())
            .filter_map(|p| legacy::suggest_title(p).ok().flatten())
            .collect();
        if titles.len() == 1 {
            result.target_title = titles.into_iter().next();
        }
    }
    if result.target_title.as_deref().is_none_or(|v| {
        v.trim().is_empty() || v.chars().any(char::is_control) || v.encode_utf16().count() > 1023
    }) {
        result
            .errors
            .push("请输入目标在 Windows 隔离会话中显示的完整窗口标题。".to_owned());
    }

    let timeout = daily.map_or(1800, |params| params.max_duration.saturating_add(2));
    if let (Some(params), Some(startup)) = (daily, &imported.startup) {
        if startup.delay_after_launch + 1. >= params.max_duration as f64 {
            result.errors.push(
                "旧启动后延时超过安全日常总时限；请明确缩短启动延时或先手动打开目标。".into(),
            );
        }
    }
    let candidate = json!({
        "id":result.job_id,"name":result.name,"location":result.location,
        "schedule":null,"timeout_seconds":timeout,
        "action":{"kind":"legacy","script":source,"target":{"backend":"win32","title":result.target_title},"imported":imported},
    });
    let mut hash = Sha256::new();
    hash.update(b"simpleRPA.legacy-import.v1\0");
    hash.update(Sha256::digest(&config_bytes));
    hash.update(Sha256::digest(&source_bytes));
    hash.update(Sha256::digest(serde_json::to_vec(&candidate)?));
    hash.update(Sha256::digest(serde_json::to_vec(&result.entries)?));
    if let Some(data) = &registry_bytes {
        hash.update(Sha256::digest(data));
    }
    result.revision = format!("{:x}", hash.finalize());
    if args.apply && args.expected_revision.as_deref() != Some(result.revision.as_str()) {
        result
            .errors
            .push("配置、输入资源或提案已变更；请重新验证后再保存。".to_owned());
    }
    result.ready = result.errors.is_empty();
    if args.apply && result.ready {
        if retired_id_exists(&config.database, &result.job_id)? {
            result.ready = false;
            result.errors.push(
                "任务 ID 已有历史排队、定时或位置记录。请换一个新 ID，以免继承旧任务。".to_owned(),
            );
            return Ok(result);
        }
        if legacy::bytes(&cfg_path)? != config_bytes {
            result.ready = false;
            result
                .errors
                .push("配置已被其他程序修改；请重新验证后保存。".to_owned());
            return Ok(result);
        }
        let mut raw: Value = legacy::read_bytes(&config_bytes, &cfg_path)?;
        let object = raw.as_object_mut().context("任务配置必须是 JSON 对象")?;
        let jobs = object
            .entry("jobs")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .context("jobs 不是列表")?;
        jobs.push(candidate);
        let mut bytes = serde_json::to_vec_pretty(&raw)?;
        bytes.push(b'\n');
        Config::from_bytes(&cfg_path, &bytes)?;
        let mut tmp = tempfile::NamedTempFile::new_in(cfg_dir)?;
        tmp.as_file()
            .set_permissions(fs::metadata(&cfg_path)?.permissions())?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        if legacy::bytes(&cfg_path)? != config_bytes {
            result.ready = false;
            result
                .errors
                .push("配置已被其他程序修改；请重新验证后保存。".to_owned());
            return Ok(result);
        }
        tmp.persist(&cfg_path).context("保存失败，未替换现有配置")?;
        #[cfg(unix)]
        if let Err(error) = fs::File::open(cfg_dir).and_then(|p| p.sync_all()) {
            result
                .warnings
                .push(format!("配置已保存；系统不能同步目录：{error}"));
        }
        result.applied = true;
    }
    drop(lock);
    Ok(result)
}

fn retired_id_exists(database: &Path, id: &str) -> Result<bool> {
    use rusqlite::{Connection, OpenFlags};
    if !database.is_file() {
        return Ok(false);
    }
    let db = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    for table in ["runs", "schedules", "job_locations"] {
        let table_exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |row| row.get(0),
        )?;
        if table_exists
            && db.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE job=?1)"),
                [id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
