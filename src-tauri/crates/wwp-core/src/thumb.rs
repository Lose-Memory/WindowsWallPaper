//! 缩略图：把一张图压成小 JPEG，再编码成可以直接塞进 `<img src>` 的 data URL。
//!
//! ## 谁在用
//!
//! - **回收站相册**（`trash.rs`）：一条一张缩略图；
//! - **播放页的每屏预览**（「当前显示」与「下一张」）：显示这张壁纸长什么样。
//!
//! 两处要做的事完全一样，因此只有这一份实现。项目里已经吃过一次教训
//! （AGENTS §7.3）：同一件事写成两套，最后只有一半会跟着改。
//!
//! ## 为什么不让页面直接加载原图
//!
//! 图库里很多是 30 MP 的照片（本机最大的素材约 30 MP，解码一次要 400 MB 内存）。
//! 让 WebView 自己解码，一是慢、二是内存峰值很吓人；压成 360 px 的 JPEG 之后
//! 每张只有几十 KB。生成结果缓存在磁盘上，同一张图第二次是瞬时的。
//!
//! ## 缓存键里必须带"源文件的修改时间与大小"
//!
//! AGENTS §7.14 那条教训：只按"缓存比源文件新"判断复用，会在**换上一张更老的图**
//! 时复用上一张的产物（设置没错、代码没错，只有画面不对）。
//! 这里把"是哪一张源文件"直接编进缓存文件名（路径 + 大小 + 修改时间），
//! 换了图就一定换键，**不可能**复用错；反过来，键相同就意味着同一份内容，
//! 因此不再需要"时间戳比较"那一层判断。
//!
//! ## 缓存不会无限长大
//!
//! 播放页每次换纸都会产生一个新键。一张图几十 KB，但如果长年累月地播下去，
//! 几万个键就是几百 MB。因此写入新缓存之后会修剪一次目录（见 [`prune`]）：
//! 按修改时间留下最近用到的那些。修剪做得很保守——只在**真的生成了新图**之后
//! 才做，且目录不到上限时一个文件都不碰。

use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::base64;

/// 缩略图长边的最大像素数。
///
/// 360 是"看得清是什么"与"够小"之间的取值：卡片上的预览框实际只有一百多
/// 逻辑像素宽，360 已经足够清晰（高 DPI 屏上也不糊）。
pub const MAX_EDGE: u32 = 360;

/// 缩略图的 JPEG 质量。80 出头在"看得清"与"体积小"之间够用了。
pub const QUALITY: u8 = 82;

/// 缓存目录里允许多少个文件；超过 [`PRUNE_TO`] 就修剪。
pub const CACHE_LIMIT: usize = 600;

/// 修剪之后保留多少个（最近用到的）。
pub const PRUNE_TO: usize = 500;

/// 把一张图压成小 JPEG（不落盘、不编码 base64）。
///
/// ## 不再有像素上限（2.1.0 重写）
///
/// 旧做法是 `image::open` 先把整张原图完整解码进内存、再缩小：一亿像素就要
/// 按宽×高×4 字节占 400 MB 左右，所以原先设了 1 亿像素上限、超了直接拒绝。
/// 现在按格式选不同路径，**任何分辨率都不再拒绝**：
///
/// - **JPEG**：Windows 自带的 WIC 做缩放解码——直接按 1/2、1/4、1/8 档位只解出
///   需要的低频数据，不产生整张原图；
/// - **PNG**：`png` crate 逐行读，边读边按区域平均缩小，内存只跟"一行 + 缩略图"
///   成正比，与整张图多大无关；
/// - **BMP**：常见的未压缩 24/32 位图同样逐行读、边读边缩；
/// - **WebP 等其余格式**：仍走 `image` crate 整图解码（这些格式本身尺寸上限
///   远低于 JPEG/PNG），同样没有像素上限。
///
/// 失败时说清是**这张图的问题**（读不出尺寸 / 打不开），界面会把这句原样显示
/// 在预览框里——比一个空白框有用得多。
pub fn render(source: &Path) -> Result<Vec<u8>, String> {
    let format = sniff_format(source)?;
    let thumbnail = match format {
        image::ImageFormat::Jpeg => {
            prefer_specialized(decode_jpeg_scaled(source), "JPEG", source)?
        }
        image::ImageFormat::Png => prefer_specialized(decode_png_streaming(source), "PNG", source)?,
        image::ImageFormat::Bmp => prefer_specialized(decode_bmp_streaming(source), "BMP", source)?,
        _ => decode_with_image_crate(source)?,
    };
    encode_jpeg(&thumbnail)
}

/// 先试省内存的专用解码；不支持或失败时退回整图解码（`image` crate）。
///
/// 退回路径不再受 `image` 默认的 512 MB 分配上限约束：用户要的是"任何分辨率
/// 都能出缩略图"，而这条路径只用于 WebP 等专用路径没覆盖的格式。
fn prefer_specialized(
    primary: Result<image::RgbImage, String>,
    label: &str,
    source: &Path,
) -> Result<image::RgbImage, String> {
    match primary {
        Ok(image) => Ok(image),
        Err(reason) => {
            log::debug!(
                "{label} 专用缩略图解码不可用（{reason}），改用整图解码：{}",
                source.display()
            );
            decode_with_image_crate(source)
        }
    }
}

/// 读文件开头的几十字节判断格式。
///
/// 旧流程用 `image::image_dimensions` 先拿尺寸；现在解码器自己读头，这里只负责
/// 决定走哪条路。认不出来时说"读不出图片尺寸"，与旧的报错口径一致。
fn sniff_format(source: &Path) -> Result<image::ImageFormat, String> {
    let mut head = [0u8; 64];
    let mut file = File::open(source).map_err(|e| format!("打不开这张图：{e}"))?;
    let read = file
        .read(&mut head)
        .map_err(|e| format!("读不出图片尺寸（可能不是图片或已损坏）：{e}"))?;
    image::guess_format(&head[..read])
        .map_err(|e| format!("读不出图片尺寸（可能不是图片或已损坏）：{e}"))
}

/// 通用整图解码（WebP 等专用路径没覆盖的格式，以及专用路径失败时的退路）。
fn decode_with_image_crate(source: &Path) -> Result<image::RgbImage, String> {
    let mut reader = image::ImageReader::open(source)
        .map_err(|e| format!("打不开这张图：{e}"))?
        .with_guessed_format()
        .map_err(|e| format!("打不开这张图：{e}"))?;
    reader.no_limits();
    let image = reader
        .decode()
        .map_err(|e| format!("打不开这张图：{e}"))?;
    let (width, height) = (image.width(), image.height());
    let (target_width, target_height) = fit_within(width, height, MAX_EDGE);
    let thumb = if (target_width, target_height) == (width, height) {
        image
    } else {
        image.thumbnail(target_width, target_height)
    };
    Ok(thumb.to_rgb8())
}

/// 缩略图目标尺寸：长边不超过 `max_edge`，保持比例，绝不放大。
fn fit_within(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    let long_edge = width.max(height);
    if long_edge <= max_edge {
        return (width, height);
    }
    let ratio = max_edge as f64 / long_edge as f64;
    let target_width = ((width as f64 * ratio).round() as u32).clamp(1, max_edge);
    let target_height = ((height as f64 * ratio).round() as u32).clamp(1, max_edge);
    (target_width, target_height)
}

/// 把像素数据编码成 JPEG。
fn encode_jpeg(image: &image::RgbImage) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut buffer);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, QUALITY)
        .encode_image(image)
        .map_err(|e| format!("缩略图编码失败：{e}"))?;
    Ok(buffer)
}

/// 逐行输入时的像素排列。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowFormat {
    Gray,
    GrayAlpha,
    Rgb,
    Rgba,
    /// BMP 的 24 位行：蓝、绿、红。
    Bgr,
    /// BMP 的 32 位行：蓝、绿、红、保留字节。
    Bgrx,
}

impl RowFormat {
    fn stride(self) -> usize {
        match self {
            RowFormat::Gray => 1,
            RowFormat::GrayAlpha => 2,
            RowFormat::Rgb | RowFormat::Bgr => 3,
            RowFormat::Rgba | RowFormat::Bgrx => 4,
        }
    }
}

/// 边读边缩：把逐行送进来的大图按区域平均压成不超过 `max_edge` 的小图。
///
/// 内存只与**输出**（以及一行的列映射）成正比，与源图多大无关——这是 PNG/BMP
/// 不需要完整缓冲的关键。累加用整数，最后再四舍五入求平均；透明通道按旧行为
/// 直接丢弃（与 `DynamicImage::to_rgb8` 一致）。
struct AreaDownscaler {
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    /// 源列 x → 目标列 ox，预先算好，避免逐像素做除法。
    col_map: Vec<u32>,
    /// `dst_h × dst_w × 4`：R、G、B 累加和 + 写入该格的源像素个数。
    sums: Vec<u64>,
}

impl AreaDownscaler {
    fn new(src_width: u32, src_height: u32, max_edge: u32) -> Self {
        let (dst_width, dst_height) = fit_within(src_width, src_height, max_edge);
        let mut col_map = Vec::with_capacity(src_width as usize);
        for x in 0..src_width {
            col_map.push(((x as u64 * dst_width as u64) / src_width as u64) as u32);
        }
        Self {
            src_width,
            src_height,
            dst_width,
            dst_height,
            col_map,
            sums: vec![0u64; dst_width as usize * dst_height as usize * 4],
        }
    }

    fn feed_row(&mut self, y: u32, row: &[u8], format: RowFormat) {
        if y >= self.src_height || self.dst_width == 0 || self.dst_height == 0 {
            return;
        }
        let oy = ((y as u64 * self.dst_height as u64) / self.src_height as u64) as usize;
        let row_base = oy * self.dst_width as usize * 4;
        let stride = format.stride();
        let source_pixels = (row.len() / stride).min(self.src_width as usize);

        // 把各通道映射成 RGB 后累加。按格式分开写循环，免得内层每次都 match。
        let mut add = |x: usize, r: u8, g: u8, b: u8| {
            let slot = row_base + self.col_map[x] as usize * 4;
            self.sums[slot] += r as u64;
            self.sums[slot + 1] += g as u64;
            self.sums[slot + 2] += b as u64;
            self.sums[slot + 3] += 1;
        };
        match format {
            RowFormat::Gray => {
                for x in 0..source_pixels {
                    let v = row[x];
                    add(x, v, v, v);
                }
            }
            RowFormat::GrayAlpha => {
                for x in 0..source_pixels {
                    let v = row[x * 2];
                    add(x, v, v, v);
                }
            }
            RowFormat::Rgb => {
                for x in 0..source_pixels {
                    let i = x * 3;
                    add(x, row[i], row[i + 1], row[i + 2]);
                }
            }
            RowFormat::Rgba => {
                for x in 0..source_pixels {
                    let i = x * 4;
                    add(x, row[i], row[i + 1], row[i + 2]);
                }
            }
            RowFormat::Bgr => {
                for x in 0..source_pixels {
                    let i = x * 3;
                    add(x, row[i + 2], row[i + 1], row[i]);
                }
            }
            RowFormat::Bgrx => {
                for x in 0..source_pixels {
                    let i = x * 4;
                    add(x, row[i + 2], row[i + 1], row[i]);
                }
            }
        }
    }

    fn finish(self) -> image::RgbImage {
        let mut out = vec![0u8; self.dst_width as usize * self.dst_height as usize * 3];
        for (index, pixels) in self.sums.chunks_exact(4).enumerate() {
            let count = pixels[3].max(1);
            let half = count / 2;
            out[index * 3] = ((pixels[0] + half) / count).min(255) as u8;
            out[index * 3 + 1] = ((pixels[1] + half) / count).min(255) as u8;
            out[index * 3 + 2] = ((pixels[2] + half) / count).min(255) as u8;
        }
        image::RgbImage::from_raw(self.dst_width, self.dst_height, out)
            .expect("输出缓冲按目标尺寸分配，长度必然吻合")
    }
}

/// PNG：逐行读、边读边缩小（不分配整张图）。
fn decode_png_streaming(source: &Path) -> Result<image::RgbImage, String> {
    let file = File::open(source).map_err(|e| format!("打不开这张图：{e}"))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("打不开这张图：{e}"))?;
    let (width, height) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if width == 0 || height == 0 {
        return Err("打不开这张图：图片尺寸为 0".into());
    }
    // Adam7 交错 PNG 的行不是按最终从上到下的顺序出来的；宁可退回整图解码，
    // 也不去猜顺序把图拼错（交错 PNG 很少见）。
    if reader.info().interlaced {
        return Err("交错 PNG 不逐行处理".into());
    }
    let (color, depth) = reader.output_color_type();
    if depth != png::BitDepth::Eight {
        return Err("PNG 输出不是 8 位".into());
    }
    let format = match color {
        png::ColorType::Grayscale => RowFormat::Gray,
        png::ColorType::GrayscaleAlpha => RowFormat::GrayAlpha,
        png::ColorType::Rgb => RowFormat::Rgb,
        png::ColorType::Rgba => RowFormat::Rgba,
        png::ColorType::Indexed => return Err("PNG 调色板没有展开".into()),
    };

    let mut scaler = AreaDownscaler::new(width, height, MAX_EDGE);
    let mut y = 0u32;
    while let Some(row) = reader
        .next_row()
        .map_err(|e| format!("打不开这张图：{e}"))?
    {
        scaler.feed_row(y, row.data(), format);
        y += 1;
    }
    if y != height {
        return Err(format!("PNG 数据只读到 {y} 行（共 {height} 行）"));
    }
    Ok(scaler.finish())
}

/// 常见 BMP（未压缩的 24/32 位）：逐行读、边读边缩小。
///
/// 其余情况（调色板、RLE 压缩、位域）返回原因，由调用方退回整图解码。
fn decode_bmp_streaming(source: &Path) -> Result<image::RgbImage, String> {
    let mut file = File::open(source).map_err(|e| format!("打不开这张图：{e}"))?;
    let mut header = [0u8; 54];
    file.read_exact(&mut header)
        .map_err(|e| format!("打不开这张图：{e}"))?;
    if &header[0..2] != b"BM" {
        return Err("不是 BMP".into());
    }
    let pixel_offset = u32::from_le_bytes(header[10..14].try_into().unwrap()) as u64;
    let dib_size = u32::from_le_bytes(header[14..18].try_into().unwrap());
    if dib_size < 40 {
        return Err("BMP 头太旧".into());
    }
    let width_i = i32::from_le_bytes(header[18..22].try_into().unwrap());
    let height_i = i32::from_le_bytes(header[22..26].try_into().unwrap());
    let planes = u16::from_le_bytes(header[26..28].try_into().unwrap());
    let bpp = u16::from_le_bytes(header[28..30].try_into().unwrap());
    let compression = u32::from_le_bytes(header[30..34].try_into().unwrap());
    if width_i <= 0
        || height_i == 0
        || planes != 1
        || compression != 0
        || (bpp != 24 && bpp != 32)
    {
        return Err("这个 BMP 不是逐行解码支持的未压缩 24/32 位格式".into());
    }
    let width = width_i as u32;
    let bottom_up = height_i > 0;
    let height = height_i.unsigned_abs();
    let stride = ((width as u64 * bpp as u64 + 31) / 32 * 4) as usize;
    let format = if bpp == 24 {
        RowFormat::Bgr
    } else {
        RowFormat::Bgrx
    };

    file.seek(SeekFrom::Start(pixel_offset))
        .map_err(|e| format!("打不开这张图：{e}"))?;
    let mut row = vec![0u8; stride];
    let mut scaler = AreaDownscaler::new(width, height, MAX_EDGE);
    for file_row in 0..height {
        file.read_exact(&mut row)
            .map_err(|e| format!("打不开这张图：{e}"))?;
        // 自下而上的 BMP（正高度）要把文件里的行倒过来对应到画面坐标。
        let y = if bottom_up {
            height - 1 - file_row
        } else {
            file_row
        };
        scaler.feed_row(y, &row, format);
    }
    Ok(scaler.finish())
}

#[cfg(windows)]
fn decode_jpeg_scaled(source: &Path) -> Result<image::RgbImage, String> {
    wic::decode_jpeg_scaled(source)
}

#[cfg(not(windows))]
fn decode_jpeg_scaled(_source: &Path) -> Result<image::RgbImage, String> {
    Err("非 Windows 平台没有 WIC".into())
}

/// Windows 自带的 WIC（Windows Imaging Component）缩放解码。
#[cfg(windows)]
mod wic {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat24bppBGR, IWICBitmapSourceTransform,
        IWICImagingFactory, WICBitmapTransformRotate0, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

    use super::{fit_within, MAX_EDGE};

    /// JPEG 的 DCT 缩放解码：WIC 的 JPEG 解码器原生支持 1/2、1/4、1/8 档，
    /// 只解出所需低频数据，避免按原始分辨率分配几百 MB 的像素缓冲。
    pub(super) fn decode_jpeg_scaled(source: &Path) -> Result<image::RgbImage, String> {
        let _com = crate::shell::ComGuard::new_mta();
        let wide: Vec<u16> = source
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: 以下为 WIC COM 调用；每个接口指针由 windows crate 的智能指针管理。
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC 工厂创建失败：{e}"))?;
            let decoder = factory
                .CreateDecoderFromFilename(
                    PCWSTR(wide.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .map_err(|e| format!("WIC 打不开文件：{e}"))?;
            let frame = decoder
                .GetFrame(0)
                .map_err(|e| format!("WIC 读取图像帧失败：{e}"))?;
            let (mut source_width, mut source_height) = (0u32, 0u32);
            frame
                .GetSize(&mut source_width, &mut source_height)
                .map_err(|e| format!("WIC 读不出尺寸：{e}"))?;
            if source_width == 0 || source_height == 0 {
                return Err("图片尺寸为 0".into());
            }

            let transform: IWICBitmapSourceTransform = frame
                .cast()
                .map_err(|e| format!("WIC 不支持缩放解码：{e}"))?;
            let (mut width, mut height) = fit_within(source_width, source_height, MAX_EDGE);
            transform
                .GetClosestSize(&mut width, &mut height)
                .map_err(|e| format!("WIC 取缩放尺寸失败：{e}"))?;
            if width == 0 || height == 0 {
                return Err("WIC 给出的缩放尺寸为 0".into());
            }
            log::debug!(
                "WIC 缩放解码：{source_width}×{source_height} → {width}×{height}（缩略图上限 {MAX_EDGE}）"
            );
            let stride = (width as usize)
                .checked_mul(3)
                .ok_or_else(|| "WIC 输出尺寸过大".to_string())?;
            let length = stride
                .checked_mul(height as usize)
                .ok_or_else(|| "WIC 输出尺寸过大".to_string())?;
            let mut buffer = vec![0u8; length];
            transform
                .CopyPixels(
                    std::ptr::null(),
                    width,
                    height,
                    &GUID_WICPixelFormat24bppBGR,
                    WICBitmapTransformRotate0,
                    stride as u32,
                    &mut buffer,
                )
                .map_err(|e| format!("WIC 解码失败：{e}"))?;

            // WIC 给的是 BGR；换成 RGB 再交给后面的缩放与 JPEG 编码。
            for pixel in buffer.chunks_exact_mut(3) {
                pixel.swap(0, 2);
            }
            let decoded = image::RgbImage::from_raw(width, height, buffer)
                .ok_or_else(|| "WIC 输出缓冲长度不符".to_string())?;
            let (target_width, target_height) = fit_within(width, height, MAX_EDGE);
            Ok(if (target_width, target_height) == (width, height) {
                decoded
            } else {
                // WIC 只有 1/2、1/4、1/8 档，最后一小步用现有的精确缩小。
                image::imageops::thumbnail(&decoded, target_width, target_height)
            })
        }
    }
}

/// 一个源文件的缓存键（16 个十六进制字符）。
///
/// 组成：规范化后的**路径** + 文件大小 + 修改时间。
/// 三者任一变化都会得到新键——这正是 §7.14 要的东西：
/// "换了输入"不能靠时间戳去猜，要直接写进键里。
///
/// 取不到元数据（文件不在、权限不够）时只用路径：那种情况下 `render` 会报错，
/// 键是什么已经不重要了。用 FNV-1a 而不是引入哈希库：这里只需要"同一输入永远
/// 同一串、不同输入几乎不撞车"，不涉及任何安全性质。
pub fn key_for(source: &Path) -> String {
    let mut seed = crate::library::exclude::normalize(&source.to_string_lossy());
    if let Ok(meta) = fs::metadata(source) {
        seed.push('|');
        seed.push_str(&meta.len().to_string());
        if let Ok(modified) = meta.modified() {
            if let Ok(since_epoch) = modified.duration_since(std::time::UNIX_EPOCH) {
                seed.push('|');
                seed.push_str(&since_epoch.as_nanos().to_string());
            }
        }
    }

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in seed.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// 某个文件的缩略图（data URL）。缓存目录 + 缓存键由调用方给。
///
/// `key` 必须**唯一标识源文件的那一份内容**（[`key_for`] 就是干这个的）。
/// 键相同即内容相同，因此这里只判断"缓存文件在不在、非空"，不再比时间戳。
///
/// 写缓存失败不影响结果：图已经压好了，这一份照样返回给界面，
/// 只是下一次还得再压一遍（记一条 warn 就够，不该因此让预览显示不出来）。
pub fn data_url(source: &Path, cache_dir: &Path, key: &str) -> Result<String, String> {
    let cache = cache_dir.join(format!("{key}.jpg"));

    let jpeg = match fs::read(&cache) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        _ => {
            let rendered = render(source)?;
            if let Err(error) = fs::create_dir_all(cache_dir) {
                log::warn!("无法创建缩略图缓存目录 {}：{error}", cache_dir.display());
            } else if let Err(error) = fs::write(&cache, &rendered) {
                log::warn!("写缩略图缓存失败 {}：{error}", cache.display());
            } else {
                prune(cache_dir);
            }
            rendered
        }
    };
    Ok(format!("data:image/jpeg;base64,{}", base64::encode(&jpeg)))
}

/// 为一个源文件生成缩略图（缓存键自动算）。播放页的壁纸预览走这条。
pub fn data_url_for(source: &Path, cache_dir: &Path) -> Result<String, String> {
    data_url(source, cache_dir, &key_for(source))
}

/// 修剪缓存目录：超过 [`CACHE_LIMIT`] 时按修改时间删到只剩 [`PRUNE_TO`] 个。
///
/// 只删 `.jpg`（本目录只放这个），删不动（被占用、权限）就跳过——
/// 缓存本来就可以随时丢，不值得为它报错。
///
/// 每次生成新缩略图之后调用一次：目录没到上限时它只做一次 `read_dir` 与
/// 一次计数，代价可以忽略；到了上限时删掉的也是"最久没用过"的那些。
pub fn prune(cache_dir: &Path) {
    let entries = match fs::read_dir(cache_dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jpg") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        files.push((modified, path));
    }

    if files.len() <= CACHE_LIMIT {
        return;
    }
    // 最旧的在前，删掉多出来的那些。
    files.sort_by_key(|(modified, _)| *modified);
    let remove = files.len() - PRUNE_TO;
    let mut removed = 0usize;
    for (_, path) in files.into_iter().take(remove) {
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    log::info!("缩略图缓存已修剪：删掉 {removed} 个（保留最近 {PRUNE_TO} 个）");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("wwp-thumb-{tag}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 写一张真 PNG（用 image 的编码器，免得手搓字节）。
    fn write_png(path: &Path, width: u32, height: u32) {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        image.save(path).unwrap();
    }

    #[test]
    fn a_rendered_thumbnail_is_a_real_jpeg() {
        let dir = temp_dir("render");
        let source = dir.join("shot.png");
        write_png(&source, 800, 600);

        let bytes = render(&source).unwrap();
        assert!(bytes.len() > 100, "生成的 JPEG 不该是空的");
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "JPEG 必须以 SOI 开头");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_data_url_is_ready_for_an_img_tag() {
        let dir = temp_dir("dataurl");
        let source = dir.join("shot.png");
        write_png(&source, 64, 48);

        let url = data_url_for(&source, &dir.join("cache")).unwrap();
        assert!(
            url.starts_with("data:image/jpeg;base64,"),
            "要能直接塞进 img src：{}",
            &url[..40.min(url.len())]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_call_reuses_the_cache_instead_of_rendering_again() {
        // **这条守的是"缓存真的被复用了"。** 判据是缓存文件的修改时间：
        // 若第二次又压了一遍（几十兆像素的照片要几百毫秒），它必然被重写。
        let dir = temp_dir("cache");
        let source = dir.join("shot.png");
        write_png(&source, 64, 48);
        let cache = dir.join("cache");

        let first = data_url_for(&source, &cache).unwrap();
        let cached = cache.join(format!("{}.jpg", key_for(&source)));
        assert!(cached.is_file(), "第一次生成后应当留下缓存");
        let stamp = fs::metadata(&cached).unwrap().modified().unwrap();

        // 时间戳的精度在不同文件系统上不一样，等一小会儿再比，避免"本来就是同一刻"。
        std::thread::sleep(std::time::Duration::from_millis(20));
        let second = data_url_for(&source, &cache).unwrap();
        assert_eq!(first, second, "缓存命中时结果必须与第一次一致");
        assert_eq!(
            stamp,
            fs::metadata(&cached).unwrap().modified().unwrap(),
            "第二次不该重新生成缓存"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cache_key_follows_the_content_not_just_the_path() {
        // **这条守的是 AGENTS §7.14**：同一个路径换了内容（大小变了）必须得到
        // 不同的键，否则界面上会显示上一张图的缩略图。
        let dir = temp_dir("key");
        let source = dir.join("shot.png");
        write_png(&source, 64, 48);
        let before = key_for(&source);

        write_png(&source, 64, 96);
        let after = key_for(&source);
        assert_ne!(before, after, "换了内容就必须换键");

        // 同一个文件连着算两次必须一样（否则缓存永远不命中）。
        assert_eq!(after, key_for(&source));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_image_reports_a_reason_instead_of_a_blank_thumbnail() {
        let dir = temp_dir("broken");
        let source = dir.join("not-a-real.jpg");
        fs::write(&source, b"this is not an image at all").unwrap();

        let error = data_url_for(&source, &dir.join("cache")).unwrap_err();
        assert!(
            error.contains("尺寸") || error.contains("打不开"),
            "要说清是这张图的问题：{error}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 写一张渐变图（按扩展名决定编码格式），用来覆盖三种专用解码路径。
    fn write_gradient(path: &Path, width: u32, height: u32) {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        image.save(path).unwrap();
    }

    fn thumbnail_dimensions(source: &Path) -> (u32, u32) {
        let bytes = render(source).unwrap();
        let image = image::load_from_memory(&bytes).unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn fit_within_keeps_aspect_and_never_upscales() {
        assert_eq!(fit_within(11648, 8736, 360), (360, 270));
        assert_eq!(fit_within(8736, 11648, 360), (270, 360));
        assert_eq!(fit_within(200, 100, 360), (200, 100));
        assert_eq!(fit_within(360, 200, 360), (360, 200));
        assert_eq!(fit_within(0, 100, 360), (0, 0));
    }

    #[test]
    fn area_downscaler_averages_each_block() {
        // 4×4 RGB：四个 2×2 块分别是灰度 0/40/80/120，缩成 2×2 应得四个平均值。
        let mut scaler = AreaDownscaler::new(4, 4, 2);
        for y in 0..4u32 {
            let mut row = Vec::new();
            for x in 0..4u32 {
                let v = (((y / 2) * 2 + (x / 2)) * 40) as u8;
                row.extend_from_slice(&[v, v, v]);
            }
            scaler.feed_row(y, &row, RowFormat::Rgb);
        }
        let out = scaler.finish();
        assert_eq!(out.dimensions(), (2, 2));
        assert_eq!(out.get_pixel(0, 0).0, [0, 0, 0]);
        assert_eq!(out.get_pixel(1, 0).0, [40, 40, 40]);
        assert_eq!(out.get_pixel(0, 1).0, [80, 80, 80]);
        assert_eq!(out.get_pixel(1, 1).0, [120, 120, 120]);
    }

    #[test]
    fn area_downscaler_drops_alpha_and_reads_bgr() {
        // 2×1：左像素 RGBA=(10,20,30,255)，右像素 RGBA=(30,20,10,0)。
        // 缩到 1×1（max_edge=1）时应得 RGB=(20,20,20)，alpha 忽略。
        let mut scaler = AreaDownscaler::new(2, 1, 1);
        scaler.feed_row(0, &[10, 20, 30, 255, 30, 20, 10, 0], RowFormat::Rgba);
        let out = scaler.finish();
        assert_eq!(out.dimensions(), (1, 1));
        assert_eq!(out.get_pixel(0, 0).0, [20, 20, 20]);

        let mut scaler = AreaDownscaler::new(2, 1, 1);
        scaler.feed_row(0, &[30, 20, 10, 30, 20, 10], RowFormat::Bgr);
        let out = scaler.finish();
        assert_eq!(out.get_pixel(0, 0).0, [10, 20, 30]);
    }

    #[test]
    fn a_large_png_is_streamed_down_to_the_preview_size() {
        let dir = temp_dir("big-png");
        let source = dir.join("big.png");
        write_gradient(&source, 800, 600);
        assert_eq!(thumbnail_dimensions(&source), (360, 270));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_large_jpeg_takes_the_scaled_decode_path() {
        let dir = temp_dir("jpeg");
        let source = dir.join("big.jpg");
        write_gradient(&source, 800, 600);
        assert_eq!(thumbnail_dimensions(&source), (360, 270));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bmp_is_streamed_and_stays_upright_with_its_colors() {
        // 8×4：上边红、中间绿、下边蓝。BMP 默认自下而上存，解码后颜色和方向都要对。
        let dir = temp_dir("bmp");
        let source = dir.join("colors.bmp");
        let mut image = image::RgbImage::new(8, 4);
        for y in 0..4 {
            for x in 0..8 {
                let color = if y == 0 {
                    [250, 10, 10]
                } else if y == 3 {
                    [10, 10, 250]
                } else {
                    [10, 250, 10]
                };
                image.put_pixel(x, y, image::Rgb(color));
            }
        }
        image.save(&source).unwrap();

        let bytes = render(&source).unwrap();
        let rendered = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(rendered.dimensions(), (8, 4));
        let top = rendered.get_pixel(4, 0).0;
        let bottom = rendered.get_pixel(4, 3).0;
        assert!(top[0] > top[2], "上方应是红色：{top:?}");
        assert!(bottom[2] > bottom[0], "下方应是蓝色：{bottom:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pruning_keeps_the_newest_entries_and_never_touches_other_files() {
        let dir = temp_dir("prune");
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).unwrap();

        // 造 CACHE_LIMIT+5 个缓存文件，修改时间依次递增（每个文件往后 1 秒）。
        let base = std::time::SystemTime::now() - std::time::Duration::from_secs(10_000);
        for index in 0..CACHE_LIMIT + 5 {
            let path = cache.join(format!("{index:016x}.jpg"));
            fs::write(&path, b"jpeg").unwrap();
            let stamp = base + std::time::Duration::from_secs(index as u64);
            set_modified(&path, stamp);
        }
        // 一个不是 .jpg 的文件：修剪不该碰它。
        let keep = cache.join("readme.txt");
        fs::write(&keep, b"x").unwrap();

        prune(&cache);

        let left: Vec<_> = fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            left.iter().filter(|name| name.ends_with(".jpg")).count(),
            PRUNE_TO,
            "修剪之后应当正好留下 PRUNE_TO 个"
        );
        assert!(keep.is_file(), "非 .jpg 的文件不该被动");
        // 留下的必须是**最新的**那批：0000.jpg（最旧）应当已被删掉。
        assert!(
            !cache.join("0000000000000000.jpg").is_file(),
            "最旧的缓存应当先被删"
        );
        assert!(
            cache
                .join(format!("{:016x}.jpg", CACHE_LIMIT + 4))
                .is_file(),
            "最新的缓存必须留着"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pruning_does_nothing_below_the_limit() {
        let dir = temp_dir("prune-small");
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).unwrap();
        for index in 0..10 {
            fs::write(cache.join(format!("{index:016x}.jpg")), b"jpeg").unwrap();
        }
        prune(&cache);
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 10);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 把文件的修改时间设成给定时刻。
    ///
    /// `fs::File::set_modified` 是 Rust 1.75 起稳定的，用它而不是 Win32：
    /// 这里只是测试要造"谁更旧"。
    fn set_modified(path: &Path, stamp: std::time::SystemTime) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(stamp).unwrap();
    }
}
