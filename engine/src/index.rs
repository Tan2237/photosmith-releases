//! 增量索引。用 SQLite 记住上一次扫描的结果，二次扫描只处理变化的文件。
//!
//! 表结构刻意保持扁平：一条记录就是「某个路径在某个时刻看到的元数据」。

use std::path::Path;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;
use crate::layout::Place;
use crate::meta::PhotoMeta;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;

CREATE TABLE IF NOT EXISTS files (
    path        TEXT PRIMARY KEY,
    size        INTEGER NOT NULL,
    mtime       INTEGER NOT NULL,   -- unix 秒
    captured    INTEGER,            -- unix 秒，EXIF 拍摄时间
    from_exif   INTEGER NOT NULL DEFAULT 0,
    model       TEXT,
    make        TEXT,
    width       INTEGER,
    height      INTEGER,
    lat         REAL,   -- WGS-84 纬度
    lon         REAL,   -- WGS-84 经度
    content_hash TEXT,              -- blake3 十六进制，按需计算
    exif_checked INTEGER NOT NULL DEFAULT 0,  -- 是否已尝试解析过 EXIF
    seen_at     INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_files_size ON files(size);
CREATE INDEX IF NOT EXISTS idx_files_hash ON files(content_hash);

CREATE TABLE IF NOT EXISTS bulk (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- 反查地名的结果缓存。坐标按 0.01° 聚簇做键，同一景点只查一次。
CREATE TABLE IF NOT EXISTS places (
    key      TEXT PRIMARY KEY,
    source   TEXT NOT NULL,
    country  TEXT,
    province TEXT,
    city     TEXT,
    district TEXT,
    seen_at  INTEGER NOT NULL
);
"#;

/// 缓存里的一条记录。
#[derive(Debug, Clone, PartialEq)]
pub struct CachedFile {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    pub meta: PhotoMeta,
    pub content_hash: Option<String>,
    /// 是否已尝试过 EXIF 解析。
    ///
    /// 没有这个标志的话，「无 EXIF 的文件」每次扫描都要重读一遍 ——
    /// 云盘上一个 400 文件的目录要 42 秒，其中大部分是无 EXIF 的截图。
    pub exif_checked: bool,
}

pub struct Index {
    conn: Connection,
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        Self::migrate(&conn)?;
        Ok(Self { conn })
    }

    /// 老索引没有 lat/lon 列。`CREATE TABLE IF NOT EXISTS` 不会补列，
    /// 所以单独加一次；列已存在时 SQLite 报 duplicate column，忽略即可。
    fn migrate(conn: &Connection) -> Result<()> {
        for col in ["lat REAL", "lon REAL"] {
            let _ = conn.execute(&format!("ALTER TABLE files ADD COLUMN {col}"), []);
        }
        Ok(())
    }

    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// 查缓存。`(size, mtime)` 都没变才认为命中。
    pub fn get(&self, path: &str, size: u64, mtime: i64) -> Result<Option<CachedFile>> {
        let row = self
            .conn
            .query_row(
                "SELECT size, mtime, captured, from_exif, model, make, width, height,
                        lat, lon, content_hash, exif_checked
                 FROM files WHERE path = ?1",
                params![path],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<i64>>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                        r.get::<_, Option<f64>>(8)?,
                        r.get::<_, Option<f64>>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, i64>(11)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            c_size,
            c_mtime,
            captured,
            from_exif,
            model,
            make,
            w,
            h,
            lat,
            lon,
            hash,
            checked,
        )) = row
        else {
            return Ok(None);
        };

        // 大小或修改时间变了就视为未命中，需要重新读 EXIF。
        if c_size as u64 != size || c_mtime != mtime {
            return Ok(None);
        }

        Ok(Some(CachedFile {
            path: path.to_string(),
            size,
            mtime,
            meta: PhotoMeta {
                captured: captured.and_then(|s| DateTime::from_timestamp(s, 0)),
                model,
                make,
                width: w.map(|v| v as u32),
                height: h.map(|v| v as u32),
                from_exif: from_exif != 0,
                gps: match (lat, lon) {
                    (Some(lat), Some(lon)) => Some(crate::meta::GeoPoint { lat, lon }),
                    _ => None,
                },
            },
            content_hash: hash,
            exif_checked: checked != 0,
        }))
    }

    pub fn put(&self, f: &CachedFile) -> Result<()> {
        self.conn.execute(
            "INSERT INTO files
             (path, size, mtime, captured, from_exif, model, make, width, height,
              lat, lon, content_hash, exif_checked, seen_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(path) DO UPDATE SET
               size=excluded.size, mtime=excluded.mtime, captured=excluded.captured,
               from_exif=excluded.from_exif, model=excluded.model, make=excluded.make,
               width=excluded.width, height=excluded.height,
               lat=excluded.lat, lon=excluded.lon,
               content_hash=COALESCE(excluded.content_hash, files.content_hash),
               exif_checked=excluded.exif_checked,
               seen_at=excluded.seen_at",
            params![
                f.path,
                f.size as i64,
                f.mtime,
                f.meta.captured.map(|d| d.timestamp()),
                f.meta.from_exif as i64,
                f.meta.model,
                f.meta.make,
                f.meta.width.map(|v| v as i64),
                f.meta.height.map(|v| v as i64),
                f.meta.gps.map(|g| g.lat),
                f.meta.gps.map(|g| g.lon),
                f.content_hash,
                f.exif_checked as i64,
                Utc::now().timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn set_hash(&self, path: &str, hash: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE files SET content_hash = ?1 WHERE path = ?2",
            params![hash, path],
        )?;
        Ok(())
    }

    pub fn get_hash(&self, path: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT content_hash FROM files WHERE path = ?1",
                params![path],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// 查一个坐标格子已缓存的地名。
    pub fn place_get(&self, key: &str) -> Result<Option<Place>> {
        let row = self
            .conn
            .query_row(
                "SELECT country, province, city, district FROM places WHERE key = ?1",
                params![key],
                |r| {
                    Ok(Place {
                        country: r.get::<_, Option<String>>(0)?,
                        province: r.get::<_, Option<String>>(1)?,
                        city: r.get::<_, Option<String>>(2)?,
                        district: r.get::<_, Option<String>>(3)?,
                    })
                },
            )
            .optional()?;
        Ok(row.filter(|p| !p.is_empty()))
    }

    /// 记住一个坐标格子的地名。空结果也要记：说明查过了但没有地名，
    /// 下次扫描不必再为一个查不到的地方付费。
    pub fn place_put(&self, key: &str, source: &str, p: &Place) -> Result<()> {
        self.conn.execute(
            "INSERT INTO places (key, source, country, province, city, district, seen_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(key) DO UPDATE SET
               source=excluded.source, country=excluded.country, province=excluded.province,
               city=excluded.city, district=excluded.district, seen_at=excluded.seen_at",
            params![
                key,
                source,
                p.country,
                p.province,
                p.city,
                p.district,
                Utc::now().timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn place_count(&self) -> Result<u64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM places", [], |r| r.get::<_, i64>(0))?
            as u64)
    }

    /// 删除一批已不存在的路径。
    pub fn prune_missing(&self, seen: &[String]) -> Result<usize> {
        if seen.is_empty() {
            let n = self.conn.execute("DELETE FROM files", [])?;
            return Ok(n);
        }
        let mut stmt = self.conn.prepare("SELECT path FROM files")?;
        let all: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
        let seen_set: std::collections::HashSet<&String> = seen.iter().collect();
        let mut removed = 0;
        for p in all {
            if !seen_set.contains(&p) {
                self.conn
                    .execute("DELETE FROM files WHERE path = ?1", params![p])?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub fn count(&self) -> Result<u64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get::<_, i64>(0))? as u64)
    }

    pub fn set_bulk(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO bulk (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_bulk(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM bulk WHERE key = ?1", params![key], |r| {
                r.get::<_, String>(0)
            })
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> PhotoMeta {
        PhotoMeta {
            captured: DateTime::from_timestamp(1_766_540_591, 0),
            model: Some("DC-S5".into()),
            make: Some("Panasonic".into()),
            width: Some(6000),
            height: Some(4000),
            from_exif: true,
            gps: None,
        }
    }

    #[test]
    fn place_cache_roundtrips_and_ignores_empty() {
        let idx = Index::open_memory().unwrap();
        let p = Place {
            country: Some("中国".into()),
            province: Some("浙江省".into()),
            city: Some("杭州市".into()),
            district: None,
        };
        idx.place_put("30.25,120.16", "online", &p).unwrap();
        let hit = idx.place_get("30.25,120.16").unwrap().unwrap();
        assert_eq!(hit.city.as_deref(), Some("杭州市"));
        assert_eq!(hit.district, None);

        // 空结果也要落库，但读出来当作「没有」。
        idx.place_put("1.00,1.00", "online", &Place::default())
            .unwrap();
        assert!(idx.place_get("1.00,1.00").unwrap().is_none());
        assert_eq!(idx.place_count().unwrap(), 2);
    }

    #[test]
    fn gps_roundtrips_through_index() {
        let idx = Index::open_memory().unwrap();
        let mut m = meta();
        m.gps = Some(crate::meta::GeoPoint {
            lat: 30.2512,
            lon: 120.1641,
        });
        idx.put(&CachedFile {
            path: "x".into(),
            size: 1,
            mtime: 1,
            meta: m,
            content_hash: None,
            exif_checked: true,
        })
        .unwrap();

        let hit = idx.get("x", 1, 1).unwrap().unwrap();
        let gps = hit.meta.gps.expect("GPS 应能从索引里读回来");
        assert!((gps.lat - 30.2512).abs() < 1e-9);
        assert!((gps.lon - 120.1641).abs() < 1e-9);
    }

    #[test]
    fn old_index_without_gps_columns_is_migrated() {
        // 模拟老版本建的库：没有 lat/lon 列。
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE files (path TEXT PRIMARY KEY, size INTEGER NOT NULL,
                 mtime INTEGER NOT NULL, captured INTEGER, from_exif INTEGER NOT NULL DEFAULT 0,
                 model TEXT, make TEXT, width INTEGER, height INTEGER,
                 content_hash TEXT, exif_checked INTEGER NOT NULL DEFAULT 0,
                 seen_at INTEGER NOT NULL);",
        )
        .unwrap();
        Index::migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO files (path,size,mtime,lat,lon,seen_at) VALUES ('a',1,1,30.0,120.0,0)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn roundtrip_and_cache_hit() {
        let idx = Index::open_memory().unwrap();
        let f = CachedFile {
            path: "H:\\a\\b.jpg".into(),
            size: 100,
            mtime: 42,
            meta: meta(),
            content_hash: None,
            exif_checked: true,
        };
        idx.put(&f).unwrap();

        let hit = idx.get("H:\\a\\b.jpg", 100, 42).unwrap().unwrap();
        assert_eq!(hit.meta.model.as_deref(), Some("DC-S5"));
        assert!(hit.meta.from_exif);
        assert_eq!(hit.meta.width, Some(6000));
    }

    #[test]
    fn size_change_invalidates() {
        let idx = Index::open_memory().unwrap();
        idx.put(&CachedFile {
            path: "x".into(),
            size: 100,
            mtime: 42,
            meta: meta(),
            content_hash: None,
            exif_checked: true,
        })
        .unwrap();
        assert!(idx.get("x", 101, 42).unwrap().is_none());
    }

    #[test]
    fn mtime_change_invalidates() {
        let idx = Index::open_memory().unwrap();
        idx.put(&CachedFile {
            path: "x".into(),
            size: 100,
            mtime: 42,
            meta: meta(),
            content_hash: None,
            exif_checked: true,
        })
        .unwrap();
        assert!(idx.get("x", 100, 43).unwrap().is_none());
    }

    #[test]
    fn hash_updates_preserved_on_put() {
        let idx = Index::open_memory().unwrap();
        idx.put(&CachedFile {
            path: "x".into(),
            size: 1,
            mtime: 1,
            meta: PhotoMeta::default(),
            content_hash: None,
            exif_checked: true,
        })
        .unwrap();
        idx.set_hash("x", "abc").unwrap();
        // 再 put 一次（hash 传 None）不应抹掉已有哈希
        idx.put(&CachedFile {
            path: "x".into(),
            size: 1,
            mtime: 1,
            meta: PhotoMeta::default(),
            content_hash: None,
            exif_checked: true,
        })
        .unwrap();
        assert_eq!(idx.get_hash("x").unwrap().as_deref(), Some("abc"));
    }

    #[test]
    fn no_exif_files_are_still_cache_hits() {
        let idx = Index::open_memory().unwrap();
        idx.put(&CachedFile {
            path: "screenshot.jpg".into(),
            size: 1,
            mtime: 1,
            meta: PhotoMeta::default(), // 完全没有 EXIF
            content_hash: None,
            exif_checked: true,
        })
        .unwrap();

        let hit = idx
            .get("screenshot.jpg", 1, 1)
            .unwrap()
            .expect("应命中缓存");
        assert!(hit.exif_checked);
        assert!(hit.meta.captured.is_none());
    }

    #[test]
    fn unchecked_entries_are_distinguishable() {
        let idx = Index::open_memory().unwrap();
        idx.put(&CachedFile {
            path: "x.jpg".into(),
            size: 1,
            mtime: 1,
            meta: PhotoMeta::default(),
            content_hash: None,
            exif_checked: false,
        })
        .unwrap();
        let hit = idx.get("x.jpg", 1, 1).unwrap().unwrap();
        assert!(!hit.exif_checked, "没试过的要能区分出来");
    }

    #[test]
    fn prune_removes_absent_paths() {
        let idx = Index::open_memory().unwrap();
        for p in ["a", "b", "c"] {
            idx.put(&CachedFile {
                path: p.into(),
                size: 1,
                mtime: 1,
                meta: PhotoMeta::default(),
                content_hash: None,
                exif_checked: true,
            })
            .unwrap();
        }
        let removed = idx
            .prune_missing(&["a".to_string(), "c".to_string()])
            .unwrap();
        assert_eq!(removed, 1);
        assert_eq!(idx.count().unwrap(), 2);
    }
}
