//! Synthetic visual frames only: the private game screenshots are not test fixtures.
use anyhow::{ensure, Result};
use image::{GrayImage, ImageFormat, Luma};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const PROFILE: &[u8] = include_bytes!("../../config/sanguosha-visual.json");
const HOME: usize = 0;
const DAILY: usize = 1;
const TREE: usize = 2;
const WATER: usize = 3;
const OTHER: usize = 4;
const MARKS: [&[&str]; 5] = [
    &["home_daily", "home_tabs"],
    &["daily_tab", "daily_rewards", "tree_entry"],
    &["tree_tab", "tree_graphic", "harvest"],
    &["tree_tab", "tree_graphic", "watering_state"],
    &[],
];

fn json_write(path: &Path, value: &Value) -> Result<()> {
    fs::write(path, serde_json::to_vec(value)?)?;
    Ok(())
}

fn pattern(img: &mut GrayImage, coords: &Value, seed: usize) {
    let c = coords.as_array().unwrap();
    let [x, y, w, h]: [u32; 4] = c
        .iter()
        .map(|n| n.as_u64().unwrap() as u32)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let mut state = seed as u32 + 253;
    for q in y..y + h {
        for p in x..x + w {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            img.put_pixel(p, q, Luma([((state >> 16) & 255) as u8]));
        }
    }
}

struct Example {
    dir: TempDir,
    cfg: PathBuf,
    queue: PathBuf,
    macro_entry: PathBuf,
}
impl Example {
    fn new(dry: bool, max_duration: u64) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let cfg = dir.path().join("local.json");
        let queue = dir.path().join("daily.scripts.json");
        let macro_entry = dir.path().join("safe.rpa.json");
        json_write(
            &cfg,
            &json!({"database":"test.sqlite","child_session":{"helper":"helper-fixture.exe","width":1280,"height":800},"jobs":[]}),
        )?;
        json_write(
            &macro_entry,
            &json!({"version":"2.1","actions":[{"action_type":"daily_rewards_auto","params":{"dry_run":dry,"max_duration":max_duration},
            "background_mode":true,"delay_before":0,"delay_after":0,"repeat_count":1}]}),
        )?;
        json_write(
            &dir.path().join("ignored.rpa.json"),
            &json!({"actions":[
                {"action_type":"ai_visual_task","params":{"instruction":"never execute a serialized instruction"}}
            ]}),
        )?;
        json_write(
            &dir.path().join("coordinate.rpa.json"),
            &json!({"actions":[{"action_type":"mouse_click_relative","params":{"x":220,"y":315}}]}),
        )?;
        json_write(
            &queue,
            &json!({"scripts":[
            {"path":"Q:\\foreign\\safe.rpa.json","name":"bounded task","enabled":true},
            {"path":"Q:\\foreign\\ignored.rpa.json","name":"historical only","enabled":false},
            {"path":"Q:\\foreign\\coordinate.rpa.json","name":"unverified coordinate instruction","enabled":false},
        ],"window":{"title":"Synthetic isolated target","hwnd":1234},"window_client_size":{"width":573,"height":1072},
            "keep_offscreen":true,"offscreen":true,"speed":1,"repeat":1}),
        )?;
        Ok(Self {
            dir,
            cfg,
            queue,
            macro_entry,
        })
    }
    fn frames(&self) -> Result<[PathBuf; 5]> {
        let root = self.dir.path().join("references");
        fs::create_dir_all(&root)?;
        let profile: Value = serde_json::from_slice(PROFILE)?;
        let mut seeds: BTreeMap<&str, usize> = BTreeMap::new();
        let mut next = 1;
        for set in MARKS {
            for marker in set {
                seeds.entry(marker).or_insert(next);
                next += 1;
            }
        }
        let names = [
            "home_daily",
            "daily_rewards",
            "harvest",
            "watering_state",
            "",
        ];
        let mut paths = Vec::new();
        for (idx, set) in MARKS.iter().enumerate() {
            let mut frame = GrayImage::from_pixel(450, 855, Luma([30]));
            for m in *set {
                pattern(&mut frame, &profile["markers"][m]["crop"], seeds[m]);
            }
            let path = if names[idx].is_empty() {
                self.dir.path().join("unknown.png")
            } else {
                root.join(profile["markers"][names[idx]]["file"].as_str().unwrap())
            };
            frame.save_with_format(&path, ImageFormat::Png)?;
            paths.push(path);
        }
        Ok(paths.try_into().unwrap())
    }
    fn run(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_simplerpa"));
        c.arg("--config").arg(&self.cfg);
        c
    }
    fn import(&self, path: &Path, args: &[&str]) -> Result<Value> {
        verified(
            self.run()
                .arg("import-legacy")
                .arg(path)
                .args(args)
                .output()?,
        )
    }
    fn rehearse(&self, paths: &[&Path]) -> Result<Value> {
        let mut c = self.run();
        c.args(["rehearse", "legacy-daily"]);
        for p in paths {
            c.arg("--frames").arg(p);
        }
        verified(c.output()?)
    }
}
fn verified(out: Output) -> Result<Value> {
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

#[test]
fn current_queue_defaults_to_only_the_bounded_macro_and_real_cli_rehearsal_is_no_input(
) -> Result<()> {
    let f = Example::new(false, 360)?;
    let before = fs::read(&f.cfg)?;
    let blocked = f.import(&f.queue, &[])?;
    assert_eq!(blocked["ready"], false);
    assert!(
        blocked["errors"].to_string().contains("--daily-references"),
        "{blocked}"
    );
    assert_eq!(blocked["daily"]["max_duration"], 360);
    assert_eq!(
        blocked["daily"]["missing_references"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let frames = f.frames()?;
    let p = f.import(&f.queue, &[])?;
    assert_eq!(p["ready"], true, "{p}");
    assert_eq!(
        p["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["enabled"] == true)
            .count(),
        1
    );
    assert_eq!(
        p["recorded_client_size"],
        json!({"width":573,"height":1072})
    );
    assert_eq!(p["keep_offscreen"], true);
    assert_eq!(p["daily"]["covered"].as_array().unwrap().len(), 3);
    assert!(!p["daily"]["skipped"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(&f.cfg)?, before);
    assert!(!f.dir.path().join("test.sqlite").exists());
    let rev = p["revision"].as_str().unwrap();
    assert_eq!(
        f.import(&f.queue, &["--apply", "--expected-revision", rev])?["applied"],
        true
    );
    let b: Value = serde_json::from_slice(&fs::read(&f.cfg)?)?;
    assert_eq!(b["jobs"][0]["schedule"], Value::Null);
    assert_eq!(b["jobs"][0]["timeout_seconds"], 362);
    let verify = f.run().args(["verify", "legacy-daily"]).output()?;
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let x = f.rehearse(&[
        &frames[HOME],
        &frames[HOME],
        &frames[DAILY],
        &frames[DAILY],
        &frames[DAILY],
        &frames[TREE],
        &frames[TREE],
        &frames[TREE],
        &frames[WATER],
        &frames[WATER],
    ])?;
    assert_eq!(x["input_sent"], false);
    assert_eq!(
        x["trace"]["daily"]["result"], "supported_part_confirmed",
        "{x}"
    );
    assert_eq!(x["trace"]["daily"]["verified_in_supplied_frames"], true);
    assert_eq!(
        x["trace"]["daily"]["proposed_clicks"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let unsupported = f.rehearse(&[&frames[OTHER], &frames[OTHER]])?;
    assert_eq!(unsupported["trace"]["daily"]["proposed_clicks"], json!([]));
    let waits = f.rehearse(&[&frames[TREE], &frames[TREE], &frames[TREE], &frames[TREE]])?;
    assert_eq!(waits["trace"]["daily"]["result"], "awaiting_result_frame");
    assert_eq!(
        waits["trace"]["daily"]["proposed_clicks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let already = f.rehearse(&[&frames[WATER], &frames[WATER]])?;
    assert_eq!(
        already["trace"]["daily"]["verified_in_supplied_frames"],
        true
    );
    assert_eq!(already["trace"]["daily"]["proposed_clicks"], json!([]));
    assert!(!f.dir.path().join("test.sqlite").exists());
    // Once source refs change, the validated import must be reviewed again, not replayed.
    let mut modified = image::load_from_memory(&fs::read(&frames[WATER])?)?.into_luma8();
    modified.put_pixel(0, 0, Luma([1]));
    modified.save_with_format(&frames[WATER], ImageFormat::Png)?;
    let stale = f.run().args(["verify", "legacy-daily"]).output()?;
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("已变更"));
    Ok(())
}

#[test]
fn safe_dry_run_cannot_spawn_old_command_and_canonical_guard_cannot_fallback() -> Result<()> {
    let f = Example::new(true, 30)?;
    f.frames()?;
    let mut q: Value = serde_json::from_slice(&fs::read(&f.queue)?)?;
    q["launch_command_id"] = json!("old");
    q["launch_command"] =
        json!({"id":"old","command":"unsupported shell from old file","delay_after_launch":10.1});
    json_write(&f.queue, &q)?;
    let p = f.import(&f.queue, &[])?;
    assert_eq!(p["ready"], true, "{p}");
    assert_eq!(p["daily"]["dry_run"], true);
    assert_eq!(p["launch"]["state"], "skipped");
    let draft = f.dir.path().join("draft.json");
    json_write(
        &draft,
        &json!({"entries":[{"index":0,"enabled":false},{"index":2,"enabled":true}]}),
    )?;
    let bad = f.import(
        &f.queue,
        &["--draft", draft.to_str().unwrap(), "--skip-launch"],
    )?;
    assert_eq!(bad["ready"], false);
    assert!(bad["errors"]
        .to_string()
        .contains("不能被旧固定坐标项目替换"));
    let unsafe_script = f.dir.path().join("ignored.rpa.json");
    let blocked = f.import(&unsafe_script, &["--title", "Synthetic isolated target"])?;
    assert_eq!(blocked["ready"], false);
    assert!(blocked["errors"].to_string().contains("开放式 AI 视觉指令"));
    let backup = f.dir.path().join("daily.scripts.json.old.bak");
    fs::copy(&f.queue, &backup)?;
    let old = f.run().arg("import-legacy").arg(backup).output()?;
    assert!(!old.status.success());
    assert!(String::from_utf8_lossy(&old.stderr).contains("历史队列备份"));
    let over = f.import(&f.macro_entry, &["--title", "Synthetic isolated target"])?;
    assert_eq!(over["ready"], true, "{over}");
    Ok(())
}
