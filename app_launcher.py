"""Select a local simpleRPA installation without running jobs or parsing their data."""

import os
import platform
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Mapping, Optional, Tuple


class LaunchError(Exception):
    pass


@dataclass(frozen=True)
class RewriteLaunch:
    console: Path
    engine: Path
    config: Path

    def start(self, environment: Mapping[str, str]) -> int:
        env = dict(environment)
        env.update(
            SIMPLERPA_ENGINE=str(self.engine),
            SIMPLERPA_CONFIG=str(self.config),
        )
        return subprocess.run(
            [str(self.console)],
            cwd=self.console.parent,
            env=env,
            shell=False,
        ).returncode

    def details(self) -> dict:
        return {
            "mode": "rewrite",
            "console": str(self.console),
            "engine": str(self.engine),
            "config": str(self.config),
            "started": False,
        }


def _override(environment: Mapping[str, str], name: str) -> Optional[Path]:
    value = environment.get(name)
    if value:
        return Path(value).expanduser().absolute()
    return None


def _first_file(paths: Iterable[Path]) -> Optional[Path]:
    return next((path for path in paths if path.is_file()), None)


def _entry(path: Optional[Path], label: str, hints: str, windows_exe=False) -> Path:
    if path is None or not path.is_file() or (windows_exe and path.suffix.lower() != ".exe"):
        where = f"：{path}" if path is not None else ""
        raise LaunchError(f"找不到可用的{label}{where}。{hints}")
    return path


def _console_candidates(source: Path, windows: bool) -> Iterable[Tuple[Path, bool]]:
    app = source / "rewrite" / "app" / "build"
    name = "simplerpa_console.exe" if windows else "simplerpa_console"
    yield source / name, True
    yield source / "rewrite" / "portable" / name, True
    arm = platform.machine().lower() in ("arm64", "aarch64")
    if windows:
        arch = "arm64" if arm else "x64"
        for mode in ("Release", "Debug"):
            yield app / "windows" / arch / "runner" / mode / name, False
    else:
        arch = "arm64" if arm else "x64"
        for mode in ("release", "debug"):
            yield app / "linux" / arch / mode / "bundle" / name, False


def locate_rewrite(
    source: Path, environment: Mapping[str, str], *, required: bool = False
) -> Optional[RewriteLaunch]:
    windows = os.name == "nt"
    console = _override(environment, "SIMPLERPA_CONSOLE")
    engine = _override(environment, "SIMPLERPA_ENGINE")
    config = _override(environment, "SIMPLERPA_CONFIG")
    bundled = False
    if console is None:
        for candidate, is_bundle in _console_candidates(source, windows):
            if candidate.is_file():
                console, bundled = candidate, is_bundle
                break
    if console is None and not (required or engine or config):
        # Installed only from the original Python sources: retain the editor.
        return None
    console = _entry(
        console,
        "新版界面",
        "请解压完整试用包到 rewrite/portable，或设置 SIMPLERPA_CONSOLE。",
        windows_exe=windows,
    )

    engine_name = "simplerpa.exe" if windows else "simplerpa"
    engine_paths = [console.parent / engine_name]
    config_paths = [console.parent / "config" / "local.json"]
    if not bundled:
        debug_build = "debug" in {part.lower() for part in console.parts}
        profiles = ("debug", "release") if debug_build else ("release", "debug")
        engine_paths.extend(source / "rewrite" / "engine" / "target" / p / engine_name for p in profiles)
        config_paths.append(source / "rewrite" / "config" / "local.json")
    engine = _entry(
        engine if engine is not None else _first_file(engine_paths),
        "Rust 执行器",
        "请保留完整的试用包，或设置 SIMPLERPA_ENGINE。",
        windows_exe=windows,
    )
    config = _entry(
        config if config is not None else _first_file(config_paths),
        "新版配置",
        "请保留 config/local.json，或设置 SIMPLERPA_CONFIG。",
    )
    return RewriteLaunch(console, engine, config)
