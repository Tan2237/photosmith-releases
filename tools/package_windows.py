"""构建 Windows x64 发行包和对应源码。需要 Python 3.11+。"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ENGINE = ROOT / "engine"
TARGET = "x86_64-pc-windows-msvc"
UI = ["api.js", "app.js", "updates.js", "app.css", "index.html", "favicon.ico", "favicon.png"]
MODULES = """
apply config dedupe desktop device driver emit error event exit index layout lib
main meta phash place rename report scan server trash
""".split()
# 不递归收录工作目录，避免把照片、配置、令牌或本地测试数据带入源码包。
SOURCE_FILES = [
    "LICENSE", "COMMERCIAL.md", "CONTRIBUTING.md", "BUILD.md",
    "engine/Cargo.toml", "engine/Cargo.lock", "engine/build.rs",
    "engine/tests/cli.rs", "engine/examples/bench_exif.rs",
    "engine/assets/icon.ico", "engine/assets/icon-256.png",
    "examples/config.example.json", "tools/make_icons.py", "tools/package_windows.py",
    "tools/test_updates.js", "tools/licenses/webview2-rs.txt", "tools/licenses/WebView2Loader.txt",
    *[f"engine/src/{name}.rs" for name in MODULES],
    *[f"ui/{name}" for name in UI],
]


def notices(packages):
    lines = [
        "PhotoSmith Windows x64 · 第三方声明",
        "含构建和测试依赖。第三方组件各自的许可继续有效。",
        "下列源码地址与 engine/Cargo.lock 中锁定的版本对应。", "",
    ]
    texts = {}
    for pkg in sorted(packages, key=lambda p: (p["name"], p["version"])):
        name, version = pkg["name"], pkg["version"]
        if not pkg["source"] and name == "photosmith":
            continue
        if pkg["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise SystemExit(f"请先核对非 crates.io 依赖的许可和源码位置 {name}")
        tag = f"{name} {version}"
        lines.append(f"{tag}    {pkg['license']}")
        lines.append(f"https://static.crates.io/crates/{name}/{name}-{version}.crate")
        folder = Path(pkg["manifest_path"]).parent
        files = sorted(
            p for p in folder.iterdir() if p.is_file() and
            p.name.lower().startswith(("license", "licence", "notice", "unlicense", "copyright", "copying"))
        )
        # 这些版本的 crate 没有附仓库根目录的 MIT 文本。升级时重新核对 SDK 与绑定许可。
        if tag in {"webview2-com 0.39.1", "webview2-com-sys 0.39.1", "webview2-com-macros 0.8.1"}:
            files.append(ROOT / "tools/licenses/webview2-rs.txt")
        if not files:
            raise SystemExit(f"没有找到依赖的许可文件 {tag}")
        for path in files:
            texts.setdefault(path.read_text("utf-8").strip(), []).append(f"{tag} ({path.name})")
    for body, owners in texts.items():
        lines.extend(["", "=" * 72, *owners, "", body])
    lines.extend([
        "", "=" * 72, "Microsoft.Web.WebView2 1.0.3800.47 · WebView2Loader",
        "https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47/License", "",
        (ROOT / "tools/licenses/WebView2Loader.txt").read_text("utf-8").strip(), "",
    ])
    return "\n".join(lines)


def write_zip(path, files):
    with zipfile.ZipFile(path, "x", zipfile.ZIP_DEFLATED) as bundle:
        for name, source in files.items():
            bundle.write(source, name)
    with zipfile.ZipFile(path) as bundle:
        if set(bundle.namelist()) != set(files) or bundle.testzip() is not None:
            raise SystemExit(f"{path.name} 校验失败，现有发布目录未更新")


def main():
    if sys.platform != "win32":
        raise SystemExit("请在 Windows 上构建 Windows 发布包")
    version = tomllib.loads((ENGINE / "Cargo.toml").read_text("utf-8"))["package"]["version"]
    if not all(part.isascii() and part.isdigit() for part in version.split(".")) or version.count(".") != 2:
        raise SystemExit("发行版版本号应为三个以点分隔的数字")
    expected = {ROOT / name for name in SOURCE_FILES if name.endswith(".rs") and name.startswith("engine/src/")}
    if set((ENGINE / "src").rglob("*.rs")) != expected:
        raise SystemExit("Rust 模块发生变化，请先检查源码包清单")
    for name in SOURCE_FILES:
        path = ROOT / name
        if path.resolve() != path or not path.is_file():
            raise SystemExit(f"源码缺失或指向其他位置 {name}")
    host = subprocess.check_output(["rustc", "-vV"], text=True)
    if f"host: {TARGET}\n" not in host:
        raise SystemExit(f"请使用 {TARGET} 工具链")
    # Rust 的报错定位会将依赖的绝对路径写进 EXE，发布前去掉开发者的本机目录。
    env = os.environ.copy()
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    if flags is None:
        flags = "\x1f".join(env.get("RUSTFLAGS", "").split())
    cargo_home = Path(env.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    mappings = [
        f"--remap-path-prefix={Path.home()}=/build/home",
        f"--remap-path-prefix={cargo_home}=/build/cargo",
        f"--remap-path-prefix={ROOT}=/build/photosmith",
    ]
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(filter(None, [flags, *mappings]))
    subprocess.run(["cargo", "build", "--locked", "--release"], cwd=ENGINE, env=env, check=True)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET], cwd=ENGINE
    ))
    target = Path(metadata["target_directory"])
    dist = ROOT / "dist"
    for folder in (dist, dist / "ui"):
        if folder.resolve() != folder:
            raise SystemExit(f"发布目录指向其他位置，已停止打包 {folder}")
        folder.mkdir(exist_ok=True)
    archive = f"photosmith-{version}-win64.zip"
    # 同卷暂存、校验后逐文件替换，保留已有 ZIP、个人配置与预设。
    with tempfile.TemporaryDirectory(dir=dist) as tmp:
        stage = Path(tmp)
        (stage / "ui").mkdir()
        sources = {
            "photosmith.exe": target / "release" / "photosmith.exe",
            "config.example.json": ROOT / "examples/config.example.json",
            "LICENSE": ROOT / "LICENSE",
            "COMMERCIAL.md": ROOT / "COMMERCIAL.md",
            "ui/LICENSE.txt": ROOT / "LICENSE",
            **{f"ui/{name}": ROOT / "ui" / name for name in UI},
        }
        for name, source in sources.items():
            shutil.copy2(source, stage / name)
        notice = "THIRD-PARTY-NOTICES.txt"
        (stage / notice).write_text(notices(metadata["packages"]), encoding="utf-8", newline="\r\n")
        source_zip = "ui/source.zip"
        code = {name: ROOT / name for name in SOURCE_FILES}
        code[notice] = stage / notice
        write_zip(stage / source_zip, code)
        files = {name: stage / name for name in [*sources, notice, source_zip]}
        write_zip(stage / archive, files)
        for name in [*files, archive]:
            (stage / name).replace(dist / name)
        # 旧版许可只归档与仓库原件逐字节一致的副本，用户改过的文件留在原位。
        for name in ("LICENSE-MIT", "LICENSE-APACHE"):
            old = dist / name
            original = ROOT / "docs/legacy-licenses" / name
            legacy = dist / "legacy-licenses"
            if (old.resolve() == old and old.is_file() and original.is_file()
                    and old.read_bytes() == original.read_bytes()
                    and legacy.resolve() == legacy and not (legacy / name).exists()):
                legacy.mkdir(exist_ok=True)
                old.rename(legacy / name)
    print(f"已生成 {dist / archive}")


if __name__ == "__main__":
    main()
