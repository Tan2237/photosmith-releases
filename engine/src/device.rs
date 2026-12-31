//! 设备多路加权识别。用户规则优先，内置证据用于解释与冲突消解。

use std::path::Path;

use crate::config::DeviceRule;
use crate::layout::{classify_device, DeviceClass};
use crate::meta::PhotoMeta;

#[derive(Debug, Clone, serde::Serialize)]
pub struct DeviceDecision {
    pub class: DeviceClass,
    pub confidence: f32,
    pub evidence: Vec<String>,
}

pub struct DeviceClassifier {
    user_rules: Vec<(regex::Regex, DeviceClass, String)>,
}

impl DeviceClassifier {
    pub fn new(rules: &[DeviceRule]) -> Result<Self, regex::Error> {
        let mut user_rules = Vec::with_capacity(rules.len());
        for rule in rules {
            let regex = regex::RegexBuilder::new(&rule.matcher)
                .case_insensitive(true)
                .build()?;
            user_rules.push((regex, rule.class, rule.matcher.clone()));
        }
        Ok(Self { user_rules })
    }

    pub fn classify(
        &self,
        meta: &PhotoMeta,
        ext: &str,
        path: &Path,
        volume_label: &str,
    ) -> DeviceDecision {
        let path_text = path.display().to_string();
        let name_for_match = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let exif = format!(
            "{} {}",
            meta.make.as_deref().unwrap_or(""),
            meta.model.as_deref().unwrap_or("")
        );
        for (regex, class, matcher) in &self.user_rules {
            if regex.is_match(name_for_match)
                || regex.is_match(&path_text)
                || regex.is_match(&exif)
                || regex.is_match(volume_label)
            {
                return DeviceDecision {
                    class: *class,
                    confidence: 1.0,
                    evidence: vec![format!("用户规则: {matcher}")],
                };
            }
        }

        let mut scores = [0i32; 5];
        let mut notes: [Vec<String>; 5] = Default::default();
        let base = classify_device(meta, ext);
        match base {
            // 明确的 EXIF 证据必须强于文件名、路径、卷标等外围猜测的累计分。
            DeviceClass::ActionCam => add(
                &mut scores,
                &mut notes,
                base,
                200,
                "EXIF 品牌/型号命中运动相机",
            ),
            DeviceClass::Drone => add(
                &mut scores,
                &mut notes,
                base,
                160,
                "EXIF 品牌/型号命中无人机",
            ),
            DeviceClass::Phone => add(&mut scores, &mut notes, base, 160, "EXIF 品牌/型号命中手机"),
            DeviceClass::Camera if meta.make.is_some() || meta.model.is_some() => {
                add(&mut scores, &mut notes, base, 140, "EXIF 含相机品牌或型号")
            }
            DeviceClass::Camera => add(&mut scores, &mut notes, base, 60, "RAW 扩展名"),
            DeviceClass::Other => {}
        }

        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        if name.starts_with("dji_") {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::Drone,
                70,
                "文件名 DJI_ 前缀",
            );
        }
        if name.starts_with("gopr") || name.starts_with("gpx") || name.contains("osmo_action") {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::ActionCam,
                80,
                "文件名命中运动相机前缀",
            );
        }
        if name.starts_with("pxl_") || name.starts_with("img_e") || name.starts_with("screenshot") {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::Phone,
                55,
                "文件名命中手机导出模式",
            );
        }
        if path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("DCIM"))
        {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::Camera,
                30,
                "路径含 DCIM 目录",
            );
        }
        if path_text.to_lowercase().contains("dji") {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::Drone,
                25,
                "路径含 DJI",
            );
        }

        let volume = volume_label.to_lowercase();
        if ["iphone", "android", "手机"]
            .iter()
            .any(|k| volume.contains(k))
        {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::Phone,
                45,
                "卷标命中手机",
            );
        } else if ["dji", "mavic", "drone"].iter().any(|k| volume.contains(k)) {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::Drone,
                45,
                "卷标命中无人机",
            );
        } else if ["eos", "nikon", "canon", "sony", "dcim", "camera"]
            .iter()
            .any(|k| volume.contains(k))
        {
            add(
                &mut scores,
                &mut notes,
                DeviceClass::Camera,
                45,
                "卷标命中相机",
            );
        }

        const CLASSES: [DeviceClass; 5] = [
            DeviceClass::Camera,
            DeviceClass::Phone,
            DeviceClass::Drone,
            DeviceClass::ActionCam,
            DeviceClass::Other,
        ];
        let mut best = 0usize;
        for i in 1..5 {
            if scores[i] > scores[best] {
                best = i;
            }
        }
        if scores[best] == 0 {
            return DeviceDecision {
                class: DeviceClass::Other,
                confidence: 0.0,
                evidence: vec!["没有可用的设备证据".into()],
            };
        }
        let second = (0..5)
            .filter(|i| *i != best)
            .map(|i| scores[i])
            .max()
            .unwrap_or(0);
        let strength = (scores[best] as f32 / 100.0).clamp(0.25, 0.98);
        let dominance = if second == 0 {
            1.0
        } else {
            0.6 + 0.4 * (scores[best] - second) as f32 / scores[best] as f32
        };
        let mut evidence = std::mem::take(&mut notes[best]);
        if second > 0 {
            if let Some(i) = (0..5).find(|i| *i != best && scores[*i] == second) {
                evidence.push(format!("冲突证据: {} +{second}", CLASSES[i].as_str()));
            }
        }
        DeviceDecision {
            class: CLASSES[best],
            confidence: (strength * dominance).clamp(0.2, 0.99),
            evidence,
        }
    }
}

fn add(
    scores: &mut [i32; 5],
    notes: &mut [Vec<String>; 5],
    class: DeviceClass,
    points: i32,
    note: &str,
) {
    let i = match class {
        DeviceClass::Camera => 0,
        DeviceClass::Phone => 1,
        DeviceClass::Drone => 2,
        DeviceClass::ActionCam => 3,
        DeviceClass::Other => 4,
    };
    scores[i] += points;
    notes[i].push(format!("{note} +{points}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_rule_overrides_builtin_and_is_explainable() {
        let rules = vec![DeviceRule {
            matcher: "^IMG_[0-9]+".into(),
            class: DeviceClass::Phone,
        }];
        let classifier = DeviceClassifier::new(&rules).unwrap();
        let meta = PhotoMeta {
            make: Some("Panasonic".into()),
            model: Some("DC-S5".into()),
            ..Default::default()
        };
        let d = classifier.classify(&meta, "jpg", Path::new("IMG_0001.jpg"), "");
        assert_eq!(d.class, DeviceClass::Phone);
        assert_eq!(d.confidence, 1.0);
        assert!(d.evidence[0].contains("用户规则"));
    }

    #[test]
    fn filename_and_directory_work_without_exif() {
        let classifier = DeviceClassifier::new(&[]).unwrap();
        let d = classifier.classify(&PhotoMeta::default(), "jpg", Path::new("DJI_0001.jpg"), "");
        assert_eq!(d.class, DeviceClass::Drone);
        let c = classifier.classify(
            &PhotoMeta::default(),
            "jpg",
            Path::new("DCIM/100MEDIA/IMG_0001.jpg"),
            "",
        );
        assert_eq!(c.class, DeviceClass::Camera);
        assert!(c.confidence > 0.0);
    }

    #[test]
    fn action_camera_wins_over_generic_dji_evidence() {
        let classifier = DeviceClassifier::new(&[]).unwrap();
        let meta = PhotoMeta {
            make: Some("DJI".into()),
            model: Some("Osmo Action 4".into()),
            ..Default::default()
        };
        let d = classifier.classify(&meta, "mp4", Path::new("DJI/DJI_0001.mp4"), "DJI");
        assert_eq!(d.class, DeviceClass::ActionCam);
        assert!(d.evidence.iter().any(|e| e.contains("冲突证据")));
    }
}
