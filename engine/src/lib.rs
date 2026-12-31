// SPDX-FileCopyrightText: 2026 TanYu
// SPDX-License-Identifier: AGPL-3.0-only

//! PhotoSmith 引擎。
//!
//! 协议定义见 `docs/06-engine-protocol.md`，类型与 `schemas/*.schema.json` 一一对应。

pub mod apply;
pub mod config;
pub mod dedupe;
pub mod device;
pub mod driver;
pub mod error;
pub mod event;
pub mod exit;
pub mod index;
pub mod layout;
pub mod meta;
pub mod phash;
pub mod place;
pub mod rename;
pub mod report;
pub mod scan;
pub mod server;
pub mod trash;

pub use config::Config;
pub use driver::DriverKind;
pub use error::{Error, Result};
pub use event::Event;
pub use exit::ExitCode;
pub use index::Index;
pub use layout::Token;

pub const PROTOCOL_VERSION: u32 = 1;
