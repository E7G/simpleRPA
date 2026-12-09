"""Read-only regression for the original screenshots. No external Python dependencies."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import tempfile


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--engine", type=Path, required=True)
    cli.add_argument("--references", type=Path, required=True)
    cli.add_argument("--profile", type=Path, default=Path(__file__).resolve().parents[1] / "config/sanguosha-visual.json")
    cli.add_argument("--workers", type=int, choices=range(1, 9), default=2)
    args = cli.parse_args()
    root = args.references.resolve(strict=True)
    engine = args.engine.resolve(strict=True)
    profile_path = args.profile.resolve(strict=True)
    profile = json.loads(profile_path.read_text(encoding="utf-8"))
    markers, tasks = profile["markers"], profile["tasks"]
    frames = sorted(path for path in root.iterdir() if path.is_file() and path.suffix.lower() == ".webp")
    missing = sorted({m["file"] for m in markers.values()} - {p.name for p in frames})
    if missing or not frames:
        cli.error("Missing original WebP references: " + ", ".join(missing))
    # State confirmations observed in the supplied set. Other tasks have no result evidence.
    after = {
        "home-open-daily": ["daily_rewards"], "daily-open-tree": ["tree_graphic", "watering_state"],
        "tree-harvest": ["watering_state"], "daily-open-sign": ["sign_banner"],
        "daily-open-fortune": ["fortune_title"],
    }
    all_pairs = [(task, frame) for task in tasks for frame in frames]
    with tempfile.TemporaryDirectory() as tmp:
        config = Path(tmp) / "offline.json"
        jobs = [{"id": t["id"], "name": t["id"], "action": {
            "kind": "visual", "profile": str(profile_path), "references": str(root), "task": t["id"],
            "target": {"backend": "win32", "title": "unused offline target"},
        }} for t in tasks]
        config.write_text(json.dumps({"database":"unused.sqlite", "jobs":jobs}), encoding="utf-8")

        def check(pair):
            task, frame = pair
            run = subprocess.run([str(engine), "--config", str(config), "preview", task["id"], str(frame)],
                                 capture_output=True, encoding="utf-8", timeout=45, check=False)
            if run.returncode:
                return f"{task['id']} / {frame.name}: {run.stderr.strip()}"
            observed = json.loads(run.stdout)
            marker = markers[task["click"]]
            should_click = frame.name == marker["file"]
            if (observed["button"] is not None) != should_click:
                return f"{task['id']} / {frame.name}: unexpected click state {observed}"
            if should_click:
                x, y, w, h = marker["crop"]
                a, b = observed["button"]
                if not (x <= a < x + w and y <= b < y + h):
                    return f"{task['id']} / {frame.name}: candidate outside expected button"
            expect_confirmed = frame.name in {markers[k]["file"] for k in after.get(task["id"], [])}
            if observed["confirmed"] != expect_confirmed:
                return f"{task['id']} / {frame.name}: unexpected completion {observed}"

        with ThreadPoolExecutor(args.workers) as pool:
            errors = [r for r in pool.map(check, all_pairs) if r is not None]
        if (Path(tmp) / "unused.sqlite").exists():
            errors.append("preview unexpectedly created a database")
    print(json.dumps({"tasks": len(tasks), "frames": len(frames), "pairs": len(all_pairs),
                      "errors": errors, "input_sent": False}, ensure_ascii=False))
    return 1 if errors else 0

if __name__ == "__main__":
    raise SystemExit(main())
