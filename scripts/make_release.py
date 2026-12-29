#!/usr/bin/env python3
"""GitHub のリリースに載せるファイルを release/ にそろえる。

前もって Windows で:
  scripts\\build-release.bat   → release\\Glaux.exe と release\\Glaux_<版>_x64-setup.exe
  godot\\build_windows.bat     → godot\\demo\\addons\\glaux\\bin\\glaux_godot.dll
Linux で(サンドボックスなど):
  cargo build -p glaux-godot --release → libglaux_godot.so(このスクリプトが strip して入れる)

Mac で(任意):
  cargo build -p glaux-godot --release → libglaux_godot.dylib(--dylib で渡す。Intel と Apple シリコンの両方で
  動かすなら、先に lipo -create で 1 つにまとめておく)

使い方: python3 scripts/make_release.py [libglaux_godot.so のパス] [--dylib libglaux_godot.dylib のパス]
strip コマンドが無い環境(Windows など)では、.so をそのまま(大きいまま)入れる。
できるもの(release/):
  Glaux-<版>-windows-x64.exe          単体の exe(Glaux.exe の名前を変えたもの)
  Glaux-<版>-windows-x64-setup.exe    インストーラー
  glaux-godot-addon-<アドオンの版>.zip   addons/glaux(Windows の .dll と、渡した Linux の .so・macOS の .dylib 入り)
"""
import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REL = ROOT / "release"
ADDON = ROOT / "godot/demo/addons/glaux"
# アドオンに入れるファイル(bin 以外。build_windows.bat と同じ)
ADDON_FILES = [
    "glaux.gdextension",
    "glaux_player.png",
    "plugin.cfg",
    "plugin.gd",
    "export_plugin.gd",
    "README.md",
    "AI_GUIDE.md",
    "PROMPT.md",
    "CHANGELOG.md",
]


def existing_file(arg: str) -> Path:
    p = Path(arg)
    if not p.is_file():
        raise argparse.ArgumentTypeError(f"{arg} がありません")
    return p


def parse_args() -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description="GitHub のリリースに載せるファイル(アプリの exe・インストーラー・Godot のアドオンの zip)を release/ にそろえる",
        epilog="前もって scripts\\build-release.bat と godot\\build_windows.bat を実行しておく(詳しくはこのファイルの先頭)",
    )
    ap.add_argument("so", nargs="?", type=existing_file, help="Linux 用の libglaux_godot.so(省略すると入れない)")
    ap.add_argument(
        "--dylib", type=existing_file, metavar="PATH", help="macOS 用の libglaux_godot.dylib(省略すると入れない)"
    )
    return ap.parse_args()


def add_stripped_so(z: zipfile.ZipFile, so: Path) -> None:
    """デバッグ用の記号を落とした .so を入れる。落とせなければ、注意を出してそのまま入れる(動作は同じ)"""
    with tempfile.TemporaryDirectory() as tmp:
        stripped = Path(tmp) / "libglaux_godot.so"
        shutil.copy(so, stripped)
        strip = shutil.which("strip")
        if strip is None:
            print("注意: strip コマンドが無いので、libglaux_godot.so をそのまま入れます(大きくなります)")
        else:
            r = subprocess.run([strip, str(stripped)], capture_output=True, text=True, errors="replace")
            if r.returncode != 0:
                print(f"注意: strip できないので、libglaux_godot.so をそのまま入れます: {r.stderr.strip()}")
                shutil.copy(so, stripped)
        z.write(stripped, "addons/glaux/bin/libglaux_godot.so")


def main() -> None:
    args = parse_args()
    app_ver = json.loads((ROOT / "app/src-tauri/tauri.conf.json").read_text(encoding="utf-8"))["version"]
    addon_ver = re.search(r'version="([^"]+)"', (ADDON / "plugin.cfg").read_text(encoding="utf-8")).group(1)

    # アプリ
    exe = REL / "Glaux.exe"
    setup = REL / f"Glaux_{app_ver}_x64-setup.exe"
    for f in (exe, setup):
        if not f.exists():
            sys.exit(f"{f} がありません(Windows で scripts\\build-release.bat を実行してください)")
    shutil.copy(exe, REL / f"Glaux-{app_ver}-windows-x64.exe")
    shutil.copy(setup, REL / f"Glaux-{app_ver}-windows-x64-setup.exe")

    # Godot のアドオン
    dll = ADDON / "bin/glaux_godot.dll"
    if not dll.exists():
        sys.exit(f"{dll} がありません(Windows で godot\\build_windows.bat を実行してください)")
    zpath = REL / f"glaux-godot-addon-{addon_ver}.zip"
    with zipfile.ZipFile(zpath, "w", zipfile.ZIP_DEFLATED) as z:
        for name in ADDON_FILES:
            z.write(ADDON / name, f"addons/glaux/{name}")
        z.write(dll, "addons/glaux/bin/glaux_godot.dll")
        if args.so:
            add_stripped_so(z, args.so)
        else:
            print("注意: libglaux_godot.so を渡していないので、Linux 用は入りません")
        # macOS の実行ファイルは署名を含むので strip しない(壊れると読み込めない)
        if args.dylib:
            z.write(args.dylib, "addons/glaux/bin/libglaux_godot.dylib")

    for f in sorted(REL.glob(f"*{app_ver}-windows*")) + [zpath]:
        print(f"{f.name}  {f.stat().st_size / 1e6:.1f} MB")


if __name__ == "__main__":
    main()
