//! 每屏、每张图片的取景偏移（1.17.0）。
//!
//! ## 它解决什么
//!
//! 播放页预览上的「实际屏幕显示范围」框可以拖动/滚轮调整：这只是在 Fill
//! 裁切时选择**看源图的哪一块**，不修改原图文件。
//! 用户要求记住这个位置：重扫图库、重载播放列表、重启程序后都还在。
//!
//! ## 为什么单独一个文件
//!
//! 偏移量既不写进播放列表（换列表、删列表、重排都会动它，而且一个列表给两块屏
//! 共用，偏移却是按「屏幕 + 图片」的），也不写进图库索引 JSONL（重扫会整篇重写
//! 索引，偏移不该成为扫描缓存的一部分）。因此放在 `data/image-offsets.json`，
//! 与 `playback-state.json`、`window-state.json` 同属运行时状态。
//!
//! 键是「显示器名 + 归一化后的图片路径」：显示器名大小写不敏感比较，路径走
//! `exclude::normalize`（统一 `/`、去 `\\?\`、全小写），与索引比较同一口径。
//! 偏移量存归一化值：`0.5` 是居中，`0` 是靠左/靠上，`1` 是靠右/靠下。
//!
//! 文件损坏/读不出来只记 warn 并当空表——一份坏掉的偏移文件绝不能让播放起不来。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::library::exclude::normalize;
use crate::config::write_atomic;

const FORMAT_VERSION: u32 = 1;

/// 一张图在某块屏上的取景偏移。
///
/// x / y 都在 `[0, 1]`：0.5 = 居中（默认）。只有在 Fill 且图片与屏幕比例不同、
/// 有溢出量时它才改变画面；其余情况下窗口被夹在 [0,1] 内，极端值等价于贴边。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageOffset {
    pub x: f64,
    pub y: f64,
}

impl Default for ImageOffset {
    fn default() -> Self {
        ImageOffset { x: 0.5, y: 0.5 }
    }
}

impl ImageOffset {
    pub fn new(x: f64, y: f64) -> ImageOffset {
        ImageOffset { x, y }.clamped()
    }

    /// 夹进 `[0, 1]`，并把 NaN / 无穷当成居中。
    pub fn clamped(self) -> ImageOffset {
        fn clamp_one(value: f64) -> f64 {
            if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.5
            }
        }
        ImageOffset {
            x: clamp_one(self.x),
            y: clamp_one(self.y),
        }
    }

    pub fn is_center(&self) -> bool {
        (self.x - 0.5).abs() < 1e-9 && (self.y - 0.5).abs() < 1e-9
    }
}

/// 源图在 Fill 模式下被屏幕看到的区域（以源图像素为单位）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

/// 计算 Fill 裁切下屏幕实际看到的源图范围。
///
/// 与 `image_prep` 里两条裁切路径同一套算式：先把源图等比放大到覆盖目标，
/// 再把溢出的部分按偏移量分配。偏移 0.5 时就是居中裁切。
///
/// 比例本身一致（没有溢出）时返回整张源图；任何维度为 0 时返回 `None`。
pub fn visible_rect(
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
    offset: ImageOffset,
) -> Option<ViewRect> {
    if source_width == 0 || source_height == 0 || target_width == 0 || target_height == 0 {
        return None;
    }
    let sw = source_width as f64;
    let sh = source_height as f64;
    let tw = target_width as f64;
    let th = target_height as f64;
    let offset = offset.clamped();

    // 在源图像素空间里算目标长宽比对应的视口。
    let target_aspect = tw / th;
    let source_aspect = sw / sh;
    if source_aspect > target_aspect {
        // 源图更宽：高度占满，左右可动。
        let width = sh * target_aspect;
        let free = (sw - width).max(0.0);
        Some(ViewRect {
            left: free * offset.x,
            top: 0.0,
            width,
            height: sh,
        })
    } else {
        // 源图更高：宽度占满，上下可动。
        let height = sw / target_aspect;
        let free = (sh - height).max(0.0);
        Some(ViewRect {
            left: 0.0,
            top: free * offset.y,
            width: sw,
            height,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OffsetFile {
    version: u32,
    /// 显示器名（小写）→ 归一化路径 → 偏移。
    #[serde(default)]
    offsets: BTreeMap<String, BTreeMap<String, ImageOffset>>,
}

impl Default for OffsetFile {
    fn default() -> Self {
        OffsetFile {
            version: FORMAT_VERSION,
            offsets: BTreeMap::new(),
        }
    }
}

/// 偏移量的内存缓存 + 落盘。
///
/// 与 `config::Settings` 一样用 `Mutex` 保护；几乎所有调用都是读（每次换纸
/// 查一次），写只发生在用户滚轮调位与点 Reset 之后。
pub struct OffsetStore {
    path: Mutex<Option<PathBuf>>,
    entries: Mutex<BTreeMap<String, BTreeMap<String, ImageOffset>>>,
}

impl Default for OffsetStore {
    fn default() -> Self {
        OffsetStore::new()
    }
}

impl OffsetStore {
    /// 空表（还没绑定文件路径）。测试或尚未初始化数据目录时使用。
    pub fn new() -> OffsetStore {
        OffsetStore {
            path: Mutex::new(None),
            entries: Mutex::new(BTreeMap::new()),
        }
    }

    /// 绑定文件并立刻读入已有偏移。
    pub fn attach(&self, path: PathBuf) {
        let entries = load_entries(&path);
        *self.path.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
        *self.entries.lock().unwrap_or_else(|e| e.into_inner()) = entries;
    }

    /// 取某屏某图的偏移；没有记录时返回居中。
    pub fn get(&self, monitor: &str, image_path: &str) -> ImageOffset {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .get(&monitor_key(monitor))
            .and_then(|by_path| by_path.get(&normalize(image_path)))
            .copied()
            .unwrap_or_default()
    }

    /// 设置并立即落盘。返回夹紧后的值。
    pub fn set(&self, monitor: &str, image_path: &str, offset: ImageOffset) -> Result<ImageOffset, String> {
        let offset = offset.clamped();
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries
                .entry(monitor_key(monitor))
                .or_default()
                .insert(normalize(image_path), offset);
        }
        self.save()?;
        Ok(offset)
    }

    /// 删除**某块屏**上这张图的偏移记录（Reset 按钮用），返回是否真的删掉了一条。
    ///
    /// 只删「这块屏 + 这张图」这一条：别的屏幕对同一张图各自调的取景不受影响。
    /// 删完立即落盘；下一张/别的图没有记录时就是居中。
    pub fn reset(&self, monitor: &str, image_path: &str) -> bool {
        let key = monitor_key(monitor);
        let target = normalize(image_path);
        let mut removed = false;
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(by_path) = entries.get_mut(&key) {
                removed = by_path.remove(&target).is_some();
                if by_path.is_empty() {
                    entries.remove(&key);
                }
            }
        }
        if removed {
            let _ = self.save();
        }
        removed
    }

    /// 当前所有记录的条数（测试用）。
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|by_path| by_path.len())
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn save(&self) -> Result<(), String> {
        let path = self
            .path
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(path) = path else {
            // 还没有数据目录（单元测试）：只在内存里生效。
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建偏移文件目录失败 {}：{e}", parent.display()))?;
        }
        let file = OffsetFile {
            version: FORMAT_VERSION,
            offsets: self.entries.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        };
        let text = serde_json::to_string_pretty(&file)
            .map_err(|e| format!("序列化取景偏移失败：{e}"))?;
        write_atomic(&path, &text).map_err(|e| e.to_string())
    }
}

fn monitor_key(monitor: &str) -> String {
    monitor.trim().to_ascii_lowercase()
}

fn load_entries(path: &Path) -> BTreeMap<String, BTreeMap<String, ImageOffset>> {
    let Ok(text) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    match serde_json::from_str::<OffsetFile>(&text) {
        Ok(file) if file.version == FORMAT_VERSION => {
            let mut cleaned = BTreeMap::new();
            for (monitor, by_path) in file.offsets {
                let mut paths = BTreeMap::new();
                for (image, offset) in by_path {
                    paths.insert(normalize(&image), offset.clamped());
                }
                if !paths.is_empty() {
                    cleaned.insert(monitor_key(&monitor), paths);
                }
            }
            cleaned
        }
        Ok(other) => {
            log::warn!(
                "取景偏移文件版本不认识（{}，期望 {}），按空表处理：{}",
                other.version,
                FORMAT_VERSION,
                path.display()
            );
            BTreeMap::new()
        }
        Err(error) => {
            log::warn!("读取取景偏移失败（{}）：{error}，按空表处理", path.display());
            BTreeMap::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("wwp-offset-{tag}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir.join("image-offsets.json")
    }

    #[test]
    fn offset_persists_and_round_trips_across_reload() {
        let path = temp_file("roundtrip");
        let store = OffsetStore::new();
        store.attach(path.clone());
        assert_eq!(store.get(r"\\.\DISPLAY1", r"D:\Pics\a.jpg"), ImageOffset::default());

        let saved = store
            .set(r"\\.\DISPLAY1", r"D:\Pics\a.jpg", ImageOffset { x: 0.2, y: 0.8 })
            .unwrap();
        assert_eq!(saved, ImageOffset { x: 0.2, y: 0.8 });

        // 重新读盘（模拟重启）还查得到；路径大小写与分隔符不同也查得到。
        let reloaded = OffsetStore::new();
        reloaded.attach(path.clone());
        assert_eq!(
            reloaded.get(r"\\.\display1", "d:/pics/A.JPG"),
            ImageOffset { x: 0.2, y: 0.8 }
        );
        // 不同屏幕各自独立。
        assert_eq!(
            reloaded.get(r"\\.\DISPLAY2", r"D:\Pics\a.jpg"),
            ImageOffset::default()
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn offset_is_clamped_and_bad_values_center() {
        let store = OffsetStore::new();
        let saved = store
            .set("M", "p", ImageOffset { x: -3.0, y: 9.0 })
            .unwrap();
        assert_eq!(saved, ImageOffset { x: 0.0, y: 1.0 });
        assert_eq!(ImageOffset::new(f64::NAN, f64::INFINITY), ImageOffset::default());
    }

    #[test]
    fn bad_json_is_treated_as_empty_not_a_crash() {
        let path = temp_file("bad");
        fs::write(&path, "{ 这不是 json").unwrap();
        let store = OffsetStore::new();
        store.attach(path.clone());
        assert_eq!(store.get("M", "p"), ImageOffset::default());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn unknown_version_is_treated_as_empty() {
        let path = temp_file("version");
        fs::write(&path, r#"{"version": 99, "offsets": {}}"#).unwrap();
        let store = OffsetStore::new();
        store.attach(path.clone());
        assert_eq!(store.get("M", "p"), ImageOffset::default());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reset_clears_only_that_screen_and_image_and_persists() {
        let path = temp_file("reset");
        let store = OffsetStore::new();
        store.attach(path.clone());
        store.set("M1", r"D:\Pics\a.jpg", ImageOffset { x: 0.1, y: 0.5 }).unwrap();
        store.set("M2", r"D:\Pics\a.jpg", ImageOffset { x: 0.9, y: 0.5 }).unwrap();
        store.set("M1", r"D:\Pics\b.jpg", ImageOffset { x: 0.3, y: 0.5 }).unwrap();

        assert!(store.reset("M1", "d:/pics/A.JPG"));
        assert!(!store.reset("M1", "d:/pics/A.JPG"), "已经删掉后再按一次是空操作");
        assert_eq!(store.get("M1", r"D:\Pics\a.jpg"), ImageOffset::default());
        assert_eq!(
            store.get("M2", r"D:\Pics\a.jpg"),
            ImageOffset { x: 0.9, y: 0.5 },
            "别的屏幕对同一张图的偏移不受影响"
        );
        assert_eq!(
            store.get("M1", r"D:\Pics\b.jpg"),
            ImageOffset { x: 0.3, y: 0.5 }
        );

        // 重新读盘：删除也必须已经落盘。
        let reloaded = OffsetStore::new();
        reloaded.attach(path.clone());
        assert_eq!(reloaded.get("M1", r"D:\Pics\a.jpg"), ImageOffset::default());
        assert_eq!(
            reloaded.get("M2", r"D:\Pics\a.jpg"),
            ImageOffset { x: 0.9, y: 0.5 }
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn visible_rect_matches_center_and_extremes_for_wider_image() {
        // 300x100 的图放进 100x100 的屏：视口宽 100、高 100，左右各 100 的余量。
        let center = visible_rect(300, 100, 100, 100, ImageOffset::default()).unwrap();
        assert!((center.width - 100.0).abs() < 1e-9);
        assert!((center.height - 100.0).abs() < 1e-9);
        assert!((center.left - 100.0).abs() < 1e-9);
        assert_eq!(center.top, 0.0);

        let left = visible_rect(300, 100, 100, 100, ImageOffset { x: 0.0, y: 0.5 }).unwrap();
        assert!((left.left - 0.0).abs() < 1e-9);
        let right = visible_rect(300, 100, 100, 100, ImageOffset { x: 1.0, y: 0.5 }).unwrap();
        assert!((right.left - 200.0).abs() < 1e-9);
    }

    #[test]
    fn visible_rect_matches_vertical_overflow_for_taller_image() {
        // 100x300 放进 100x100：上下各 100 余量。
        let top = visible_rect(100, 300, 100, 100, ImageOffset { x: 0.5, y: 0.0 }).unwrap();
        assert_eq!(top.left, 0.0);
        assert!((top.top - 0.0).abs() < 1e-9);
        let bottom = visible_rect(100, 300, 100, 100, ImageOffset { x: 0.5, y: 1.0 }).unwrap();
        assert!((bottom.top - 200.0).abs() < 1e-9);
    }
}
