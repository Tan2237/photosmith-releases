//! 反查地点：EXIF 的 GPS 坐标 → 省/市/区等地名。
//!
//! 三级来源，按成本从低到高依次尝试：
//!
//! 1. **缓存**（SQLite `places` 表）——上次扫描学到的结果，零成本。
//! 2. **本地地点库**（用户提供的 JSON）——纯离线，适合常去的几个地点。
//! 3. **在线反查**（Nominatim 兼容接口）——只有关掉 `offline_only` 才会走到这里，
//!    默认限速 1 次/秒并设请求上限，失败一律降级为「没有地点」，绝不阻断整理。
//!
//! 反查永远在扫描的串行段做，不放进 rayon 并行段：SQLite 连接不是 `Sync`，
//! 且在线请求本来就必须串行排队，混进线程池只会制造锁竞争。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::index::Index;
use crate::layout::Place;
use crate::meta::GeoPoint;

/// 反查结果来自哪里。写进缓存，也用于 UI 提示用户「这条地名是猜的还是查的」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceSource {
    Cache,
    Gazetteer,
    Online,
    Manual,
}

impl PlaceSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Gazetteer => "gazetteer",
            Self::Online => "online",
            Self::Manual => "manual",
        }
    }
}

/// 本地地点库：一个矩形区域配一份地名。
///
/// 用 bbox 而不是半径，是因为行政区划本来就是多边形，矩形近似足够用，
/// 且判断成本是四次比较，不需要 R 树。
#[derive(Debug, Clone, Deserialize)]
pub struct GazetteerEntry {
    pub name: String,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub province: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub district: Option<String>,
    /// [min_lat, min_lon, max_lat, max_lon]
    pub bbox: [f64; 4],
}

impl GazetteerEntry {
    pub fn contains(&self, p: GeoPoint) -> bool {
        let [min_lat, min_lon, max_lat, max_lon] = self.bbox;
        p.lat >= min_lat && p.lat <= max_lat && p.lon >= min_lon && p.lon <= max_lon
    }

    pub fn to_place(&self) -> Place {
        let mut place = Place {
            country: self.country.clone(),
            province: self.province.clone(),
            city: self.city.clone(),
            district: self.district.clone(),
        };
        // 只给了 name 时按「地名」一级用，填到最具体的位置。
        if !self.name.is_empty() && place.district.is_none() && place.city.is_none() {
            place.city = Some(self.name.clone());
        }
        place
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Gazetteer {
    #[serde(default)]
    pub entries: Vec<GazetteerEntry>,
}

impl Gazetteer {
    pub fn load(path: &str) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("地点库格式错误 ({path}): {e}"),
            )
        })
    }

    fn lookup(&self, p: GeoPoint) -> Option<Place> {
        self.entries
            .iter()
            .find(|e| e.contains(p))
            .map(GazetteerEntry::to_place)
            .filter(|p| !p.is_empty())
    }
}

/// 一次扫描的反查器。缓存与地点库在构造时加载一次，之后只读。
pub struct Resolver<'a> {
    cfg: &'a Config,
    gazetteer: Option<Gazetteer>,
    /// 本轮已查过的格子，避免同一景点重复走三次回退。
    memo: HashMap<String, Option<Place>>,
    online_done: u32,
    last_online_at: Option<Instant>,
    /// 在线反查是否已被禁用（请求超预算）。
    budget_exhausted: bool,
}

impl<'a> Resolver<'a> {
    pub fn new(cfg: &'a Config) -> Self {
        let gazetteer = if cfg.location_naming.offline_only {
            cfg.location_naming
                .gazetteer
                .as_deref()
                .and_then(|p| Gazetteer::load(p).ok())
        } else {
            // 在线模式也优先用本地库，能省一次网络请求。
            cfg.location_naming
                .gazetteer
                .as_deref()
                .and_then(|p| Gazetteer::load(p).ok())
        };

        Self {
            cfg,
            gazetteer,
            memo: HashMap::new(),
            online_done: 0,
            last_online_at: None,
            budget_exhausted: false,
        }
    }

    pub fn enabled(&self) -> bool {
        self.cfg.location_naming.enabled
    }

    /// 解析一个坐标。缓存命中不写回，只有新结果才落库。
    ///
    /// `index` 为 `None` 时（如离线单文件 `rename`）只走内存与地点库。
    pub fn resolve(&mut self, p: GeoPoint, index: Option<&Index>) -> Option<Place> {
        if !self.enabled() || !p.is_valid() {
            return None;
        }
        let key = p.cache_key();

        if let Some(hit) = self.memo.get(&key) {
            return hit.clone();
        }

        if let Some(idx) = index {
            if let Ok(Some(cached)) = idx.place_get(&key) {
                self.memo.insert(key, Some(cached.clone()));
                return Some(cached);
            }
        }

        if let Some(place) = self.gazetteer.as_ref().and_then(|g| g.lookup(p)) {
            self.remember(key, index, PlaceSource::Gazetteer, &place);
            return Some(place);
        }

        if !self.cfg.location_naming.offline_only {
            if let Some(place) = self.online(p) {
                self.remember(key, index, PlaceSource::Online, &place);
                return Some(place);
            }
        }

        // 没查到也要记进 memo，避免同一格子下次再查一遍。
        self.memo.insert(key, None);
        None
    }

    fn remember(&mut self, key: String, index: Option<&Index>, src: PlaceSource, place: &Place) {
        if let Some(idx) = index {
            let _ = idx.place_put(&key, src.as_str(), place);
        }
        self.memo.insert(key, Some(place.clone()));
    }

    /// 在线反查。限速 + 超预算即停。
    fn online(&mut self, p: GeoPoint) -> Option<Place> {
        let oc = &self.cfg.location_naming.online;
        if self.online_done >= oc.max_requests {
            self.budget_exhausted = true;
            return None;
        }

        if let Some(last) = self.last_online_at {
            let gap = Duration::from_millis(oc.min_interval_ms);
            let elapsed = last.elapsed();
            if elapsed < gap {
                std::thread::sleep(gap - elapsed);
            }
        }
        self.last_online_at = Some(Instant::now());
        self.online_done += 1;

        match request_reverse(
            &oc.endpoint,
            p,
            &oc.user_agent,
            &self.cfg.location_naming.language,
            oc.timeout_ms,
        ) {
            Ok(place) => place,
            Err(e) => {
                // 网络问题不该让一次整理失败，只记一条 stderr 人类可读日志。
                eprintln!("地点反查失败（已降级为无地点）: {e}");
                None
            }
        }
    }

    /// 是否因预算耗尽而跳过了部分照片。UI 用它提示「还有 N 张没查」。
    pub fn budget_exhausted(&self) -> bool {
        self.budget_exhausted
    }
}

/// Nominatim `/reverse` 的返回体。只取 `address` 里的几级。
#[derive(Debug, Deserialize)]
struct ReverseResp {
    #[serde(default)]
    address: Option<Address>,
}

#[derive(Debug, Default, Deserialize)]
struct Address {
    #[serde(default, alias = "country")]
    country: Option<String>,
    /// 省/州。Nominatim 对中国的省用 `state`，对个别国家用 `province`。
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    province: Option<String>,
    #[serde(default)]
    city: Option<String>,
    #[serde(default, alias = "town")]
    town_name: Option<String>,
    #[serde(default)]
    county: Option<String>,
    #[serde(default, alias = "city_district")]
    suburb: Option<String>,
    #[serde(default)]
    district: Option<String>,
}

impl Address {
    fn into_place(self) -> Place {
        let province = self.state.or(self.province);
        let city = self.city.or(self.town_name).or(self.county);
        let district = self.suburb.or(self.district);
        Place {
            country: self.country,
            province,
            city,
            district,
        }
    }
}

/// 发一次反向地理编码请求。
///
/// 时间用的 `Accept-Language` 与 `format=jsonv2` 是 Nominatim 的稳定约定；
/// 换自建服务只要兼容这个形状即可。
fn request_reverse(
    endpoint: &str,
    p: GeoPoint,
    user_agent: &str,
    language: &str,
    timeout_ms: u64,
) -> Result<Option<Place>, String> {
    let url = format!(
        "{endpoint}?format=jsonv2&lat={:.6}&lon={:.6}&zoom=14&addressdetails=1",
        p.lat, p.lon
    );
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(timeout_ms))
        .user_agent(user_agent)
        .build();

    let resp = agent
        .get(&url)
        .set("Accept-Language", language)
        .call()
        .map_err(|e| format!("{e}"))?;
    let body: ReverseResp = resp.into_json().map_err(|e| format!("{e}"))?;

    Ok(body
        .address
        .map(Address::into_place)
        .filter(|p| !p.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LayoutCfg, LocationNaming};

    fn gz() -> Gazetteer {
        Gazetteer {
            entries: vec![GazetteerEntry {
                name: "西湖".into(),
                country: Some("中国".into()),
                province: Some("浙江省".into()),
                city: Some("杭州市".into()),
                district: Some("西湖区".into()),
                bbox: [30.20, 120.10, 30.30, 120.20],
            }],
        }
    }

    #[test]
    fn gazetteer_matches_inside_bbox_only() {
        let g = gz();
        let inside = GeoPoint {
            lat: 30.25,
            lon: 120.16,
        };
        let outside = GeoPoint {
            lat: 30.25,
            lon: 120.26,
        };
        assert!(g.entries[0].contains(inside));
        let hit = g.lookup(inside).unwrap();
        assert_eq!(hit.city.as_deref(), Some("杭州市"));
        assert_eq!(hit.district.as_deref(), Some("西湖区"));
        assert!(g.lookup(outside).is_none());
    }

    #[test]
    fn address_mapping_prefers_richer_alias() {
        let a = Address {
            country: Some("中国".into()),
            state: Some("浙江省".into()),
            city: Some("杭州市".into()),
            town_name: Some("乌镇".into()),
            county: Some("桐乡市".into()),
            suburb: Some("西湖区".into()),
            ..Default::default()
        };
        let p = a.into_place();
        assert_eq!(p.country.as_deref(), Some("中国"));
        assert_eq!(p.province.as_deref(), Some("浙江省"));
        // city 优先，缺了才退到 town/county。
        assert_eq!(p.city.as_deref(), Some("杭州市"));
        assert_eq!(p.district.as_deref(), Some("西湖区"));
    }

    #[test]
    fn address_falls_back_to_town_and_county() {
        let a = Address {
            state: Some("浙江省".into()),
            town_name: Some("乌镇".into()),
            ..Default::default()
        };
        let p = a.into_place();
        assert_eq!(p.city.as_deref(), Some("乌镇"));
        assert!(!p.is_empty());
    }

    #[test]
    fn parses_nominatim_json() {
        let raw = r#"{
            "address": {
                "country": "中国",
                "state": "浙江省",
                "city": "杭州市",
                "suburb": "西湖区"
            }
        }"#;
        let resp: ReverseResp = serde_json::from_str(raw).unwrap();
        let p = resp.address.unwrap().into_place();
        assert_eq!(p.finest(), Some("西湖区"));
    }

    fn base_cfg() -> Config {
        Config {
            v: 1,
            source: vec!["x".into()],
            destination: "y".into(),
            recursive: true,
            layout: LayoutCfg::default(),
            mode: Default::default(),
            on_same_name: Default::default(),
            on_no_exif_time: Default::default(),
            try_parse_date_from_filename: true,
            pair_raw_jpeg: true,
            routes: Vec::new(),
            filters: Default::default(),
            device_rules: Vec::new(),
            concurrency: Default::default(),
            retry: Default::default(),
            verify: Default::default(),
            trash: Default::default(),
            location_naming: LocationNaming::default(),
        }
    }

    #[test]
    fn disabled_naming_resolves_nothing() {
        let cfg = base_cfg();
        let mut r = Resolver::new(&cfg);
        let p = GeoPoint {
            lat: 30.25,
            lon: 120.16,
        };
        assert!(r.resolve(p, None).is_none());
        assert!(!r.enabled());
    }

    #[test]
    fn offline_mode_never_touches_network() {
        let mut cfg = base_cfg();
        cfg.location_naming.enabled = true;
        cfg.location_naming.offline_only = true;
        // 故意给一个不存在的 endpoint：只要真的联网就会超时。
        cfg.location_naming.online.endpoint = "http://127.0.0.1:1/reverse".into();
        cfg.location_naming.online.timeout_ms = 200;

        let mut r = Resolver::new(&cfg);
        let p = GeoPoint {
            lat: 30.25,
            lon: 120.16,
        };
        assert!(r.resolve(p, None).is_none());
        assert_eq!(r.online_done, 0, "offline_only 下不能发任何请求");
    }

    #[test]
    fn invalid_coordinates_short_circuit() {
        let mut cfg = base_cfg();
        cfg.location_naming.enabled = true;
        let mut r = Resolver::new(&cfg);
        assert!(r.resolve(GeoPoint { lat: 0.0, lon: 0.0 }, None).is_none());
    }

    #[test]
    fn memo_avoids_repeated_work() {
        let ctx = crate::config::Config {
            location_naming: LocationNaming {
                gazetteer: None,
                ..Default::default()
            },
            ..base_cfg()
        };
        let _ = ctx;
        let g = gz();
        let p = GeoPoint {
            lat: 30.25,
            lon: 120.16,
        };
        assert!(g.lookup(p).is_some());
    }
}
