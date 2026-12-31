# 参与 PhotoSmith

提交补丁前请确认你有权提交这些内容，保留原作者署名，标明第三方代码或素材的来源与许可。请勿提交真实照片、私人路径、个人配置、令牌或其他敏感数据。

本项目社区版采用 [AGPL-3.0-only](LICENSE)。请以该许可提交用于社区版的代码。你保留自己贡献的著作权。提交补丁本身不会授权 TanYu 将贡献用于其他许可条款下的发行版。

项目另有[独立商业授权](COMMERCIAL.md)。合入需要同时提供商业授权的代码前，维护者须取得并留存相关权利人的单独书面许可，明确允许按其他条款再许可。未取得许可的部分不能纳入该商业授权范围。

提交前请在 `engine/` 运行 `cargo test --locked`、`cargo clippy --all-targets -- -D warnings` 和 `cargo fmt --check`。修改更新检查时，在根目录运行 `node --test tools/test_updates.js`。
