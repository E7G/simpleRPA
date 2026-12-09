//! Public synthetic pixels only. These pairs exercise the read-only CLI, not a real desktop.
use anyhow::Result;
use image::{GrayImage, Luma};
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn mark(frame: &mut GrayImage, x: u32, y: u32, seed: u32) {
    for j in 0..8 {
        for i in 0..8 {
            let v = (i * 67 + j * 83 + i * j * 17 + (i + seed) * (j + 2 * seed) * seed) % 251;
            frame.put_pixel(x + i, y + j, Luma([v as u8]));
        }
    }
}
fn preview(path: &Path, frame: &Path) -> Result<Value> {
    let out = Command::new(env!("CARGO_BIN_EXE_simplerpa"))
        .arg("--config")
        .arg(path)
        .args(["preview", "gate"])
        .arg(frame)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}
#[test]
fn page_and_price_gates_reject_adjacent_paid_controls_and_confirm_only_true_after() -> Result<()> {
    let d = tempfile::tempdir()?;
    let mut ready = GrayImage::new(60, 80);
    mark(&mut ready, 5, 12, 1);
    mark(&mut ready, 23, 12, 3);
    mark(&mut ready, 5, 34, 5);
    mark(&mut ready, 29, 34, 7);
    ready.save(d.path().join("ready.png"))?;
    let mut completed = GrayImage::new(60, 80);
    mark(&mut completed, 18, 48, 13);
    completed.save(d.path().join("done.png"))?;
    let m = |f: &str, x: u32, y: u32| json!({"file":f,"crop":[x,y,8,8],"search":[x-1,y-1,10,10],"confidence":0.99});
    fs::write(
        d.path().join("profile.json"),
        serde_json::to_vec(&json!({"reference_header":4,"markers":{
        "page":m("ready.png",5,12),"section":m("ready.png",23,12),"free":m("ready.png",5,34),"done":m("done.png",18,48)},
        "tasks":[{"id":"gate","page":["page","section"],"click":"free","after":["done"]}]}))?,
    )?;
    let config = d.path().join("config.json");
    fs::write(
        &config,
        serde_json::to_vec(
            &json!({"database":"unused.sqlite","jobs":[{"id":"gate","name":"gate","action":{
        "kind":"visual","profile":"profile.json","references":".","task":"gate","target":{"backend":"win32","title":"NO_WINDOW"}}}]}),
        )?,
    )?;
    let on = preview(&config, &d.path().join("ready.png"))?;
    assert_eq!(on, json!({"page":true,"button":[9,38],"confirmed":false}));
    let mut changed = ready.clone();
    mark(&mut changed, 5, 34, 7);
    mark(&mut changed, 29, 34, 5);
    changed.save(d.path().join("paid-now.png"))?;
    assert_eq!(
        preview(&config, &d.path().join("paid-now.png"))?,
        json!({"page":true,"button":null,"confirmed":false})
    );
    let mut other = ready.clone();
    mark(&mut other, 23, 12, 17);
    other.save(d.path().join("other.png"))?;
    assert_eq!(
        preview(&config, &d.path().join("other.png"))?,
        json!({"page":false,"button":null,"confirmed":false})
    );
    assert_eq!(
        preview(&config, &d.path().join("done.png"))?,
        json!({"page":false,"button":null,"confirmed":true})
    );
    image::imageops::crop_imm(&ready, 0, 4, 60, 76)
        .to_image()
        .save(d.path().join("client-only.png"))?;
    assert_eq!(
        preview(&config, &d.path().join("client-only.png"))?["button"],
        json!([9, 34])
    );
    assert!(!d.path().join("unused.sqlite").exists());
    Ok(())
}
