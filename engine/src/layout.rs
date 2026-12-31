//! 布局渲染：把令牌序列 + 元数据渲染成相对路径。

use chrono::{DateTime, Utc};

use crate::config::FallbackViz;
use crate::meta::{self, PhotoMeta};

/// 目录层级令牌。对应 `schemas/config.schema.json` 的 `$defs.directoryToken`。
///
/// 地点相关的令牌是一组「从大到小」的层级：`{country}` → `{province}` →
/// `{state}` → `{city}` → `{district}`，`{location}` 是里面最具体的那一级。
/// 取不到对应层级时整层省略，不会生成「未知地点」目录。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Token {
    #[serde(rename = "{device}")]
    Device,
    #[serde(rename = "{brand}")]
    Brand,
    #[serde(rename = "{device_type}")]
    DeviceType,
    #[serde(rename = "{yyyy}")]
    Year,
    #[serde(rename = "{MM}")]
    Month,
    #[serde(rename = "{dd}")]
    Day,
    #[serde(rename = "{MMdd}")]
    MonthDay,
    #[serde(rename = "{yyyyMMdd}")]
    YearMonthDay,
    #[serde(rename = "{HH}")]
    Hour,
    #[serde(rename = "{mm}")]
    Minute,
    #[serde(rename = "{ss}")]
    Second,
    #[serde(rename = "{country}")]
    Country,
    #[serde(rename = "{province}")]
    Province,
    #[serde(rename = "{state}")]
    State,
    #[serde(rename = "{city}")]
    City,
    #[serde(rename = "{district}")]
    District,
    #[serde(rename = "{location}")]
    Location,
    #[serde(rename = "{file_type}")]
    FileType,
    #[serde(rename = "{original}")]
    Original,
    #[serde(rename = "{stem}")]
    Stem,
    #[serde(rename = "{ext}")]
    Extension,
}

impl Token {
    pub fn is_date(self) -> bool {
        matches!(
            self,
            Self::Year | Self::Month | Self::Day | Self::MonthDay | Self::YearMonthDay
        )
    }

    pub fn is_filename_only(self) -> bool {
        matches!(self, Self::Original | Self::Stem | Self::Extension)
    }

    pub fn is_filename_identity(self) -> bool {
        self.is_date()
            || matches!(
                self,
                Self::Original | Self::Stem | Self::Hour | Self::Minute | Self::Second
            )
    }

    /// 是否依赖 GPS 反查。配置校验用它判断要不要强制开启地点命名。
    pub fn is_place(self) -> bool {
        matches!(
            self,
            Self::Country
                | Self::Province
                | Self::State
                | Self::City
                | Self::District
                | Self::Location
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Device => "{device}",
            Self::Brand => "{brand}",
            Self::DeviceType => "{device_type}",
            Self::Year => "{yyyy}",
            Self::Month => "{MM}",
            Self::Day => "{dd}",
            Self::MonthDay => "{MMdd}",
            Self::YearMonthDay => "{yyyyMMdd}",
            Self::Hour => "{HH}",
            Self::Minute => "{mm}",
            Self::Second => "{ss}",
            Self::Country => "{country}",
            Self::Province => "{province}",
            Self::State => "{state}",
            Self::City => "{city}",
            Self::District => "{district}",
            Self::Location => "{location}",
            Self::FileType => "{file_type}",
            Self::Original => "{original}",
            Self::Stem => "{stem}",
            Self::Extension => "{ext}",
        }
    }
}

impl AsRef<str> for Token {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateScope {
    Directory,
    Filename,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Token(Token),
    Literal(String),
}

fn expand_atom(name: &str) -> Option<Vec<Token>> {
    let atoms = match name {
        "device" => vec![Token::Device],
        "brand" => vec![Token::Brand],
        "device_type" => vec![Token::DeviceType],
        "yyyy" => vec![Token::Year],
        "MM" => vec![Token::Month],
        "dd" => vec![Token::Day],
        "MMdd" => vec![Token::Month, Token::Day],
        "yyyyMMdd" => vec![Token::Year, Token::Month, Token::Day],
        "HH" => vec![Token::Hour],
        "mm" => vec![Token::Minute],
        "ss" => vec![Token::Second],
        "HHmmss" => vec![Token::Hour, Token::Minute, Token::Second],
        "country" => vec![Token::Country],
        "province" => vec![Token::Province],
        "state" => vec![Token::State],
        "city" => vec![Token::City],
        "district" => vec![Token::District],
        "location" => vec![Token::Location],
        "file_type" => vec![Token::FileType],
        "original" => vec![Token::Original],
        "stem" => vec![Token::Stem],
        "ext" => vec![Token::Extension],
        _ => return None,
    };
    Some(atoms)
}

/// 配置里的每一级目录都是模板；旧复合令牌在解析阶段展开，渲染器只面对原子。
pub fn parse_template(template: &str, scope: TemplateScope) -> Result<Vec<Part>, String> {
    if template.is_empty() {
        return Err("模板不能为空".into());
    }
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '/' => return Err("路径分隔符请用目录层级表达，不能写进片段".into()),
            ch if ch == char::from_u32(92).unwrap() => {
                return Err("路径分隔符请用目录层级表达，不能写进片段".into());
            }
            '}' => return Err("存在未配对的 }".into()),
            '{' => {
                let mut name = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    match next {
                        '}' => {
                            closed = true;
                            break;
                        }
                        '{' => return Err("令牌内不能嵌套 {".into()),
                        _ => name.push(next),
                    }
                }
                if !closed {
                    return Err(format!("令牌 {{{name} 缺少闭合括号"));
                }
                let atoms = expand_atom(&name).ok_or_else(|| format!("未知令牌 {{{name}}}"))?;
                if scope == TemplateScope::Directory && atoms.iter().any(|t| t.is_filename_only()) {
                    return Err(format!("令牌 {{{name}}} 只能用于文件名"));
                }
                if !literal.is_empty() {
                    parts.push(Part::Literal(std::mem::take(&mut literal)));
                }
                parts.extend(atoms.into_iter().map(Part::Token));
            }
            _ => literal.push(ch),
        }
    }
    if !literal.is_empty() {
        parts.push(Part::Literal(literal));
    }
    Ok(parts)
}

pub fn template_tokens(template: &str, scope: TemplateScope) -> Result<Vec<Token>, String> {
    Ok(parse_template(template, scope)?
        .into_iter()
        .filter_map(|part| match part {
            Part::Token(token) => Some(token),
            Part::Literal(_) => None,
        })
        .collect())
}

/// 反查到的一级行政区划信息。
///
/// `province` 与 `state` 是同一层级的两种叫法：中国、法国用省，
/// 美国、澳大利亚用州。反查结果同时填两个字段，渲染时取哪个由令牌决定，
/// 这样同一份数据可以服务两套命名习惯。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Place {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub province: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub district: Option<String>,
}

impl Place {
    pub fn is_empty(&self) -> bool {
        self.country.is_none()
            && self.province.is_none()
            && self.city.is_none()
            && self.district.is_none()
    }

    /// `{location}` 取最具体的一级：区 → 市 → 省 → 国。
    pub fn finest(&self) -> Option<&str> {
        self.district
            .as_deref()
            .or(self.city.as_deref())
            .or(self.province.as_deref())
            .or(self.country.as_deref())
    }

    fn state(&self) -> Option<&str> {
        self.province.as_deref()
    }
}

/// 缺失元数据时保留目录层级，使用「未知设备」或「其他」作为占位。
pub const UNKNOWN_DEVICE: &str = "未知设备";
pub const UNKNOWN_BRAND: &str = "未知品牌";
/// 设备信息缺失且配置为 `uncategorized` 时的兜底层。
pub const UNCATEGORIZED: &str = "未分类";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Raw,
    Image,
    Video,
    Other,
}

impl std::fmt::Display for FileKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Image => "image",
            Self::Video => "video",
            Self::Other => "other",
        }
    }
}

/// 设备类别。回答「谁拍的」，与 `FileKind`（回答「是什么文件」）不是一回事。
///
/// 之前 `{device_type}` 直接复用文件类型，导致按「设备类型」归档时实际是按
/// raw/image/video 分目录，与界面宣称的「相机、手机、无人机分开」不符。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceClass {
    Camera,
    Phone,
    Drone,
    ActionCam,
    Other,
}

impl DeviceClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Camera => "相机",
            Self::Phone => "手机",
            Self::Drone => "无人机",
            Self::ActionCam => "运动相机",
            Self::Other => "其他",
        }
    }
}

/// 从 EXIF 的 Make/Model 猜设备类别。
///
/// 关键词匹配优先于「有型号就算相机」：DJI 既有无人机也有 Osmo 运动相机，
/// 型号里出现 action/osmo 时先判运动相机，否则 Osmo 会被误分进无人机目录。
/// 没有 EXIF 时只按扩展名兜底：RAW 只可能来自相机，其余一律「其他」——
/// 不猜比猜错安全，用户看到「其他」会自己补规则。
pub fn classify_device(meta: &PhotoMeta, ext: &str) -> DeviceClass {
    let make = meta.make.as_deref().unwrap_or("").to_lowercase();
    let model = meta.model.as_deref().unwrap_or("").to_lowercase();
    let hay = format!("{make} {model}");

    const ACTION: &[&str] = &[
        "gopro",
        "osmo",
        "action",
        "insta360",
        "dji pocket",
        "运动相机",
    ];
    if ACTION.iter().any(|k| hay.contains(k)) {
        return DeviceClass::ActionCam;
    }

    const DRONE: &[&str] = &[
        "dji",
        "mavic",
        "phantom",
        "matrice",
        "inspire",
        "autel",
        "hubsan",
        "无人机",
        "drone",
    ];
    if DRONE.iter().any(|k| hay.contains(k)) {
        return DeviceClass::Drone;
    }

    const PHONE: &[&str] = &[
        "apple",
        "iphone",
        "ipad",
        "samsung",
        "xiaomi",
        "redmi",
        "huawei",
        "honor",
        "oppo",
        "vivo",
        "oneplus",
        "pixel",
        "google",
        "motorola",
        "nokia",
        "realme",
        "meizu",
        "sony xperia",
        "手机",
    ];
    if PHONE.iter().any(|k| hay.contains(k)) {
        return DeviceClass::Phone;
    }

    if !make.is_empty() || !model.is_empty() {
        return DeviceClass::Camera;
    }

    match classify_ext(ext) {
        FileKind::Raw => DeviceClass::Camera,
        _ => DeviceClass::Other,
    }
}

pub fn classify_ext(ext: &str) -> FileKind {
    if meta::is_video(ext) {
        FileKind::Video
    } else if meta::is_raw(ext) {
        FileKind::Raw
    } else if matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "webp" | "tif" | "tiff" | "bmp" | "gif" | "avif"
    ) {
        FileKind::Image
    } else {
        FileKind::Other
    }
}

/// 渲染所需的上下文。
#[derive(Debug, Clone, Copy)]
pub struct Ctx<'a> {
    pub meta: &'a PhotoMeta,
    pub when: DateTime<Utc>,
    pub ext: &'a str,
    /// 反查得到的地点。`None` 表示没开地点命名、没有 GPS 或反查失败。
    pub place: Option<&'a Place>,
    /// 设备型号缺失时怎么处理。默认「省略该层」，避免所有无 EXIF 的文件
    /// 全被倒进一个「未知设备」大杂烩目录。
    pub fallback: FallbackViz,
}

/// 渲染一个令牌为其目录名。返回 `None` 表示该层应被省略。
pub fn render_token(tok: Token, ctx: &Ctx<'_>) -> Option<String> {
    render_token_with_class(tok, ctx, None)
}

pub fn render_token_with_class(
    tok: Token,
    ctx: &Ctx<'_>,
    device_class: Option<DeviceClass>,
) -> Option<String> {
    render_atom(tok, ctx, device_class, None)
}

fn original_stem(name: &str) -> &str {
    name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name)
}

fn original_extension(name: &str) -> Option<&str> {
    name.rsplit_once('.')
        .map(|(_, ext)| ext)
        .filter(|ext| !ext.is_empty())
}

fn render_atom(
    tok: Token,
    ctx: &Ctx<'_>,
    device_class: Option<DeviceClass>,
    original_name: Option<&str>,
) -> Option<String> {
    let place = ctx.place;
    let s = match tok {
        Token::Device => match ctx.meta.model.clone() {
            Some(m) if !m.trim().is_empty() => m,
            _ => device_fallback(ctx.fallback, UNKNOWN_DEVICE)?,
        },
        Token::Brand => match ctx.meta.make.clone() {
            Some(m) if !m.trim().is_empty() => m,
            _ => device_fallback(ctx.fallback, UNKNOWN_BRAND)?,
        },
        Token::DeviceType => device_class
            .unwrap_or_else(|| classify_device(ctx.meta, ctx.ext))
            .as_str()
            .to_string(),
        Token::Year => ctx.when.format("%Y").to_string(),
        Token::Month => ctx.when.format("%m").to_string(),
        Token::Day => ctx.when.format("%d").to_string(),
        Token::MonthDay => ctx.when.format("%m%d").to_string(),
        Token::YearMonthDay => ctx.when.format("%Y%m%d").to_string(),
        Token::Hour => ctx.when.format("%H").to_string(),
        Token::Minute => ctx.when.format("%M").to_string(),
        Token::Second => ctx.when.format("%S").to_string(),
        // 地点层级取不到就整层省略，不生成「未知地点」目录。
        Token::Country => place?.country.clone()?,
        Token::Province | Token::State => place?.state()?.to_string(),
        Token::City => place?.city.clone()?,
        Token::District => place?.district.clone()?,
        Token::Location => place?.finest()?.to_string(),
        Token::FileType => classify_ext(ctx.ext).to_string(),
        Token::Original => original_name?.to_string(),
        Token::Stem => original_stem(original_name?).to_string(),
        Token::Extension => original_extension(original_name?)?.to_string(),
    };
    Some(sanitize_segment(&s))
}

/// Windows 文件名不允许的字符替换为 `_`，并处理保留名。
pub fn sanitize_segment(s: &str) -> String {
    const BAD: &[char] = &['<', '>', ':', '"', '/', '|', '?', '*'];
    let mut out: String = s
        .chars()
        .map(|c| {
            if BAD.contains(&c) || c == char::from_u32(92).unwrap() || (c as u32) < 0x20 {
                '_'
            } else {
                c
            }
        })
        .collect();
    out = out.trim().trim_matches('.').to_string();
    if out.is_empty() {
        return "_".to_string();
    }
    // Windows 保留设备名（不区分大小写，扩展名无关）。
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = out.split('.').next().unwrap_or("");
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        out = format!("_{out}");
    }
    out
}

/// 设备层缺失时按配置决定：保留占位、整层省略、或归入「未分类」。
fn device_fallback(viz: FallbackViz, placeholder: &str) -> Option<String> {
    match viz {
        FallbackViz::KeepOriginal => Some(placeholder.to_string()),
        FallbackViz::NoDeviceDir => None,
        FallbackViz::Uncategorized => Some(UNCATEGORIZED.to_string()),
    }
}

fn render_directory_template(
    template: &str,
    ctx: &Ctx<'_>,
    device_class: Option<DeviceClass>,
) -> Option<String> {
    let parts = parse_template(template, TemplateScope::Directory).ok()?;
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Token(token) => out.push_str(&render_atom(token, ctx, device_class, None)?),
            Part::Literal(text) => out.push_str(&text),
        }
    }
    Some(sanitize_segment(&out))
}

/// 渲染完整相对路径（目录 + 文件名）。
pub fn render_path<T: AsRef<str>>(
    directories: &[T],
    filename: &str,
    original_name: &str,
    ctx: &Ctx<'_>,
) -> std::path::PathBuf {
    render_path_inner(directories, filename, original_name, ctx, None)
}

pub fn render_path_with_class<T: AsRef<str>>(
    directories: &[T],
    filename: &str,
    original_name: &str,
    ctx: &Ctx<'_>,
    device_class: DeviceClass,
) -> std::path::PathBuf {
    render_path_inner(
        directories,
        filename,
        original_name,
        ctx,
        Some(device_class),
    )
}

fn render_path_inner<T: AsRef<str>>(
    directories: &[T],
    filename: &str,
    original_name: &str,
    ctx: &Ctx<'_>,
    device_class: Option<DeviceClass>,
) -> std::path::PathBuf {
    let mut p = std::path::PathBuf::new();
    let mut last: Option<String> = None;
    for template in directories {
        if let Some(seg) = render_directory_template(template.as_ref(), ctx, device_class) {
            // 兜底层可能与上一级重名，连着出现会生成未分类/未分类/2025。
            if last.as_deref() == Some(seg.as_str()) {
                continue;
            }
            last = Some(seg.clone());
            p.push(seg);
        }
    }
    p.push(render_filename_with_class(
        filename,
        original_name,
        ctx,
        device_class,
    ));
    p
}

pub fn render_filename(template: &str, original_name: &str, ctx: &Ctx<'_>) -> String {
    render_filename_with_class(template, original_name, ctx, None)
}

fn render_filename_with_class(
    template: &str,
    original_name: &str,
    ctx: &Ctx<'_>,
    device_class: Option<DeviceClass>,
) -> String {
    let parts = match parse_template(template, TemplateScope::Filename) {
        Ok(parts) => parts,
        // 扫描入口已经校验；直接调用渲染器时也不把非法模板拆成新目录。
        Err(_) => return sanitize_segment(template),
    };
    let has_extension = parts
        .iter()
        .any(|part| matches!(part, Part::Token(Token::Original | Token::Extension)))
        || matches!(parts.last(), Some(Part::Literal(text)) if text.starts_with('.') && text.len() > 1);
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Literal(text) => out.push_str(&text),
            Part::Token(token) => {
                let value = render_atom(token, ctx, device_class, Some(original_name));
                match value {
                    Some(value) => out.push_str(&value),
                    None if token == Token::Device => out.push_str(UNKNOWN_DEVICE),
                    None if token == Token::Brand => out.push_str(UNKNOWN_BRAND),
                    None if token.is_place() => out.push_str("未知地点"),
                    None => out.push_str("未知"),
                }
            }
        }
    }
    // UI 一直承诺自动保留扩展名；由引擎兑现，避免预览与真实落盘不一致。
    if !has_extension {
        if let Some(ext) = original_extension(original_name) {
            if !out.ends_with('.') {
                out.push('.');
            }
            out.push_str(ext);
        }
    }
    sanitize_segment(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta_panasonic() -> PhotoMeta {
        PhotoMeta {
            model: Some("DC-S5".into()),
            make: Some("Panasonic".into()),
            ..Default::default()
        }
    }

    fn when() -> DateTime<Utc> {
        chrono::NaiveDate::from_ymd_opt(2025, 12, 24)
            .unwrap()
            .and_hms_opt(15, 3, 11)
            .unwrap()
            .and_utc()
    }

    #[test]
    fn renders_original_layout() {
        let m = meta_panasonic();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "rw2",
            place: None,
            fallback: FallbackViz::KeepOriginal,
        };
        let p = render_path(
            &[Token::Device, Token::Year, Token::MonthDay],
            "{original}",
            "P1020443.RW2",
            &ctx,
        );
        assert_eq!(p.to_string_lossy(), "DC-S5\\2025\\1224\\P1020443.RW2");
    }

    #[test]
    fn renders_time_prefixed_filename() {
        let m = meta_panasonic();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: None,
            fallback: FallbackViz::KeepOriginal,
        };
        let name = render_filename("{yyyyMMdd}_{HHmmss}_{original}", "IMG_1.jpg", &ctx);
        assert_eq!(name, "20251224_150311_IMG_1.jpg");
    }

    #[test]
    fn renders_stem_token() {
        let m = meta_panasonic();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: None,
            fallback: FallbackViz::KeepOriginal,
        };
        let name = render_filename("{yyyyMMdd}_{stem}.jpg", "IMG_1.jpg", &ctx);
        assert_eq!(name, "20251224_IMG_1.jpg");
    }

    #[test]
    fn device_type_is_about_the_shooter_not_the_file() {
        let m = PhotoMeta {
            make: Some("Apple".into()),
            model: Some("iPhone 15 Pro".into()),
            ..Default::default()
        };
        assert_eq!(classify_device(&m, "heic"), DeviceClass::Phone);

        let d = PhotoMeta {
            make: Some("DJI".into()),
            model: Some("Mavic 3".into()),
            ..Default::default()
        };
        assert_eq!(classify_device(&d, "jpg"), DeviceClass::Drone);

        let osmo = PhotoMeta {
            make: Some("DJI".into()),
            model: Some("Osmo Action 4".into()),
            ..Default::default()
        };
        assert_eq!(classify_device(&osmo, "mp4"), DeviceClass::ActionCam);

        let cam = PhotoMeta {
            make: Some("Panasonic".into()),
            model: Some("DC-S5".into()),
            ..Default::default()
        };
        assert_eq!(classify_device(&cam, "rw2"), DeviceClass::Camera);

        // 没有 EXIF 的 RAW 只能来自相机；普通 jpg 无法判断时归「其他」。
        assert_eq!(
            classify_device(&PhotoMeta::default(), "rw2"),
            DeviceClass::Camera
        );
        assert_eq!(
            classify_device(&PhotoMeta::default(), "jpg"),
            DeviceClass::Other
        );

        // 两个令牌必须是不同维度。
        let ctx = Ctx {
            meta: &cam,
            when: when(),
            ext: "jpg",
            place: None,
            fallback: FallbackViz::KeepOriginal,
        };
        assert_eq!(render_token(Token::DeviceType, &ctx).unwrap(), "相机");
        assert_eq!(render_token(Token::FileType, &ctx).unwrap(), "image");
    }

    #[test]
    fn fallback_controls_the_missing_device_layer() {
        let m = PhotoMeta::default();
        let base = |fallback| Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: None,
            fallback,
        };
        let tokens = [Token::Device, Token::Year, Token::MonthDay];

        let keep = render_path(
            &tokens,
            "{original}",
            "a.jpg",
            &base(FallbackViz::KeepOriginal),
        );
        assert_eq!(keep.to_string_lossy(), r"未知设备\2025\1224\a.jpg");

        let omit = render_path(
            &tokens,
            "{original}",
            "a.jpg",
            &base(FallbackViz::NoDeviceDir),
        );
        assert_eq!(omit.to_string_lossy(), r"2025\1224\a.jpg");

        let uncat = render_path(
            &tokens,
            "{original}",
            "a.jpg",
            &base(FallbackViz::Uncategorized),
        );
        assert_eq!(uncat.to_string_lossy(), r"未分类\2025\1224\a.jpg");
    }

    #[test]
    fn adjacent_duplicate_layers_are_collapsed() {
        // 「未分类」占位与某个令牌恰好同名时，不能连出两层。
        let m = PhotoMeta::default();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: None,
            fallback: FallbackViz::Uncategorized,
        };
        let p = render_path(
            &[Token::Device, Token::Device, Token::Year],
            "{original}",
            "a.jpg",
            &ctx,
        );
        assert_eq!(p.to_string_lossy(), r"未分类\2025\a.jpg");
    }

    #[test]
    fn unknown_device_uses_placeholder() {
        let m = PhotoMeta::default();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: None,
            fallback: FallbackViz::KeepOriginal,
        };
        assert_eq!(render_token(Token::Device, &ctx).unwrap(), UNKNOWN_DEVICE);
    }

    fn hangzhou() -> Place {
        Place {
            country: Some("中国".into()),
            province: Some("浙江省".into()),
            city: Some("杭州市".into()),
            district: Some("西湖区".into()),
        }
    }

    #[test]
    fn place_tokens_are_omitted_when_absent() {
        let m = meta_panasonic();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: None,
            fallback: FallbackViz::KeepOriginal,
        };
        for tok in [
            Token::Country,
            Token::Province,
            Token::State,
            Token::City,
            Token::District,
            Token::Location,
        ] {
            assert_eq!(render_token(tok, &ctx), None, "{tok:?} 应整层省略");
        }
    }

    #[test]
    fn place_tokens_render_each_level() {
        let m = meta_panasonic();
        let p = hangzhou();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: Some(&p),
            fallback: FallbackViz::KeepOriginal,
        };
        assert_eq!(render_token(Token::Country, &ctx).unwrap(), "中国");
        assert_eq!(render_token(Token::Province, &ctx).unwrap(), "浙江省");
        // 州与省同源：同一份数据服务两套叫法。
        assert_eq!(render_token(Token::State, &ctx).unwrap(), "浙江省");
        assert_eq!(render_token(Token::City, &ctx).unwrap(), "杭州市");
        assert_eq!(render_token(Token::District, &ctx).unwrap(), "西湖区");
        assert_eq!(render_token(Token::Location, &ctx).unwrap(), "西湖区");
    }

    #[test]
    fn location_falls_back_to_the_finest_available() {
        let m = meta_panasonic();
        let p = Place {
            country: Some("日本".into()),
            city: Some("京都市".into()),
            ..Default::default()
        };
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: Some(&p),
            fallback: FallbackViz::KeepOriginal,
        };
        // 没有区 → 用市；没有省/州 → 该层仍省略。
        assert_eq!(render_token(Token::Location, &ctx).unwrap(), "京都市");
        assert_eq!(render_token(Token::Province, &ctx), None);
        assert_eq!(render_token(Token::District, &ctx), None);
    }

    #[test]
    fn place_tokens_drop_missing_levels_from_path() {
        let m = meta_panasonic();
        let p = Place {
            country: Some("美国".into()),
            province: Some("加州".into()),
            ..Default::default()
        };
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: Some(&p),
            fallback: FallbackViz::KeepOriginal,
        };
        let path = render_path(
            &[Token::Country, Token::State, Token::City, Token::Year],
            "{original}",
            "IMG_1.jpg",
            &ctx,
        );
        // 没有城市：这一层消失，不会留下空目录或占位名。
        assert_eq!(path.to_string_lossy(), "美国\\加州\\2025\\IMG_1.jpg");
    }

    #[test]
    fn all_place_tokens_are_recognised_as_place() {
        for tok in [
            Token::Country,
            Token::Province,
            Token::State,
            Token::City,
            Token::District,
            Token::Location,
        ] {
            assert!(tok.is_place());
        }
        assert!(!Token::Device.is_place());
        assert!(!Token::Year.is_place());
    }

    #[test]
    fn sanitizes_illegal_chars() {
        assert_eq!(sanitize_segment("a/b:c*d"), "a_b_c_d");
    }

    #[test]
    fn sanitizes_reserved_names() {
        assert_eq!(sanitize_segment("CON"), "_CON");
        assert_eq!(sanitize_segment("con.txt"), "_con.txt");
        assert_eq!(sanitize_segment("CONSOLE"), "CONSOLE");
    }

    #[test]
    fn sanitizes_trailing_dots_and_empty() {
        assert_eq!(sanitize_segment("abc..."), "abc");
        assert_eq!(sanitize_segment("   "), "_");
    }

    #[test]
    fn file_kind_classification() {
        assert_eq!(classify_ext("rw2"), FileKind::Raw);
        assert_eq!(classify_ext("JPG"), FileKind::Image);
        assert_eq!(classify_ext("mp4"), FileKind::Video);
        assert_eq!(classify_ext("txt"), FileKind::Other);
    }

    #[test]
    fn composes_atoms_and_literals_inside_one_directory() {
        let m = meta_panasonic();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "rw2",
            place: None,
            fallback: FallbackViz::KeepOriginal,
        };
        let dirs = ["{device}", "{yyyy}", "{yyyy}-{MM}-{dd}"];
        let path = render_path(&dirs, "{HH}{mm}{ss}_{stem}.{ext}", "P1020443.RW2", &ctx);
        let expected = std::path::PathBuf::from("DC-S5")
            .join("2025")
            .join("2025-12-24")
            .join("150311_P1020443.RW2");
        assert_eq!(path, expected);
    }

    #[test]
    fn missing_atom_omits_the_whole_composed_directory() {
        let m = meta_panasonic();
        let place = Place {
            province: Some("浙江省".into()),
            ..Default::default()
        };
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: Some(&place),
            fallback: FallbackViz::KeepOriginal,
        };
        let path = render_path(
            &["{province}-{city}", "{yyyy}"],
            "{original}",
            "IMG_1.jpg",
            &ctx,
        );
        assert_eq!(path, std::path::PathBuf::from("2025").join("IMG_1.jpg"));
    }

    #[test]
    fn filename_shares_metadata_atoms_and_preserves_extension() {
        let m = meta_panasonic();
        let place = hangzhou();
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "rw2",
            place: Some(&place),
            fallback: FallbackViz::KeepOriginal,
        };
        let name = render_filename(
            "{device}_{location}_{yyyy}{MM}{dd}_{HH}{mm}{ss}_{stem}",
            "P1020443.RW2",
            &ctx,
        );
        assert_eq!(name, "DC-S5_西湖区_20251224_150311_P1020443.RW2");
        assert_eq!(
            render_filename("{yyyyMMdd}_{HHmmss}_{original}", "IMG_1.jpg", &ctx),
            "20251224_150311_IMG_1.jpg"
        );
    }

    #[test]
    fn automatic_extension_ignores_dots_in_name_parts() {
        let m = meta_panasonic();
        let place = Place {
            city: Some("St. Louis".into()),
            ..Default::default()
        };
        let ctx = Ctx {
            meta: &m,
            when: when(),
            ext: "jpg",
            place: Some(&place),
            fallback: FallbackViz::KeepOriginal,
        };
        assert_eq!(render_filename("v1.2_{stem}", "A.jpg", &ctx), "v1.2_A.jpg");
        assert_eq!(
            render_filename("{city}_{stem}", "A.jpg", &ctx),
            "St. Louis_A.jpg"
        );
        assert_eq!(render_filename("{stem}.jpg", "A.jpg", &ctx), "A.jpg");
    }

    #[test]
    fn parser_expands_legacy_macros_and_rejects_invalid_scopes() {
        assert_eq!(
            template_tokens("{yyyyMMdd}_{HHmmss}", TemplateScope::Filename).unwrap(),
            vec![
                Token::Year,
                Token::Month,
                Token::Day,
                Token::Hour,
                Token::Minute,
                Token::Second,
            ]
        );
        assert!(parse_template("{stem}", TemplateScope::Directory).is_err());
        assert!(parse_template("{unknown}", TemplateScope::Filename).is_err());
        assert!(parse_template("{yyyy}/{MM}", TemplateScope::Directory).is_err());
        assert!(parse_template("{yyyy", TemplateScope::Directory).is_err());
    }
}
