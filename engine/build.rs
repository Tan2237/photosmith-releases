//! Windows 资源：exe 图标 + 版本信息。
//!
//! 只做 Windows 的事：别的平台没有 PE 资源，winresource 本身也不支持。
//! 图标与界面品牌标记是同一套几何，由 `tools/make_icons.py` 生成；
//! 这里只引用产物，不重画。

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    // 图标缺失时不要让构建失败：`cargo test` 在 CI 里可能只检出源码，
    // 没有图标最多是 exe 显示默认图标。
    if !std::path::Path::new("assets/icon.ico").exists() {
        return;
    }

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "PhotoSmith");
        res.set("FileDescription", "PhotoSmith · 照片整理");
        res.set("CompanyName", "PhotoSmith");
        res.set("LegalCopyright", "Copyright (c) 2026 TanYu");
        // 版本号跟 Cargo.toml 保持一致，别在这里再抄一份。
        let version = env!("CARGO_PKG_VERSION");
        res.set("FileVersion", version);
        res.set("ProductVersion", version);
        // 编译器缺失时 build 脚本会直接 panic；这里允许它降级成「没有图标」，
        // 因为源码本身仍然可以编译，只是发布物少了资源。
        if let Err(e) = res.compile() {
            println!("cargo:warning=Windows 资源未写入: {e}");
        }
    }
}
