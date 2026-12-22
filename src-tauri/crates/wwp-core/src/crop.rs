//! 物理裁剪一张图库里的图片（1.17.0 的 Crop 弹窗）。
//!
//! ## 和预览框拖动不是一回事
//!
//! - 预览框拖动/滚轮只改 `data/image-offsets.json` 里的取景偏移，**原图不动**；
//! - 这里的 `crop_file` 是真正的物理裁剪：按给定像素矩形裁掉其余部分，写回
//!   **原路径原文件名**（用户明确要求文件名不变）。
//!
//! ## 质量与备份（用户 2026-12 的选择）
//!
//! - **PNG / BMP**：无损格式，裁剪后重新编码是像素级无损的；
//! - **WebP**：image crate 只支持无损编码，因此裁剪结果按无损 WebP 写回
//!   （解码后的像素不损失；即便原图是有损 WebP，也不会再叠加一次有损压缩）；
//! - **JPEG**：本身是有损格式，裁剪边缘通常切在 8×8/16×16 压缩块中间，
//!   只能解码后重编码；用质量 100 把额外损失降到最低（不是数学上无损）。
//! - 覆盖前先把原图移进**软件回收站**（`data/trash/`，与「删除当前壁纸」同一套
//!   条目格式），需要时可在回收站页找到它；原图移动后写裁剪结果失败会尝试放回。
//!
//! 写入走"同目录临时文件 + 改名"：中途失败不会留下半截图片。

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use image::{ImageFormat, RgbImage};
use serde::Serialize;

use crate::base64;
use crate::image_prep;
use crate::library::probe::{probe_file, Probe};
use crate::trash::Trash;

/// 裁剪矩形（已按 EXIF 方向摆正后的像素坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// 裁剪弹窗用的预览图：data URL + 源图（摆正后）的像素尺寸。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CropPreview {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
}

/// 裁剪结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CropReport {
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// 写出的内容格式（jpeg / png / bmp / webp）。
    pub format: String,
    /// 原图在软件回收站里的条目 id（可据此找到备份）。
    pub backup_id: String,
}

/// 裁剪预览图长边上限。够看清细节与拖动取景，又不至于传几 MB base64。
const PREVIEW_MAX_EDGE: u32 = 1400;
/// 裁剪预览 JPEG 质量。
const PREVIEW_QUALITY: u8 = 86;

/// 生成裁剪弹窗用的预览图（已按 EXIF 方向摆正，返回源图逻辑尺寸）。
pub fn preview(source: &Path) -> Result<CropPreview, String> {
    if !source.is_file() {
        return Err(format!("文件不存在或不可用：{}", source.display()));
    }
    let orientation = match probe_file(source) {
        Probe::Sized { orientation, .. } => orientation,
        other => return Err(format!("读不出图片尺寸：{other:?}")),
    };
    let image = image_prep::load_with_orientation(source, orientation).map_err(|e| e.to_string())?;
    let (width, height) = image.dimensions();
    let scaled = image::DynamicImage::ImageRgb8(image).thumbnail(PREVIEW_MAX_EDGE, PREVIEW_MAX_EDGE);

    let mut buffer = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut buffer);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, PREVIEW_QUALITY)
            .encode_image(&scaled)
            .map_err(|e| format!("裁剪预览编码失败：{e}"))?;
    }
    Ok(CropPreview {
        data_url: format!("data:image/jpeg;base64,{}", base64::encode(&buffer)),
        width,
        height,
    })
}

/// 按 `rect` 物理裁剪 `source`，结果写回原路径原文件名；原图先移进软件回收站。
pub fn crop_file(source: &Path, rect: CropRect, trash_root: &Path) -> Result<CropReport, String> {
    if !source.is_file() {
        return Err(format!("文件不存在或不可用：{}", source.display()));
    }
    if rect.width == 0 || rect.height == 0 {
        return Err("裁剪区域宽高必须大于 0".to_string());
    }

    let format = detect_format(source)?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Bmp | ImageFormat::WebP
    ) {
        return Err(format!("这种图片格式不支持裁剪：{format:?}"));
    }

    let orientation = match probe_file(source) {
        Probe::Sized { orientation, .. } => orientation,
        other => return Err(format!("读不出图片尺寸：{other:?}")),
    };
    let image = image_prep::load_with_orientation(source, orientation).map_err(|e| e.to_string())?;
    let (image_width, image_height) = image.dimensions();
    let right = rect.x.checked_add(rect.width);
    let bottom = rect.y.checked_add(rect.height);
    if right.map_or(true, |right| right > image_width)
        || bottom.map_or(true, |bottom| bottom > image_height)
    {
        return Err(format!(
            "裁剪区域超出图片范围：图 {}×{}，框 ({},{}) {}×{}",
            image_width, image_height, rect.x, rect.y, rect.width, rect.height
        ));
    }

    let cropped = image::imageops::crop_imm(&image, rect.x, rect.y, rect.width, rect.height)
        .to_image();
    drop(image);

    // 先备份原图进软件回收站——之后任何一步失败都能从那里找回。
    let trash = Trash::new(trash_root);
    let stored = trash.store(source)?;

    let temp = temp_path(source);
    let write_result = encode_to(&cropped, format, &temp)
        .and_then(|()| {
            std::fs::rename(&temp, source).map_err(|e| {
                format!("替换原图失败（{}）：{e}", source.display())
            })
        });
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        // 尝试把原图放回原位置（原路径此时不存在，会精确恢复到原地）。
        let restored = trash.restore(&stored.id).is_ok();
        return Err(format!(
            "写入裁剪结果失败：{error}{}",
            if restored {
                "；原图已放回原位置".to_string()
            } else {
                format!(
                    "；原图仍在软件回收站（条目 {}），可在回收站页恢复",
                    stored.id
                )
            }
        ));
    }

    let format_name = match format {
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Png => "png",
        ImageFormat::Bmp => "bmp",
        ImageFormat::WebP => "webp",
        _ => "unknown",
    };
    log::info!(
        "已物理裁剪 {}：{}×{} -> {}×{}（框 ({},{}) {}×{}），原图已备份到软件回收站（{}）",
        source.display(),
        image_width,
        image_height,
        rect.width,
        rect.height,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        stored.id
    );
    Ok(CropReport {
        path: source.display().to_string(),
        width: rect.width,
        height: rect.height,
        format: format_name.to_string(),
        backup_id: stored.id,
    })
}

fn detect_format(source: &Path) -> Result<ImageFormat, String> {
    let reader = image::ImageReader::open(source)
        .map_err(|e| format!("打开图片失败 {}：{e}", source.display()))?
        .with_guessed_format()
        .map_err(|e| format!("判定图片格式失败 {}：{e}", source.display()))?;
    reader
        .format()
        .ok_or_else(|| format!("认不出这张图片的格式：{}", source.display()))
}

fn temp_path(source: &Path) -> PathBuf {
    let name = source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".to_string());
    source.with_file_name(format!(".{name}.wwp-crop.tmp"))
}

fn encode_to(image: &RgbImage, format: ImageFormat, destination: &Path) -> Result<(), String> {
    match format {
        ImageFormat::Png | ImageFormat::Bmp => image
            .save_with_format(destination, format)
            .map_err(|e| format!("编码图片失败：{e}")),
        ImageFormat::Jpeg => {
            let file = File::create(destination)
                .map_err(|e| format!("创建临时文件失败 {}：{e}", destination.display()))?;
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                BufWriter::new(file),
                100,
            );
            encoder
                .encode_image(image)
                .map_err(|e| format!("编码 JPEG 失败：{e}"))
        }
        ImageFormat::WebP => {
            let file = File::create(destination)
                .map_err(|e| format!("创建临时文件失败 {}：{e}", destination.display()))?;
            let encoder = image::codecs::webp::WebPEncoder::new_lossless(BufWriter::new(file));
            encoder
                .encode(
                    image.as_raw(),
                    image.width(),
                    image.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| format!("编码 WebP 失败：{e}"))
        }
        other => Err(format!("这种图片格式不支持裁剪：{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("wwp-crop-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn quadrant_image(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let left = x < w / 2;
            let top = y < h / 2;
            match (left, top) {
                (true, true) => image::Rgb([255, 0, 0]),
                (false, true) => image::Rgb([0, 255, 0]),
                (true, false) => image::Rgb([0, 0, 255]),
                (false, false) => image::Rgb([255, 255, 0]),
            }
        })
    }

    #[test]
    fn cropping_png_is_pixel_lossless_and_writes_same_path() {
        let dir = temp_dir("png");
        let source = dir.join("pic.png");
        quadrant_image(100, 100)
            .save_with_format(&source, ImageFormat::Png)
            .unwrap();
        let trash_root = dir.join("trash");

        let report = crop_file(
            &source,
            CropRect { x: 25, y: 25, width: 50, height: 50 },
            &trash_root,
        )
        .unwrap();
        assert_eq!((report.width, report.height), (50, 50));
        assert_eq!(report.format, "png");
        assert_eq!(report.path, source.display().to_string());

        // 原路径原文件名还在，内容是新裁剪的 50×50（四角各取到原图四个象限）。
        let cropped = image::open(&source).unwrap().to_rgb8();
        assert_eq!(cropped.dimensions(), (50, 50));
        assert_eq!(cropped.get_pixel(2, 2).0, [255, 0, 0]);
        assert_eq!(cropped.get_pixel(47, 2).0, [0, 255, 0]);
        assert_eq!(cropped.get_pixel(2, 47).0, [0, 0, 255]);
        assert_eq!(cropped.get_pixel(47, 47).0, [255, 255, 0]);

        // 原图已完整移进软件回收站，可按原位置恢复。
        let trash = Trash::new(&trash_root);
        let items = trash.items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, report.backup_id);
        assert_eq!(items[0].name, "pic.png");
        let backup = image::open(&items[0].file).unwrap();
        assert_eq!(backup.dimensions(), (100, 100));
        // 不留临时文件。
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cropping_jpeg_keeps_format_and_dimensions() {
        let dir = temp_dir("jpeg");
        let source = dir.join("pic.jpg");
        let mut buf = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92)
            .encode_image(&quadrant_image(200, 100))
            .unwrap();
        std::fs::write(&source, &buf).unwrap();
        let trash_root = dir.join("trash");

        let report = crop_file(
            &source,
            CropRect { x: 20, y: 10, width: 90, height: 80 },
            &trash_root,
        )
        .unwrap();
        assert_eq!(report.format, "jpeg");
        let out = image::open(&source).unwrap();
        assert_eq!(out.dimensions(), (90, 80));
        // 左上角仍是左上象限（红色）。
        let pixel = out.to_rgb8().get_pixel(5, 5).0;
        assert!(pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60, "实际 {pixel:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn out_of_bounds_crop_is_rejected_without_touching_the_file() {
        let dir = temp_dir("bounds");
        let source = dir.join("pic.png");
        quadrant_image(60, 40)
            .save_with_format(&source, ImageFormat::Png)
            .unwrap();
        let before = std::fs::read(&source).unwrap();
        let trash_root = dir.join("trash");

        let error = crop_file(
            &source,
            CropRect { x: 30, y: 0, width: 40, height: 10 },
            &trash_root,
        )
        .unwrap_err();
        assert!(error.contains("超出"), "错误应说清越界：{error}");
        assert_eq!(std::fs::read(&source).unwrap(), before, "原文件一个字节都不该动");
        assert!(!trash_root.exists() || Trash::new(&trash_root).items().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_returns_data_url_and_logical_dimensions() {
        let dir = temp_dir("preview");
        let source = dir.join("pic.png");
        quadrant_image(300, 200)
            .save_with_format(&source, ImageFormat::Png)
            .unwrap();
        let preview = preview(&source).unwrap();
        assert_eq!((preview.width, preview.height), (300, 200));
        assert!(preview.data_url.starts_with("data:image/jpeg;base64,"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}