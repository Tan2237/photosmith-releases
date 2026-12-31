use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{self, DeviceClass, FileKind, TemplateScope};

/// 配置。对应 `schemas/config.schema.json`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub v: u32,
    pub source: Vec<String>,
    pub destination: String,

    #[serde(default = "default_true")]
    pub recursive: bool,

    #[serde(default)]
    pub layout: LayoutCfg,

    #[serde(default)]
    pub mode: Mode,

    #[serde(default)]
    pub on_same_name: SameName,

    #[serde(default)]
    pub on_no_exif_time: NoExifTime,

    #[serde(default = "default_true")]
    pub try_parse_date_from_filename: bool,

    /// 扩展名过滤时仍保留同目录、同主文件名的 RAW+JPEG 配对。
    #[serde(default = "default_true")]
    pub pair_raw_jpeg: bool,

    /// 按文件类型分流到不同目标根；每种类型最多一条，未命中回落到 `destination`。
    #[serde(default)]
    pub routes: Vec<Route>,

    #[serde(default)]
    pub filters: Filters,

    /// 用户设备规则先于内置加权判断，正则同时匹配路径、文件名与 EXIF 品牌/型号。
    #[serde(default)]
    pub device_rules: Vec<DeviceRule>,

    #[serde(default)]
    pub concurrency: Concurrency,

    #[serde(default)]
    pub retry: Retry,

    #[serde(default)]
    pub verify: Verify,

    #[serde(default)]
    pub trash: Trash,

    #[serde(default)]
    pub location_naming: LocationNaming,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub file_type: FileKind,
    pub destination: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRule {
    #[serde(rename = "match")]
    pub matcher: String,
    pub class: DeviceClass,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutCfg {
    #[serde(default = "default_directories")]
    pub directories: Vec<String>,
    #[serde(default = "default_filename")]
    pub filename: String,
    #[serde(default)]
    pub fallback: Fallback,
}

fn default_filename() -> String {
    "{original}".to_string()
}

fn default_directories() -> Vec<String> {
    vec!["{device}".into(), "{yyyy}".into(), "{MMdd}".into()]
}

impl Default for LayoutCfg {
    fn default() -> Self {
        Self {
            directories: default_directories(),
            filename: default_filename(),
            fallback: Fallback::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Fallback {
    #[serde(default)]
    pub viz: FallbackViz,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackViz {
    #[default]
    KeepOriginal,
    NoDeviceDir,
    Uncategorized,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Move,
    Copy,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SameName {
    Skip,
    #[default]
    AutoRename,
    Overwrite,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoExifTime {
    #[default]
    UseCreated,
    UseModified,
    Skip,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Filters {
    /// 空表示使用内置全量扩展名。
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub min_bytes: u64,
    #[serde(default)]
    pub exclude_keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Concurrency {
    pub read: u32,
    pub write: u32,
    pub delete: u32,
}

impl Default for Concurrency {
    fn default() -> Self {
        Self {
            read: 16,
            write: 4,
            delete: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Retry {
    pub max_attempts: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            base_delay_ms: 200,
            max_delay_ms: 10_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Verify {
    pub mode: VerifyMode,
    pub sample_bytes: u64,
}

impl Default for Verify {
    fn default() -> Self {
        Self {
            mode: VerifyMode::default(),
            sample_bytes: 65_536,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerifyMode {
    None,
    #[default]
    Header,
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Trash {
    pub enabled: bool,
    pub path: String,
    pub retain_days: u32,
}

impl Default for Trash {
    fn default() -> Self {
        Self {
            enabled: true,
            path: ".photosmith/trash".into(),
            retain_days: 30,
        }
    }
}

/// 地点命名：GPS 坐标 → 省/市/区等地名。
///
/// 默认完全离线：只查本地地点库与已有缓存，一个网络请求都不发。
/// 只有显式关掉 `offline_only` 才会走在线反查，且受 `online.max_requests` 约束。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationNaming {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub offline_only: bool,
    /// 反查结果的语言，作为 `Accept-Language` 发给在线服务。
    #[serde(default = "default_language")]
    pub language: String,
    /// 本地地点库（JSON：坐标 → 地名）。离线时唯一的来源。
    #[serde(default)]
    pub gazetteer: Option<String>,
    #[serde(default)]
    pub online: OnlineGeocoder,
}

impl Default for LocationNaming {
    fn default() -> Self {
        Self {
            enabled: false,
            offline_only: true,
            language: default_language(),
            gazetteer: None,
            online: OnlineGeocoder::default(),
        }
    }
}

fn default_language() -> String {
    "zh".to_string()
}

/// 在线反查的参数。默认值按 Nominatim 的使用条款设定。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineGeocoder {
    #[serde(default = "default_geocode_endpoint")]
    pub endpoint: String,
    /// 服务方要求的可识别 UA。Nominatim 拒绝 UA 为通用库名的请求。
    #[serde(default = "default_user_agent")]
    pub user_agent: String,
    /// 两次请求的最小间隔。Nominatim 要求 ≤ 1 次/秒，默认 1100 ms 留余量。
    #[serde(default = "default_geocode_interval")]
    pub min_interval_ms: u64,
    /// 单次扫描的请求上限。超出后剩余照片降级为「无地点」，不中断任务。
    #[serde(default = "default_geocode_budget")]
    pub max_requests: u32,
    #[serde(default = "default_geocode_timeout")]
    pub timeout_ms: u64,
}

impl Default for OnlineGeocoder {
    fn default() -> Self {
        Self {
            endpoint: default_geocode_endpoint(),
            user_agent: default_user_agent(),
            min_interval_ms: default_geocode_interval(),
            max_requests: default_geocode_budget(),
            timeout_ms: default_geocode_timeout(),
        }
    }
}

fn default_geocode_endpoint() -> String {
    "https://nominatim.openstreetmap.org/reverse".to_string()
}

fn default_user_agent() -> String {
    format!("photosmith/{}", env!("CARGO_PKG_VERSION"))
}

fn default_geocode_interval() -> u64 {
    1100
}

fn default_geocode_budget() -> u32 {
    50
}

fn default_geocode_timeout() -> u64 {
    8000
}

/// 校验错误，全部对应退出码 2。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    NoSource,
    EmptyDestination,
    LayoutMissingDateToken,
    FilenameMissingPlaceholder,
    InvalidDirectoryTemplate(String),
    InvalidFilenameTemplate(String),
    DestinationInsideSource,
    TargetInsideSource(String),
    UnsupportedVersion(u32),
    PlaceTokenRequiresNaming,
    /// 计划生成后配置又改过，`apply` 拒绝按旧布局落盘。
    PlanOutdated,
    /// 计划缺少 `apply` 需要的字段（如 destination），无法安全执行。
    PlanMissingDestination,
    InvalidDeviceRule(String),
    EmptyRouteDestination(FileKind),
    DuplicateRoute(FileKind),
    RouteInsideSource(FileKind),
    ConcurrencyOutOfRange,
    RetainDaysOutOfRange,
    SampleBytesOutOfRange,
}

impl std::error::Error for ConfigError {}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSource => write!(f, "source 不能为空"),
            Self::EmptyDestination => write!(f, "destination 不能为空"),
            Self::LayoutMissingDateToken => write!(f, "layout.directories 必须含至少一个日期令牌"),
            Self::FilenameMissingPlaceholder => {
                write!(
                    f,
                    "layout.filename 必须含 {{original}}、{{stem}} 或日期/时间令牌"
                )
            }
            Self::InvalidDirectoryTemplate(message) => {
                write!(f, "layout.directories 模板无效: {message}")
            }
            Self::InvalidFilenameTemplate(message) => {
                write!(f, "layout.filename 模板无效: {message}")
            }
            Self::DestinationInsideSource => {
                write!(f, "destination 不能位于 source 之内")
            }
            Self::TargetInsideSource(target) => {
                write!(f, "归档目标位于源目录内，请调整目标根或目录模板: {target}")
            }
            Self::UnsupportedVersion(v) => write!(f, "不支持的协议版本: {v}"),
            Self::PlaceTokenRequiresNaming => write!(
                f,
                "layout.directories 含地点令牌，需先开启 location_naming.enabled"
            ),
            Self::PlanOutdated => {
                write!(f, "计划已过期：配置在扫描后被修改，请重新扫描")
            }
            Self::PlanMissingDestination => {
                write!(f, "执行计划需要 destination，但当前配置为空")
            }
            Self::InvalidDeviceRule(rule) => {
                write!(f, "device_rules 中的正则无效: {rule}")
            }
            Self::EmptyRouteDestination(kind) => {
                write!(f, "routes 中 {kind} 的 destination 不能为空")
            }
            Self::DuplicateRoute(kind) => {
                write!(f, "routes 中 file_type 重复: {kind}")
            }
            Self::RouteInsideSource(kind) => {
                write!(f, "routes 中 {kind} 的目标根不能位于 source 之内")
            }
            Self::ConcurrencyOutOfRange => {
                write!(f, "concurrency 的 read/write/delete 必须在 1..=64")
            }
            Self::RetainDaysOutOfRange => {
                write!(f, "trash.retain_days 必须在 0..=3650")
            }
            Self::SampleBytesOutOfRange => {
                write!(f, "verify.sample_bytes 必须在 4096..=8 MiB 或 0")
            }
        }
    }
}

impl Config {
    /// `apply` 在未指定配置时的兜底值。只用于读取计划，不会用于扫描。
    pub fn default_minimal() -> Self {
        Self {
            v: 1,
            source: Vec::new(),
            destination: String::new(),
            recursive: true,
            layout: LayoutCfg::default(),
            mode: Mode::Move,
            on_same_name: SameName::AutoRename,
            on_no_exif_time: NoExifTime::UseCreated,
            try_parse_date_from_filename: true,
            pair_raw_jpeg: true,
            routes: Vec::new(),
            filters: Filters::default(),
            device_rules: Vec::new(),
            concurrency: Concurrency::default(),
            retry: Retry::default(),
            verify: Verify::default(),
            trash: Trash::default(),
            location_naming: LocationNaming::default(),
        }
    }

    /// 按 `docs/06-engine-protocol.md` §5.2 校验。
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.validated_sources().map(drop)
    }

    /// 布局预览会在每次编辑模板时触发，不应为验证令牌反复查询挂载盘。
    pub(crate) fn validate_layout(&self) -> Result<(), ConfigError> {
        let mut has_date = false;
        let mut has_place = false;
        for template in &self.layout.directories {
            let tokens = layout::template_tokens(template, TemplateScope::Directory)
                .map_err(ConfigError::InvalidDirectoryTemplate)?;
            has_date |= tokens.iter().any(|token| token.is_date());
            has_place |= tokens.iter().any(|token| token.is_place());
        }
        if !has_date {
            return Err(ConfigError::LayoutMissingDateToken);
        }
        let filename_tokens =
            layout::template_tokens(&self.layout.filename, TemplateScope::Filename)
                .map_err(ConfigError::InvalidFilenameTemplate)?;
        if !filename_tokens
            .iter()
            .any(|token| token.is_filename_identity())
        {
            return Err(ConfigError::FilenameMissingPlaceholder);
        }
        has_place |= filename_tokens.iter().any(|token| token.is_place());
        // 用了地点令牌却没开地点命名：与其悄悄少一层目录，不如直接报配置错误。
        if has_place && !self.location_naming.enabled {
            return Err(ConfigError::PlaceTokenRequiresNaming);
        }
        Ok(())
    }

    /// 扫描还要校验模板展开后的实际目标，复用同一批源目录，避免重复探测挂载盘。
    pub(crate) fn validated_sources(&self) -> Result<SourceRoots, ConfigError> {
        if self.v != 1 {
            return Err(ConfigError::UnsupportedVersion(self.v));
        }
        if self.source.is_empty() || self.source.iter().any(|s| s.trim().is_empty()) {
            return Err(ConfigError::NoSource);
        }
        if self.destination.trim().is_empty() {
            return Err(ConfigError::EmptyDestination);
        }
        self.validate_layout()?;
        for rule in &self.device_rules {
            if rule.matcher.trim().is_empty() || regex::Regex::new(&rule.matcher).is_err() {
                return Err(ConfigError::InvalidDeviceRule(rule.matcher.clone()));
            }
        }
        // 路由按文件类型唯一匹配；重复写两条时结果取决于顺序，不如直接报配置错。
        for (i, route) in self.routes.iter().enumerate() {
            if route.destination.trim().is_empty() {
                return Err(ConfigError::EmptyRouteDestination(route.file_type));
            }
            if self.routes[..i]
                .iter()
                .any(|other| other.file_type == route.file_type)
            {
                return Err(ConfigError::DuplicateRoute(route.file_type));
            }
        }
        // 并发为 0 会让 apply 卡死，retain_days 过大则让隔离区永不清。
        if !(1..=64).contains(&self.concurrency.read)
            || !(1..=64).contains(&self.concurrency.write)
            || !(1..=64).contains(&self.concurrency.delete)
        {
            return Err(ConfigError::ConcurrencyOutOfRange);
        }
        if self.trash.retain_days > 3650 {
            return Err(ConfigError::RetainDaysOutOfRange);
        }
        if self.verify.sample_bytes != 0
            && !(4096..=8 * 1024 * 1024).contains(&self.verify.sample_bytes)
        {
            return Err(ConfigError::SampleBytesOutOfRange);
        }
        // copy 模式同样禁止目标落在源内：否则二次扫描会把刚复制出来的
        // 副本再次当成待整理文件，实测每跑一轮数量翻倍。分流目标根遵守同一规则。
        let sources = SourceRoots {
            resolved: self.source_keys(),
            lexical: self
                .source
                .iter()
                .map(|s| lexical_key(Path::new(s)))
                .collect(),
        };
        if sources.target_key(Path::new(&self.destination)).is_none() {
            return Err(ConfigError::DestinationInsideSource);
        }
        for route in &self.routes {
            if sources.target_key(Path::new(&route.destination)).is_none() {
                return Err(ConfigError::RouteInsideSource(route.file_type));
            }
        }
        Ok(sources)
    }

    pub(crate) fn source_keys(&self) -> Vec<PathBuf> {
        self.source.iter().map(|s| path_key(Path::new(s))).collect()
    }

    /// 返回文件类型对应的目标根；命中路由时同时返回命中的文件类型。
    pub fn route_for(&self, kind: FileKind) -> (&str, Option<FileKind>) {
        match self.routes.iter().find(|route| route.file_type == kind) {
            Some(route) => (route.destination.as_str(), Some(kind)),
            None => (self.destination.as_str(), None),
        }
    }

    /// 按扩展名分类后取目标根。
    pub fn route_for_ext(&self, ext: &str) -> (&str, Option<FileKind>) {
        self.route_for(layout::classify_ext(ext))
    }

    /// 所有可能的目标根：主目标在前，重复根只保留一次。
    pub fn destination_roots(&self) -> Vec<&str> {
        let mut roots: Vec<&str> = vec![self.destination.as_str()];
        for route in &self.routes {
            if !roots
                .iter()
                .any(|root| root.eq_ignore_ascii_case(&route.destination))
            {
                roots.push(route.destination.as_str());
            }
        }
        roots
    }

    /// 配置的稳定哈希，写进 `plan.config_digest`。
    pub fn digest(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!("blake3:{}", blake3::hash(&json).to_hex())
    }
}

pub(crate) struct SourceRoots {
    pub(crate) resolved: Vec<PathBuf>,
    lexical: Vec<PathBuf>,
}

impl SourceRoots {
    /// 也保留原路径的边界，避免源内指向外部的联接点绕过“目标不能位于源内”。
    pub(crate) fn target_key(&self, target: &Path) -> Option<PathBuf> {
        let inside = |p: &Path, roots: &[PathBuf]| roots.iter().any(|src| p.starts_with(src));
        if inside(&lexical_key(target), &self.lexical) {
            return None;
        }
        let resolved = path_key(target);
        (!inside(&resolved, &self.resolved)).then_some(resolved)
    }
}

fn lexical_key(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    normalize_key(path, absolute)
}

/// 只供比较，不能拿它替换写入计划的用户路径。新目标往往还没建好，
/// 只解析整条路径会漏掉上层的目录联接和符号链接。
pub(crate) fn path_key(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let resolved = absolute
        .ancestors()
        .find_map(|parent| {
            let real = parent.canonicalize().ok()?;
            Some(real.join(absolute.strip_prefix(parent).ok()?))
        })
        .unwrap_or(absolute);
    normalize_key(path, resolved)
}

fn normalize_key(path: &Path, mut key: PathBuf) -> PathBuf {
    // Windows 的 canonicalize 会补上扩展路径前缀，未挂载的盘却可能只拿到普通路径。
    // 两者必须能互相比较。非 Windows 也兼容配置中写明的 Windows 盘符。
    if cfg!(windows) || path.as_os_str().as_encoded_bytes().get(1) == Some(&b':') {
        let raw = key.to_string_lossy().to_lowercase();
        let normal = if let Some(unc) = raw.strip_prefix(r"\\?\unc\") {
            format!(r"\\{unc}")
        } else {
            raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
        };
        key = PathBuf::from(normal.replace('\\', "/"));
    }

    // 未创建的那一段仍可能带有 ..，比如 out/../src/new。
    let mut cleaned = PathBuf::new();
    for part in key.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                cleaned.pop();
            }
            _ => cleaned.push(part),
        }
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Config {
        Config {
            v: 1,
            source: vec!["H:\\导入".into()],
            destination: "H:\\照片".into(),
            recursive: true,
            layout: LayoutCfg::default(),
            mode: Mode::Move,
            on_same_name: SameName::AutoRename,
            on_no_exif_time: NoExifTime::UseCreated,
            try_parse_date_from_filename: true,
            pair_raw_jpeg: true,
            routes: Vec::new(),
            filters: Filters::default(),
            device_rules: Vec::new(),
            concurrency: Concurrency::default(),
            retry: Retry::default(),
            verify: Verify::default(),
            trash: Trash::default(),
            location_naming: LocationNaming::default(),
        }
    }

    #[test]
    fn accepts_default() {
        assert_eq!(base().validate(), Ok(()));
        assert!(base().pair_raw_jpeg);
        assert!(base().routes.is_empty());
    }

    #[test]
    fn routes_split_by_file_type_and_fall_back_to_destination() {
        let mut c = base();
        c.routes = vec![Route {
            file_type: FileKind::Raw,
            destination: "H:\\照片RAW".into(),
        }];
        assert_eq!(c.validate(), Ok(()));
        assert_eq!(c.route_for_ext("RW2"), ("H:\\照片RAW", Some(FileKind::Raw)));
        assert_eq!(
            c.route_for_ext("jpg"),
            ("H:\\照片", None),
            "未命中的类型回落到主目标根"
        );
        assert_eq!(c.route_for(FileKind::Video), ("H:\\照片", None));
    }

    #[test]
    fn rejects_empty_route_destination() {
        let mut c = base();
        c.routes = vec![Route {
            file_type: FileKind::Raw,
            destination: "  ".into(),
        }];
        assert_eq!(
            c.validate(),
            Err(ConfigError::EmptyRouteDestination(FileKind::Raw))
        );
    }

    #[test]
    fn rejects_duplicate_route_file_type() {
        let mut c = base();
        c.routes = vec![
            Route {
                file_type: FileKind::Image,
                destination: "H:\\图片A".into(),
            },
            Route {
                file_type: FileKind::Image,
                destination: "H:\\图片B".into(),
            },
        ];
        assert_eq!(
            c.validate(),
            Err(ConfigError::DuplicateRoute(FileKind::Image))
        );
    }

    #[test]
    fn rejects_route_inside_source_case_insensitive() {
        let mut c = base();
        c.routes = vec![Route {
            file_type: FileKind::Raw,
            destination: "h:\\导入\\RAW".into(),
        }];
        assert_eq!(
            c.validate(),
            Err(ConfigError::RouteInsideSource(FileKind::Raw))
        );

        c.routes[0].destination = "H:\\导入RAW".into();
        assert_eq!(c.validate(), Ok(()), "只是名字前缀相同不算位于源目录内");
    }

    #[test]
    fn route_change_changes_digest() {
        let plain = base();
        let mut routed = base();
        routed.routes = vec![Route {
            file_type: FileKind::Raw,
            destination: "H:\\照片RAW".into(),
        }];
        assert_ne!(plain.digest(), routed.digest());
    }

    #[test]
    fn destination_roots_dedup_preserves_primary_first() {
        let mut c = base();
        c.routes = vec![
            Route {
                file_type: FileKind::Raw,
                destination: "H:\\照片RAW".into(),
            },
            Route {
                file_type: FileKind::Image,
                destination: "h:\\照片raw".into(),
            },
        ];
        assert_eq!(c.destination_roots(), vec!["H:\\照片", "H:\\照片RAW"]);
    }

    #[test]
    fn rejects_missing_date_token() {
        let mut c = base();
        c.layout.directories = vec!["{device}".into()];
        assert_eq!(c.validate(), Err(ConfigError::LayoutMissingDateToken));
    }

    #[test]
    fn rejects_empty_source() {
        let mut c = base();
        c.source.clear();
        assert_eq!(c.validate(), Err(ConfigError::NoSource));
        c.source.push("   ".into());
        assert_eq!(c.validate(), Err(ConfigError::NoSource));
    }

    #[test]
    fn rejects_destination_inside_source() {
        let mut c = base();
        c.destination = "H:\\导入\\照片".into();
        assert_eq!(c.validate(), Err(ConfigError::DestinationInsideSource));
    }

    #[test]
    fn rejects_destination_inside_source_when_copying() {
        let mut c = base();
        c.destination = "H:\\导入\\照片".into();
        c.mode = Mode::Copy;
        // copy 也必须拒绝：否则下一轮扫描会把刚复制出来的副本再整理一遍，数量翻倍。
        assert_eq!(c.validate(), Err(ConfigError::DestinationInsideSource));
    }

    #[test]
    fn rejects_destination_inside_source_case_insensitive() {
        let mut c = base();
        c.destination = r"h:\导入\照片".into();
        assert_eq!(c.validate(), Err(ConfigError::DestinationInsideSource));
    }

    #[test]
    fn rejects_parent_segments_even_when_the_target_does_not_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = base();
        let src = tmp.path().join("in");
        std::fs::create_dir(&src).unwrap();
        c.source = vec![src.display().to_string()];
        c.destination = tmp.path().join("out/../in/new").display().to_string();
        assert_eq!(c.validate(), Err(ConfigError::DestinationInsideSource));

        c.routes = vec![Route {
            file_type: FileKind::Raw,
            destination: c.destination.clone(),
        }];
        c.destination = tmp.path().join("in-other").display().to_string();
        assert_eq!(
            c.validate(),
            Err(ConfigError::RouteInsideSource(FileKind::Raw))
        );
    }

    #[test]
    fn checks_relative_paths_against_absolute_roots() {
        let mut c = base();
        c.source = vec![std::env::current_dir().unwrap().display().to_string()];
        c.destination = "absent/../future".into();
        assert_eq!(c.validate(), Err(ConfigError::DestinationInsideSource));
    }

    #[test]
    fn rejects_missing_target_under_source_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("in");
        let alias = tmp.path().join("alias");
        std::fs::create_dir(&src).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&src, &alias).unwrap();
        #[cfg(windows)]
        if let Err(err) = std::os::windows::fs::symlink_dir(&src, &alias) {
            // 未启用开发者模式且无符号链接权限时无法创建测试夹具。
            if err.raw_os_error() == Some(1314) {
                return;
            }
            panic!("创建测试目录链接失败: {err}");
        }
        let mut c = base();
        c.source = vec![src.display().to_string()];
        c.destination = alias.join("new/child").display().to_string();
        assert_eq!(c.validate(), Err(ConfigError::DestinationInsideSource));
    }

    #[test]
    fn rejects_out_of_range_concurrency() {
        let mut c = base();
        c.concurrency.read = 0;
        assert_eq!(c.validate(), Err(ConfigError::ConcurrencyOutOfRange));
    }

    #[test]
    fn rejects_huge_retain_days() {
        let mut c = base();
        c.trash.retain_days = 999_999;
        assert_eq!(c.validate(), Err(ConfigError::RetainDaysOutOfRange));
    }

    #[test]
    fn rejects_filename_without_placeholder() {
        let mut c = base();
        c.layout.filename = "fixed.jpg".into();
        assert_eq!(c.validate(), Err(ConfigError::FilenameMissingPlaceholder));
    }

    #[test]
    fn place_token_without_naming_is_rejected() {
        let mut c = base();
        c.layout.directories = vec!["{country}".into(), "{yyyy}".into()];
        assert_eq!(c.validate(), Err(ConfigError::PlaceTokenRequiresNaming));

        c.location_naming.enabled = true;
        assert_eq!(c.validate(), Ok(()));
    }

    #[test]
    fn location_defaults_are_offline_and_budgeted() {
        let n = LocationNaming::default();
        assert!(n.offline_only);
        assert!(n.online.endpoint.contains("nominatim"));
        assert_eq!(n.online.max_requests, 50);
        assert!(n.online.min_interval_ms >= 1000, "必须满足 1 次/秒的限制");
    }

    #[test]
    fn device_rules_default_empty_and_validate_regex() {
        let mut c = base();
        assert!(c.device_rules.is_empty());
        c.device_rules.push(DeviceRule {
            matcher: "[".into(),
            class: DeviceClass::Camera,
        });
        assert_eq!(
            c.validate(),
            Err(ConfigError::InvalidDeviceRule("[".into()))
        );
    }

    #[test]
    fn digest_is_stable() {
        assert_eq!(base().digest(), base().digest());
    }

    #[test]
    fn accepts_composed_atomic_templates() {
        let mut c = base();
        c.layout.directories = vec![
            "{device}".into(),
            "{yyyy}".into(),
            "{yyyy}-{MM}-{dd}".into(),
        ];
        c.layout.filename = "{yyyy}{MM}{dd}_{HH}{mm}{ss}_{stem}.{ext}".into();
        assert_eq!(c.validate(), Ok(()));
    }

    #[test]
    fn rejects_unknown_and_wrong_scope_tokens() {
        let mut c = base();
        c.layout.directories = vec!["{yyyy}".into(), "{stem}".into()];
        assert!(matches!(
            c.validate(),
            Err(ConfigError::InvalidDirectoryTemplate(_))
        ));

        c.layout.directories = vec!["{yyyy}".into(), "{nonsense}".into()];
        assert!(matches!(
            c.validate(),
            Err(ConfigError::InvalidDirectoryTemplate(_))
        ));
    }

    #[test]
    fn deserializes_schema_example() {
        let raw = r#"{
            "v": 1,
            "source": ["src"],
            "destination": "dst",
            "layout": {"directories": ["{device}", "{yyyy}", "{MMdd}"]}
        }"#;
        let c: Config = serde_json::from_str(raw).unwrap();
        assert_eq!(
            c.layout.directories,
            vec![
                "{device}".to_string(),
                "{yyyy}".to_string(),
                "{MMdd}".to_string()
            ]
        );
        assert_eq!(c.concurrency.read, 16);
        assert!(c.pair_raw_jpeg);
        assert_eq!(c.validate(), Ok(()));
    }
}
