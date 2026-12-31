/// 退出码。对应 `docs/06-engine-protocol.md` §3。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    /// 成功，无失败项
    Ok = 0,
    /// 部分失败（有 failed 项）
    PartialFailure = 1,
    /// 参数或配置错误
    BadConfig = 2,
    /// 被中断
    Interrupted = 3,
    /// 环境错误（路径不存在、权限、盘未挂载）
    Environment = 4,
}

impl ExitCode {
    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

impl From<ExitCode> for std::process::ExitCode {
    fn from(c: ExitCode) -> Self {
        std::process::ExitCode::from(c.as_i32() as u8)
    }
}

// std::process::ExitCode 内部假设码非负且 < 256，这里恒定成立。
const _: () = assert!(ExitCode::Environment.as_i32() < 256);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_protocol() {
        assert_eq!(ExitCode::Ok.as_i32(), 0);
        assert_eq!(ExitCode::PartialFailure.as_i32(), 1);
        assert_eq!(ExitCode::BadConfig.as_i32(), 2);
        assert_eq!(ExitCode::Interrupted.as_i32(), 3);
        assert_eq!(ExitCode::Environment.as_i32(), 4);
    }
}
