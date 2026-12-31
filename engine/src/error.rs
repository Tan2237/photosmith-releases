//! 统一错误类型与退出码映射。

use thiserror::Error;

use crate::config::ConfigError;
use crate::exit::ExitCode;

#[derive(Debug, Error)]
pub enum Error {
    #[error("配置错误: {0}")]
    Config(#[from] ConfigError),

    #[error("环境错误: {0}")]
    Environment(String),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),

    #[error("数据库错误: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("被中断")]
    Interrupted,

    /// 已有长任务在跑。单独成一种，是为了 HTTP 层能返回 409 而不是 400。
    #[error("已有任务在执行")]
    Busy,
}

impl Error {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            Self::Config(_) | Self::Json(_) => ExitCode::BadConfig,
            Self::Environment(_) => ExitCode::Environment,
            Self::Interrupted => ExitCode::Interrupted,
            // busy 只可能来自 serve，CLI 不会构造它。
            Self::Busy => ExitCode::Environment,
            // 单个文件的 IO 失败会在调用处被降级为 item 级错误，
            // 能冒泡到这里的说明是目录级/致命问题。
            Self::Io(_) | Self::Db(_) => ExitCode::Environment,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn env_err(msg: impl Into<String>) -> Error {
    Error::Environment(msg.into())
}
