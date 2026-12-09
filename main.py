#!/usr/bin/env python3
# -*- coding: utf-8 -*-

"""Compatibility entry point for the packaged console and original editor."""

import argparse
import faulthandler
import json
import os
from pathlib import Path
import sys
import traceback

from app_launcher import LaunchError, locate_rewrite


def run_legacy_editor(source, qt_args):
    # PyQt/PyWin32 remain optional when the native console is selected.
    if not getattr(sys, "frozen", False) and not (source / "gui" / "app.py").is_file():
        raise LaunchError("当前试用包不含旧版编辑器；录制或编辑请使用源码版的 --legacy。")
    log_file = source / "crash.log"
    with log_file.open("w", encoding="utf-8") as log:
        faulthandler.enable(file=log)
        prior_hook, prior_argv = sys.excepthook, sys.argv
        sys.argv = [prior_argv[0], *qt_args]

        def log_exception(typ, error, frames):
            traceback.print_exception(typ, error, frames, file=log)
            log.flush()
            prior_hook(typ, error, frames)

        sys.excepthook = log_exception
        try:
            from gui.app import run_app

            run_app()
            return 0
        except Exception:
            traceback.print_exc(file=log)
            raise
        finally:
            sys.excepthook, sys.argv = prior_hook, prior_argv
            faulthandler.disable()


def main(argv=None):
    parser = argparse.ArgumentParser(description="启动 simpleRPA；新版构建可用时优先打开新版。")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--legacy", action="store_true", help="打开原 Python 录制/编辑器")
    mode.add_argument("--rewrite", action="store_true", help="要求使用新版 Rust + Flutter")
    parser.add_argument("--check-launch", action="store_true", help="只检查启动路径，不启动程序")
    args, qt_args = parser.parse_known_args(argv)
    source = Path(__file__).resolve().parent
    legacy = args.legacy or (getattr(sys, "frozen", False) and not args.rewrite)
    try:
        rewrite = None if legacy else locate_rewrite(source, os.environ, required=args.rewrite)
        if rewrite is not None:
            if qt_args and qt_args != ["--"]:
                parser.error("新版不接受旧 Qt 参数；如需这些参数，请使用 --legacy。")
            if args.check_launch:
                print(json.dumps(rewrite.details(), ensure_ascii=True))
                return 0
            return rewrite.start(os.environ)
        if args.check_launch:
            editor_present = getattr(sys, "frozen", False) or (source / "gui" / "app.py").is_file()
            if not editor_present:
                raise LaunchError("找不到新版及旧版编辑器，请使用完整的试用包或源码。")
            print(json.dumps({"mode": "legacy", "started": False}))
            return 0
        return run_legacy_editor(source, qt_args)
    except (LaunchError, OSError) as error:
        print(f"simpleRPA：{error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
