# 从源码构建 PhotoSmith

在 Windows x64 上解压源码包。安装 Rust 稳定版（MSVC 工具链）、Visual Studio C++ 生成工具、Windows SDK 和 Python 3.11 或更高版本。运行桌面版需要 WebView2 Runtime。发布脚本会重映射本机用户目录、Cargo 缓存和项目路径，避免在 EXE 中公开开发者目录。第一次构建时 Cargo 会下载 `engine/Cargo.lock` 锁定的依赖。

在源码根目录打开 PowerShell，运行以下命令。

```powershell
cargo test --locked --manifest-path engine/Cargo.toml
python -X utf8 tools/package_windows.py
```

构建结果在 `dist/`。将 `photosmith.exe` 和 `ui/` 保持在同一目录，双击 EXE 即可启动。首次运行会生成本机配置。使用自己的测试目录，先预览计划再执行。运行更新检查测试可使用 Node.js 22 或更高版本执行 `node --test tools/test_updates.js`。

`engine/src/` 与 `ui/` 分别是 Rust 引擎和原生前端，图标可用 `python tools/make_icons.py` 重建。打包脚本只收录清单中的源文件。添加新模块或资源时请同步更新清单。

## 许可与依赖

Copyright © 2026 TanYu。PhotoSmith 社区版采用 [AGPL-3.0-only](LICENSE)，按现状提供，不附带担保。修改、分发及提供网络服务时请遵守协议原文。其他授权见 [COMMERCIAL.md](COMMERCIAL.md)。

随包的 `THIRD-PARTY-NOTICES.txt` 列出 Windows 构建依赖、对应版本的源码下载地址及许可声明。Cargo 会按锁文件中的校验值验证下载内容。WebView2 绑定和加载器的补充许可存放在 `tools/licenses/`。
