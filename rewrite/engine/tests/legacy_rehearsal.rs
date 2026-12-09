use anyhow::Result;
use base64::{engine::general_purpose::STANDARD, Engine};
use image::GrayImage;
use serde_json::{json, Value};
use std::{
    ffi::OsStr,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    config: PathBuf,
    script: PathBuf,
    frame: PathBuf,
}
fn write(path: &Path, data: &Value) -> Result<()> {
    fs::write(path, serde_json::to_vec(data)?)?;
    Ok(())
}
fn act(kind: &str, params: Value) -> Value {
    json!({"action_type":kind,"params":params})
}
impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join("jobs.json");
        let script = dir.path().join("local.rpa.json");
        let frame = dir.path().join("observed.png");
        let tpl = GrayImage::from_raw(2, 2, vec![13, 243, 55, 80]).unwrap();
        let mut pixels = GrayImage::new(7, 6);
        image::imageops::replace(&mut pixels, &tpl, 3, 2);
        pixels.save(&frame)?;
        let mut png = Cursor::new(Vec::new());
        tpl.write_to(&mut png, image::ImageFormat::Png)?;
        let name = "state-marker.png";
        let image = json!({"image_path":"C:\\export\\state-marker.png","confidence":0.999});
        let mut yes = act("action_group_ref", json!({"group_name":"next"}));
        yes["condition"] = json!("$state_marker");
        yes["repeat_count"] = json!(2);
        let mut pos = act(
            "mouse_click_relative",
            json!({"x":2,"y":4,"button":"right"}),
        );
        pos["condition"] = json!("$state_marker_x == 3");
        let mut negative = act("mouse_click_relative", json!({"x":100,"y":200}));
        negative["condition"] = json!("$state_marker == False");
        let mut wait = act("wait", json!({"seconds":30}));
        wait["delay_before"] = json!(2.0);
        let click = act("image_click", image.clone());
        write(
            &script,
            &json!({
                "actions":[act("image_check",image),yes,pos,negative,wait],
                "action_groups":{"next":{"actions":[negative]}},
                "local_action_groups":{"next":{"actions":[click]}},
                "embedded_images":{(name):STANDARD.encode(png.into_inner())}
            }),
        )?;
        write(
            &dir.path().join("run.scripts.json"),
            &json!({
                "scripts":[{"enabled":false,"path":"absent.rpa.json"},{"path":"Z:\\legacy\\local.rpa.json","delay_before":4}],
                "repeat":1,"speed":2,"offscreen":true,
                "launch_command":{"program":"MUST-NOT-RUN"}
            }),
        )?;
        write(
            &config,
            &json!({"database":"must-not-be-created.sqlite","jobs":[{
                "id":"test","name":"test","action":{"kind":"legacy","script":"run.scripts.json",
                "target":{"backend":"adb","adb":"MUST-NOT-RUN","serial":"dead-device"},
                "launch":{"program":"MUST-NOT-RUN"}}
            }]}),
        )?;
        Ok(Self {
            dir,
            config,
            script,
            frame,
        })
    }
    fn run(&self, command: &str, frames: &[&Path]) -> Result<Output> {
        let mut pro = Command::new(env!("CARGO_BIN_EXE_simplerpa"));
        pro.arg("--config")
            .arg(&self.config)
            .args([command, "test"]);
        for f in frames {
            pro.arg("--frames").arg(OsStr::new(f));
        }
        Ok(pro.output()?)
    }
}
#[test]
fn rehearses_actual_queue_semantics_without_an_input_device_or_database() -> Result<()> {
    let f = Fixture::new()?;
    let out = f.run("rehearse", &[&f.frame, &f.frame, &f.frame])?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let r: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(r["input_sent"], false);
    assert_eq!(r["trace"]["image_observations"], 3);
    assert_eq!(r["trace"]["skipped_conditions"], 1);
    assert_eq!(
        r["trace"]["clicks"],
        json!([
        {"x":4,"y":3,"button":"left"},{"x":4,"y":3,"button":"left"},{"x":2,"y":4,"button":"right"}])
    );
    let waited = r["trace"]["simulated_wait_seconds"].as_f64().unwrap();
    assert!((waited - 18.1).abs() < 1e-8); // scaled queue/action waits, plus legacy 100ms between repeats
    assert!(!f.dir.path().join("must-not-be-created.sqlite").exists());
    Ok(())
}
#[test]
fn negative_frame_skips_groups_and_missing_or_extra_frames_fail_closed() -> Result<()> {
    let f = Fixture::new()?;
    let blank = f.dir.path().join("negative.png");
    GrayImage::new(7, 6).save(&blank)?;
    let out = f.run("rehearse", &[&blank])?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let r: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(
        r["trace"]["clicks"],
        json!([{"x":100,"y":200,"button":"left"}])
    );
    assert_eq!(r["trace"]["skipped_conditions"], 2);
    for (frames, expected) in [
        (vec![], "缺少第 1 帧"),
        (vec![f.frame.as_path()], "缺少第 2 帧"),
        (vec![blank.as_path(), f.frame.as_path()], "多余"),
        (vec![f.frame.as_path(), blank.as_path()], "找不到模板"),
    ] {
        let out = f.run("rehearse", &frames)?;
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}
#[test]
fn missing_assets_expansion_limits_and_bad_conditions_reject_before_execution() -> Result<()> {
    let f = Fixture::new()?;
    for (script, msg) in [
        (
            json!({"actions":[act("image_wait_click",json!({"image_path":"missing.png","timeout":1}))]}),
            "missing.png",
        ),
        (
            json!({"actions":[{"action_type":"action_group_ref","params":{"group_name":"many"},"repeat_count":1000}],
            "action_groups":{"many":{"actions":[{"action_type":"wait","params":{"seconds":0},"repeat_count":1000}]}}}),
            "超过上限",
        ),
        (
            json!({"actions":[{"action_type":"wait","params":{"seconds":0},"condition":"unsupported expression"}]}),
            "条件表达式",
        ),
    ] {
        write(&f.script, &script)?;
        let out = f.run("rehearse", &[])?;
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(msg),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(!f.dir.path().join("must-not-be-created.sqlite").exists());
    Ok(())
}
