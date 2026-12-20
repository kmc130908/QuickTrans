use std::io::Cursor;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage};
use windows::Graphics::Imaging::{BitmapDecoder, BitmapPixelFormat};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

use crate::core::config::AppConfig;
use crate::engine::ocr_worker;

#[derive(Clone, Debug)]
pub struct OcrOutcome {
    pub text: String,
    pub engine_label: String,
}

/// 将视觉直译截图的长边等比缩放至 `<= max_edge`（默认 1600px），减小多模态 token 消耗并防爆显存
pub fn downscale_png_max_edge(png_bytes: &[u8], max_edge: u32) -> Vec<u8> {
    if max_edge == 0 {
        return png_bytes.to_vec();
    }
    let Ok(img) = image::load_from_memory(png_bytes) else {
        return png_bytes.to_vec();
    };
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest <= max_edge {
        return png_bytes.to_vec();
    }
    let scale = max_edge as f64 / longest as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    let resized = img.resize_exact(nw, nh, FilterType::Triangle);
    let mut out = Cursor::new(Vec::new());
    if resized.write_to(&mut out, ImageFormat::Png).is_ok() {
        out.into_inner()
    } else {
        png_bytes.to_vec()
    }
}

/// 将 PNG 字节编码成 data:image/png;base64,...（自动将长边缩放到 <=1600px 供视觉多模态直译使用）
pub fn png_bytes_to_data_url(png_bytes: &[u8]) -> String {
    let scaled = downscale_png_max_edge(png_bytes, 1600);
    format!("data:image/png;base64,{}", BASE64_STANDARD.encode(&scaled))
}

const OCR_MIN_WINRT_EDGE: u32 = 40;
const OCR_BASE_PAD: u32 = 16;

/// 计算系统 OCR 等比缩放后的目标尺寸（长边上限 2400px，严禁宽高独立 clamp 造成畸变）
fn compute_ocr_resize_dims(w: u32, h: u32) -> Option<(u32, u32, FilterType)> {
    let longest = w.max(h);
    if longest == 0 {
        return None;
    }
    let scale = if w < 320 || h < 80 {
        2.0_f64.min(2400.0 / longest as f64)
    } else if longest > 2400 {
        2400.0 / longest as f64
    } else {
        return None;
    };
    if (scale - 1.0).abs() < 1e-6 {
        return None;
    }
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    let filter = if scale > 1.0 {
        FilterType::CatmullRom
    } else {
        FilterType::Triangle
    };
    Some((nw, nh, filter))
}

/// 系统 OCR 图像预处理：小图等比放大、超大图等比归一、四周采样背景色补白（满足 WinRT >=40px 要求），提升识别率
pub fn preprocess_for_system_ocr(png_bytes: &[u8]) -> Vec<u8> {
    let Ok(mut img) = image::load_from_memory(png_bytes) else {
        return png_bytes.to_vec();
    };
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return png_bytes.to_vec();
    }

    // 1. 严格等比缩放（避免 3840x50 等超宽/超高窄条截图发生宽高比畸变）
    if let Some((nw, nh, filter)) = compute_ocr_resize_dims(w, h) {
        img = img.resize_exact(nw, nh, filter);
    }

    // 2. 四角平均色填充留白（基础 16px，必要时补足到 WinRT 最小 40x40 尺寸，绝不拉伸内容）
    let rgba = img.to_rgba8();
    let (rw, rh) = rgba.dimensions();
    let corners = [
        rgba.get_pixel(0, 0),
        rgba.get_pixel(rw - 1, 0),
        rgba.get_pixel(0, rh - 1),
        rgba.get_pixel(rw - 1, rh - 1),
    ];
    let avg = |idx: usize| -> u8 {
        let sum: u32 = corners.iter().map(|p| p.0[idx] as u32).sum();
        (sum / 4) as u8
    };
    let bg = Rgba([avg(0), avg(1), avg(2), 255]);
    let pad_x = OCR_BASE_PAD.max(OCR_MIN_WINRT_EDGE.saturating_sub(rw).div_ceil(2));
    let pad_y = OCR_BASE_PAD.max(OCR_MIN_WINRT_EDGE.saturating_sub(rh).div_ceil(2));
    let mut canvas = RgbaImage::from_pixel(rw + pad_x * 2, rh + pad_y * 2, bg);
    image::imageops::overlay(&mut canvas, &rgba, pad_x as i64, pad_y as i64);

    let mut out = Cursor::new(Vec::new());
    if DynamicImage::ImageRgba8(canvas)
        .write_to(&mut out, ImageFormat::Png)
        .is_ok()
    {
        out.into_inner()
    } else {
        png_bytes.to_vec()
    }
}

fn is_cjk_or_fullwidth(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

/// 清理 WinRT OCR 行结果：去除 CJK 字符之间被系统引擎强行插入的多余空格，保留英文单词空格
pub fn clean_ocr_lines(lines: &[String]) -> String {
    let mut cleaned = Vec::with_capacity(lines.len());
    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let chars: Vec<char> = trimmed.chars().collect();
        let mut out = String::with_capacity(trimmed.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == ' ' || c == '\t' {
                // 跳过连续空白，检查前后非空字符是否同为 CJK/全角标点
                let prev = out.chars().last();
                let mut j = i + 1;
                while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
                    j += 1;
                }
                let next = chars.get(j).copied();
                let drop_space = match (prev, next) {
                    (Some(p), Some(n)) => is_cjk_or_fullwidth(p) && is_cjk_or_fullwidth(n),
                    _ => true,
                };
                if !drop_space {
                    out.push(' ');
                }
                i = j;
                continue;
            }
            out.push(c);
            i += 1;
        }
        let line = out.trim();
        if !line.is_empty() {
            cleaned.push(line.to_string());
        }
    }
    cleaned.join("\n")
}

/// 调用 Windows 10/11 内置 WinRT OcrEngine 进行零模型快速识图（含预处理增强与行清理）
pub fn recognize_system_ocr_blocking(png_bytes: &[u8]) -> Result<String, String> {
    let enhanced = preprocess_for_system_ocr(png_bytes);
    if let Ok(text) = recognize_system_ocr_raw(&enhanced) {
        return Ok(text);
    }
    // 预处理后未识别到文字时，回退用原图再试一次
    recognize_system_ocr_raw(png_bytes)
}

fn recognize_system_ocr_raw(png_bytes: &[u8]) -> Result<String, String> {
    let stream = InMemoryRandomAccessStream::new()
        .map_err(|e| format!("创建 WinRT 内存流失败：{e}"))?;
    let writer = DataWriter::CreateDataWriter(&stream)
        .map_err(|e| format!("创建 DataWriter 失败：{e}"))?;
    writer
        .WriteBytes(png_bytes)
        .map_err(|e| format!("写入图片字节失败：{e}"))?;
    writer
        .StoreAsync()
        .map_err(|e| format!("StoreAsync 启动失败：{e}"))?
        .get()
        .map_err(|e| format!("StoreAsync 失败：{e}"))?;
    writer
        .FlushAsync()
        .map_err(|e| format!("FlushAsync 启动失败：{e}"))?
        .get()
        .map_err(|e| format!("FlushAsync 失败：{e}"))?;
    let _ = writer.DetachStream();
    let _ = stream.Seek(0);

    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(|e| format!("BitmapDecoder 启动失败：{e}"))?
        .get()
        .map_err(|e| format!("解码图片失败：{e}"))?;
    let bitmap = decoder
        .GetSoftwareBitmapAsync()
        .map_err(|e| format!("获取 SoftwareBitmap 启动失败：{e}"))?
        .get()
        .map_err(|e| format!("获取 SoftwareBitmap 失败：{e}"))?;

    let bitmap = if bitmap
        .BitmapPixelFormat()
        .map(|f| f == BitmapPixelFormat::Bgra8)
        .unwrap_or(false)
    {
        bitmap
    } else {
        windows::Graphics::Imaging::SoftwareBitmap::Convert(&bitmap, BitmapPixelFormat::Bgra8)
            .map_err(|e| format!("转换 BGRA8 像素格式失败：{e}"))?
    };

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("系统未安装任何 Windows OCR 语言包：{e}"))?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("系统 OCR 启动失败：{e}"))?
        .get()
        .map_err(|e| format!("系统 OCR 识别失败：{e}"))?;

    let lines = result
        .Lines()
        .map_err(|e| format!("读取 OCR 行结果失败：{e}"))?;
    let mut out_lines = Vec::new();
    for i in 0..lines.Size().unwrap_or(0) {
        if let Ok(line) = lines.GetAt(i)
            && let Ok(text) = line.Text()
        {
            let s = text.to_string();
            if !s.trim().is_empty() {
                out_lines.push(s);
            }
        }
    }
    let joined = clean_ocr_lines(&out_lines);
    if joined.is_empty() {
        Err("系统 OCR 未检测到文字".into())
    } else {
        Ok(joined)
    }
}

/// 按 `cfg.ocr_engine_mode`（system / smart / offline）调度截图文字识别；
/// offline 模式若离线引擎或模型未就绪，自动降级为系统 OCR（P1-17）
pub async fn recognize_with_policy(
    png_bytes: Vec<u8>,
    base_dir: &Path,
    cfg: &AppConfig,
) -> Result<OcrOutcome, String> {
    let mode = cfg.ocr_engine_mode.to_ascii_lowercase();
    let offline_ready = ocr_worker::is_ready(base_dir, cfg);

    if mode == "offline" {
        if offline_ready {
            let text = ocr_worker::recognize_png_bytes(&png_bytes, base_dir, cfg).await?;
            return Ok(OcrOutcome {
                text,
                engine_label: "离线 PP-OCR".into(),
            });
        }
        // 离线 OCR 未就绪时自动降级系统 OCR，避免 Alt+C / Alt+S 直接报不可用
        let sys_bytes = png_bytes;
        let text = tokio::task::spawn_blocking(move || recognize_system_ocr_blocking(&sys_bytes))
            .await
            .map_err(|e| format!("系统 OCR 线程异常：{e}"))??;
        return Ok(OcrOutcome {
            text,
            engine_label: "系统 OCR (离线未就绪降级)".into(),
        });
    }

    // system 或 smart：先跑系统 OCR
    let sys_bytes = png_bytes.clone();
    let sys_res = tokio::task::spawn_blocking(move || recognize_system_ocr_blocking(&sys_bytes))
        .await
        .map_err(|e| format!("系统 OCR 线程异常：{e}"))?;

    match sys_res {
        Ok(text) => Ok(OcrOutcome {
            text,
            engine_label: "系统 OCR".into(),
        }),
        Err(sys_err) => {
            if mode == "smart" && offline_ready {
                let text = ocr_worker::recognize_png_bytes(&png_bytes, base_dir, cfg).await?;
                Ok(OcrOutcome {
                    text,
                    engine_label: "离线 PP-OCR (兜底)".into(),
                })
            } else {
                Err(sys_err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_ocr_lines_collapses_cjk_spaces_and_keeps_latin_spaces() {
        let lines = vec![
            "你 好 世 界".to_string(),
            "Hello   world  from  Rust".to_string(),
            "   ".to_string(),
            "使 用 Rust 编 写".to_string(),
        ];
        assert_eq!(
            clean_ocr_lines(&lines),
            "你好世界\nHello world from Rust\n使用 Rust 编写"
        );
    }

    #[test]
    fn downscale_png_caps_long_edge_to_1600() {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(3200, 1600, Rgba([255, 255, 255, 255])));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        let scaled = downscale_png_max_edge(&buf.into_inner(), 1600);
        let decoded = image::load_from_memory(&scaled).unwrap();
        assert_eq!(decoded.dimensions(), (1600, 800));
    }

    #[test]
    fn preprocess_for_system_ocr_preserves_aspect_ratio_on_ultra_wide_and_tall_strips() {
        let (nw, nh, _) = compute_ocr_resize_dims(3840, 50).expect("3840x50 should resize");
        assert_eq!((nw, nh), (2400, 31));
        let in_ratio = 3840.0 / 50.0;
        let out_ratio = nw as f64 / nh as f64;
        let distortion = (in_ratio / out_ratio).max(out_ratio / in_ratio);
        assert!(distortion < 1.02, "content distortion={distortion:.3}x");

        let (tw, th, _) = compute_ocr_resize_dims(50, 3840).expect("50x3840 should resize");
        assert_eq!((tw, th), (31, 2400));

        // 端到端校验 3840x50：等比缩到 2400x31 后四周补 16px 背景留白 -> 2432x63
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(3840, 50, Rgba([255, 255, 255, 255])));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        let processed = preprocess_for_system_ocr(&buf.into_inner());
        let decoded = image::load_from_memory(&processed).unwrap();
        assert_eq!(decoded.dimensions(), (2432, 63));

        // 极窄 3840x10 通过补白达到 WinRT 最小 40px 高度，不拉伸内容
        let thin = DynamicImage::ImageRgba8(RgbaImage::from_pixel(3840, 10, Rgba([255, 255, 255, 255])));
        let mut thin_buf = Cursor::new(Vec::new());
        thin.write_to(&mut thin_buf, ImageFormat::Png).unwrap();
        let thin_processed = preprocess_for_system_ocr(&thin_buf.into_inner());
        let thin_decoded = image::load_from_memory(&thin_processed).unwrap();
        assert_eq!(thin_decoded.dimensions(), (2432, 40));
    }
}
