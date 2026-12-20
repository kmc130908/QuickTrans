//! 纯 Rust 离线 PP-OCRv4/v5/v6 ONNX 推理子进程（`--ocr-worker`）：
//! - 通过 `ort` (`load-dynamic`) 按需动态加载 `ocr-engine/onnxruntime.dll`，主 GUI 进程零加载开销；
//! - 显式关闭 CPU MemArena 与 MemPattern、限制线程数，配合闲置超时自动退出由 OS 100% 回收内存；
//! - 命名管道带父进程 PID + 会话随机后缀，服务端校验 `GetNamedPipeClientProcessId` 与截图白名单目录（`%TEMP%\QuickTrans\` 或程序目录）。

use std::fs;
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use image::imageops::{self, FilterType};
use image::{Rgb, RgbImage};
use ort::environment::Environment;
use ort::ep::CPU;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{Tensor, ValueType};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

use super::ocr_worker::{PIPE_NAME_PREFIX, ocr_temp_dir};

const DET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const DET_STD: [f32; 3] = [0.229, 0.224, 0.225];
const HALF_MEAN: [f32; 3] = [0.5, 0.5, 0.5];
const HALF_STD: [f32; 3] = [0.5, 0.5, 0.5];

#[derive(Clone, Copy, Debug, PartialEq)]
struct OcrBox {
    x1: u32,
    y1: u32,
    x2: u32,
    y2: u32,
    score: f32,
}

struct OcrRunResult {
    ok: bool,
    text: String,
    line_count: usize,
    error: Option<String>,
}

struct OcrPipeline {
    model_dir: String,
    use_cls: bool,
    det_session: Session,
    rec_session: Session,
    cls_session: Option<Session>,
    det_input_name: String,
    rec_input_name: String,
    cls_input_name: Option<String>,
    rec_height: u32,
    cls_height: u32,
    cls_width: u32,
    cls_uses_imagenet_norm: bool,
    charset: Vec<String>,
}

fn resolve_onnxruntime_dll(explicit_dll: Option<&str>) -> Result<PathBuf, String> {
    if let Some(p) = explicit_dll {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Ok(pb);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(env_dir) = std::env::var("QUICKTRANS_HOME") {
        let p = PathBuf::from(env_dir).join("ocr-engine").join("onnxruntime.dll");
        candidates.push(p);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("ocr-engine").join("onnxruntime.dll"));
        candidates.push(dir.join("onnxruntime.dll"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("onnxruntime.dll"));
        candidates.push(cwd.join("ocr-engine").join("onnxruntime.dll"));
    }
    for cand in &candidates {
        if cand.is_file() {
            return Ok(cand.clone());
        }
    }
    Err("找不到离线 OCR 运行时库（ocr-engine/onnxruntime.dll）".into())
}

fn build_session(env: &Environment, model_path: &Path) -> Result<Session, String> {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let intra = (cpus / 2).clamp(2, 4);

    // 显式关闭 CPU MemArena 与 MemPattern，防止动态截图尺寸触发内存池持续膨胀。
    Session::builder(env)
        .map_err(|e| format!("创建 ONNX SessionBuilder 失败：{e}"))?
        .with_execution_providers([CPU::default().with_arena_allocator(false).build()])
        .map_err(|e| format!("配置 CPU ExecutionProvider 失败：{e}"))?
        .with_memory_pattern(false)
        .map_err(|e| format!("关闭 MemPattern 失败：{e}"))?
        .with_parallel_execution(false)
        .map_err(|e| format!("设置顺序执行模式失败：{e}"))?
        .with_optimization_level(GraphOptimizationLevel::Level2)
        .map_err(|e| format!("设置图优化级别失败：{e}"))?
        .with_intra_threads(intra)
        .map_err(|e| format!("设置 IntraOp 线程数失败：{e}"))?
        .with_inter_threads(1)
        .map_err(|e| format!("设置 InterOp 线程数失败：{e}"))?
        .commit_from_file(model_path)
        .map_err(|e| format!("加载 ONNX 模型 {} 失败：{e}", model_path.display()))
}

fn first_input_info(session: &Session) -> Result<(String, Vec<i64>), String> {
    let inp = session
        .inputs()
        .first()
        .ok_or_else(|| "ONNX 模型缺少输入节点".to_string())?;
    let dims = match inp.dtype() {
        ValueType::Tensor { shape, .. } => shape.to_vec(),
        _ => Vec::new(),
    };
    Ok((inp.name().to_string(), dims))
}

fn load_charset(rec_session: &Session, model_dir: &Path) -> Result<Vec<String>, String> {
    let mut list = Vec::with_capacity(7000);
    list.push(String::new()); // CTC index 0 为 blank

    if let Ok(meta) = rec_session.metadata()
        && let Some(meta_chars) = meta.custom("character")
        && !meta_chars.is_empty()
    {
        for raw_line in meta_chars.split('\n') {
            let line = raw_line.trim_end_matches('\r');
            if !line.is_empty() {
                list.push(line.to_string());
            }
        }
        if list.len() > 10 {
            return Ok(list);
        }
    }

    let mut dict_candidates = Vec::new();
    let dirs = [Some(model_dir), model_dir.parent()];
    for dir in dirs.into_iter().flatten() {
        if !dir.is_dir() {
            continue;
        }
        if let Ok(rd) = fs::read_dir(dir) {
            let mut found: Vec<PathBuf> = rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    if !p.is_file() {
                        return false;
                    }
                    let lo = p
                        .file_name()
                        .map(|s| s.to_string_lossy().to_ascii_lowercase())
                        .unwrap_or_default();
                    lo.ends_with(".txt") && (lo.contains("dict") || lo.contains("keys"))
                })
                .collect();
            found.sort();
            dict_candidates.extend(found);
        }
    }

    let dict_path = dict_candidates.into_iter().next().ok_or_else(|| {
        format!(
            "识别模型未内嵌字符集且目录中缺少 *dict*.txt 词表：{}",
            model_dir.display()
        )
    })?;
    let content = fs::read_to_string(&dict_path)
        .map_err(|e| format!("读取词表 {} 失败：{e}", dict_path.display()))?;
    for raw_line in content.lines() {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if !line.is_empty() {
            list.push(line.to_string());
        }
    }
    Ok(list)
}

impl OcrPipeline {
    fn new(env: &Environment, model_dir: &Path, use_cls: bool) -> Result<Self, String> {
        if !model_dir.is_dir() {
            return Err(format!("OCR 模型目录不存在：{}", model_dir.display()));
        }

        let mut onnx_files: Vec<PathBuf> = fs::read_dir(model_dir)
            .map_err(|e| format!("读取模型目录失败：{e}"))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"))
            })
            .collect();
        onnx_files.sort();

        let find_onnx = |needle: &str| -> Option<PathBuf> {
            onnx_files
                .iter()
                .find(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains(needle))
                })
                .cloned()
        };

        let det_path = find_onnx("det")
            .ok_or_else(|| format!("未在目录中找到检测模型 (*det*.onnx)：{}", model_dir.display()))?;
        let rec_path = find_onnx("rec")
            .ok_or_else(|| format!("未在目录中找到识别模型 (*rec*.onnx)：{}", model_dir.display()))?;
        let cls_path = if use_cls { find_onnx("cls") } else { None };

        let det_session = build_session(env, &det_path)?;
        let rec_session = build_session(env, &rec_path)?;
        let (det_input_name, _) = first_input_info(&det_session)?;
        let (rec_input_name, rec_dims) = first_input_info(&rec_session)?;
        let rec_height = if rec_dims.len() >= 3 && rec_dims[2] > 0 {
            rec_dims[2] as u32
        } else {
            48
        };

        let mut cls_session = None;
        let mut cls_input_name = None;
        let mut cls_height = 80u32;
        let mut cls_width = 160u32;
        let mut cls_uses_imagenet_norm = true;

        if let Some(cp) = cls_path {
            let sess = build_session(env, &cp)?;
            let (in_name, cls_dims) = first_input_info(&sess)?;
            cls_height = if cls_dims.len() >= 3 && cls_dims[2] > 0 {
                cls_dims[2] as u32
            } else {
                80
            };
            cls_width = if cls_dims.len() >= 4 && cls_dims[3] > 0 {
                cls_dims[3] as u32
            } else {
                160
            };
            // PP-OCRv5 LCNet textline_ori 输入为 80x160（ImageNet 均值方差）；旧版 v2 cls 为 48x192（0.5/0.5）
            cls_uses_imagenet_norm = cls_height >= 64;
            cls_input_name = Some(in_name);
            cls_session = Some(sess);
        }

        let charset = load_charset(&rec_session, model_dir)?;

        Ok(Self {
            model_dir: model_dir.to_string_lossy().into_owned(),
            use_cls,
            det_session,
            rec_session,
            cls_session,
            det_input_name,
            rec_input_name,
            cls_input_name,
            rec_height,
            cls_height,
            cls_width,
            cls_uses_imagenet_norm,
            charset,
        })
    }

    fn recognize_file(&mut self, image_path: &Path) -> OcrRunResult {
        if !image_path.is_file() {
            return OcrRunResult {
                ok: false,
                text: String::new(),
                line_count: 0,
                error: Some(format!("找不到截图文件：{}", image_path.display())),
            };
        }
        let dyn_img = match image::open(image_path) {
            Ok(img) => img,
            Err(e) => {
                return OcrRunResult {
                    ok: false,
                    text: String::new(),
                    line_count: 0,
                    error: Some(format!("解码截图失败：{e}")),
                };
            }
        };
        let src = dyn_img.to_rgb8();
        self.recognize_rgb(&src)
    }

    fn recognize_rgb(&mut self, src: &RgbImage) -> OcrRunResult {
        if src.width() == 0 || src.height() == 0 {
            return OcrRunResult {
                ok: false,
                text: String::new(),
                line_count: 0,
                error: Some("截图尺寸无效".into()),
            };
        }

        // 极小单字 / 窄选区补边，便于 DBNet 与 rec 稳定落框
        let pad = if src.width().min(src.height()) < 64 {
            18
        } else {
            8
        };
        let work_img = pad_with_border_color(src, pad);

        let mut boxes = match self.detect_boxes(&work_img) {
            Ok(b) => b,
            Err(e) => {
                return OcrRunResult {
                    ok: false,
                    text: String::new(),
                    line_count: 0,
                    error: Some(e),
                };
            }
        };

        if boxes.is_empty() {
            boxes.push(OcrBox {
                x1: 0,
                y1: 0,
                x2: work_img.width() - 1,
                y2: work_img.height() - 1,
                score: 1.0,
            });
        }

        sort_boxes_reading_order(&mut boxes);

        let mut recognized_lines = Vec::with_capacity(boxes.len());
        for b in boxes {
            let cw = b.x2.saturating_sub(b.x1) + 1;
            let ch = b.y2.saturating_sub(b.y1) + 1;
            if cw < 3 || ch < 3 {
                continue;
            }
            let crop = imageops::crop_imm(&work_img, b.x1, b.y1, cw, ch).to_image();
            let oriented = self.orient_line_crop(crop);
            if let Ok((text, score)) = self.recognize_line(&oriented) {
                let trimmed = text.trim();
                if !trimmed.is_empty() && score >= 0.45 {
                    recognized_lines.push(trimmed.to_string());
                }
            }
        }

        let line_count = recognized_lines.len();
        let joined = recognized_lines.join("\n");
        OcrRunResult {
            ok: true,
            text: joined,
            line_count,
            error: None,
        }
    }

    fn orient_line_crop(&mut self, mut crop: RgbImage) -> RgbImage {
        // 竖排文字行：高度显著大于宽度，逆时针旋转 90 度转为横排识别
        if (crop.height() as f64) > (crop.width() as f64) * 1.5 {
            crop = imageops::rotate270(&crop);
        }
        if self.cls_session.is_some()
            && self.cls_input_name.is_some()
            && self.classify_is_inverted(&crop).unwrap_or(false)
        {
            crop = imageops::rotate180(&crop);
        }
        crop
    }

    fn classify_is_inverted(&mut self, line_img: &RgbImage) -> Result<bool, String> {
        let Some(cls_in) = self.cls_input_name.clone() else {
            return Ok(false);
        };
        let (mean, std) = if self.cls_uses_imagenet_norm {
            (&DET_MEAN, &DET_STD)
        } else {
            (&HALF_MEAN, &HALF_STD)
        };

        let scale = (self.cls_height as f64 / line_img.height().max(1) as f64)
            .min(self.cls_width as f64 / line_img.width().max(1) as f64);
        let rw = ((line_img.width() as f64 * scale).round() as u32).clamp(1, self.cls_width);
        let rh = ((line_img.height() as f64 * scale).round() as u32).clamp(1, self.cls_height);
        let resized = imageops::resize(line_img, rw, rh, FilterType::Triangle);

        let mut canvas = RgbImage::from_pixel(self.cls_width, self.cls_height, Rgb([0, 0, 0]));
        imageops::overlay(&mut canvas, &resized, 0, 0);

        let tensor = rgb_to_chw_tensor(&canvas, mean, std, true)?;
        let Some(cls_sess) = self.cls_session.as_mut() else {
            return Ok(false);
        };
        let outputs = cls_sess
            .run(ort::inputs![cls_in.as_str() => tensor])
            .map_err(|e| format!("运行方向分类推理失败：{e}"))?;
        let (_, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("提取 cls 输出失败：{e}"))?;
        if data.len() < 2 {
            return Ok(false);
        }
        let probs = ensure_probabilities(&data[..2]);
        Ok(probs[1] >= 0.85)
    }

    fn detect_boxes(&mut self, src: &RgbImage) -> Result<Vec<OcrBox>, String> {
        const LIMIT_SIDE: f64 = 960.0;
        let orig_w = src.width();
        let orig_h = src.height();
        let max_side = orig_w.max(orig_h);

        let ratio = if max_side as f64 > LIMIT_SIDE {
            LIMIT_SIDE / max_side as f64
        } else if max_side < 96 {
            96.0 / max_side.max(1) as f64
        } else {
            1.0
        };

        let resize_w = (((orig_w as f64 * ratio / 32.0).round() as i32) * 32).max(32) as u32;
        let resize_h = (((orig_h as f64 * ratio / 32.0).round() as i32) * 32).max(32) as u32;

        let resized = imageops::resize(src, resize_w, resize_h, FilterType::CatmullRom);
        let tensor = rgb_to_chw_tensor(&resized, &DET_MEAN, &DET_STD, true)?;

        let outputs = self
            .det_session
            .run(ort::inputs![self.det_input_name.as_str() => tensor])
            .map_err(|e| format!("运行文本检测推理失败：{e}"))?;

        let (dims, prob_map) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("提取 det 输出失败：{e}"))?;
        if dims.len() != 4 || dims[2] <= 0 || dims[3] <= 0 {
            return Ok(Vec::new());
        }

        let map_h = dims[2] as usize;
        let map_w = dims[3] as usize;
        Ok(extract_boxes_from_prob_map(
            prob_map, map_w, map_h, orig_w, orig_h,
        ))
    }

    fn recognize_line(&mut self, line_img: &RgbImage) -> Result<(String, f32), String> {
        let target_w = ((line_img.width() as f64
            * (self.rec_height as f64 / line_img.height().max(1) as f64))
            .ceil() as u32)
            .clamp(16, 2048);
        let resized = imageops::resize(line_img, target_w, self.rec_height, FilterType::CatmullRom);
        let tensor = rgb_to_chw_tensor(&resized, &HALF_MEAN, &HALF_STD, true)?;

        let outputs = self
            .rec_session
            .run(ort::inputs![self.rec_input_name.as_str() => tensor])
            .map_err(|e| format!("运行文字识别推理失败：{e}"))?;

        let (dims, raw) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("提取 rec 输出失败：{e}"))?;
        if dims.len() != 3 || dims[1] <= 0 || dims[2] <= 0 {
            return Ok((String::new(), 0.0));
        }

        let steps = dims[1] as usize;
        let num_classes = dims[2] as usize;
        Ok(decode_ctc_greedy(raw, steps, num_classes, &self.charset))
    }
}

fn decode_ctc_greedy(
    raw: &[f32],
    steps: usize,
    num_classes: usize,
    charset: &[String],
) -> (String, f32) {
    let mut out = String::with_capacity(steps);
    let mut prev_idx: Option<usize> = None;
    let mut score_sum = 0.0f64;
    let mut score_count = 0usize;

    for t in 0..steps {
        let offset = t * num_classes;
        if offset + num_classes > raw.len() {
            break;
        }
        let row = &raw[offset..offset + num_classes];

        let mut best_idx = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        let mut max_val = f32::NEG_INFINITY;
        let mut looks_like_prob = true;
        let mut row_sum = 0.0f64;

        for (c, &v) in row.iter().enumerate() {
            if !(-0.001..=1.001).contains(&v) {
                looks_like_prob = false;
            }
            row_sum += v as f64;
            if v > best_val {
                best_val = v;
                best_idx = c;
            }
            if v > max_val {
                max_val = v;
            }
        }

        let prob = if looks_like_prob && (row_sum - 1.0).abs() <= 0.05 {
            best_val
        } else {
            let mut sum_exp = 0.0f64;
            for &v in row {
                sum_exp += ((v - max_val) as f64).exp();
            }
            if sum_exp > 0.0 {
                (((best_val - max_val) as f64).exp() / sum_exp) as f32
            } else {
                0.0
            }
        };

        if best_idx != 0 && prev_idx != Some(best_idx) {
            if best_idx < charset.len() {
                out.push_str(&charset[best_idx]);
            } else if best_idx == num_classes - 1 {
                out.push(' ');
            }
            score_sum += prob as f64;
            score_count += 1;
        }
        prev_idx = Some(best_idx);
    }

    let mean_score = if score_count > 0 {
        (score_sum / score_count as f64) as f32
    } else {
        0.0
    };
    (out, mean_score)
}

fn extract_boxes_from_prob_map(
    prob_map: &[f32],
    map_w: usize,
    map_h: usize,
    orig_w: u32,
    orig_h: u32,
) -> Vec<OcrBox> {
    const THRESH: f32 = 0.30;
    const BOX_THRESH: f32 = 0.50;
    const UNCLIP_RATIO: f64 = 1.60;

    let total = map_w.saturating_mul(map_h);
    if total == 0 || prob_map.len() < total {
        return Vec::new();
    }

    let mut visited = vec![false; total];
    let mut queue = Vec::with_capacity(1024);
    let mut boxes = Vec::new();

    let scale_x = orig_w as f64 / map_w as f64;
    let scale_y = orig_h as f64 / map_h as f64;

    for start in 0..total {
        if visited[start] || prob_map[start] <= THRESH {
            continue;
        }

        queue.clear();
        queue.push(start);
        visited[start] = true;
        let mut head = 0usize;

        let mut min_x = map_w;
        let mut max_x = 0usize;
        let mut min_y = map_h;
        let mut max_y = 0usize;
        let mut area = 0usize;
        let mut prob_sum = 0.0f64;

        while head < queue.len() {
            let idx = queue[head];
            head += 1;
            let y = idx / map_w;
            let x = idx - y * map_w;

            area += 1;
            prob_sum += prob_map[idx] as f64;
            if x < min_x {
                min_x = x;
            }
            if x > max_x {
                max_x = x;
            }
            if y < min_y {
                min_y = y;
            }
            if y > max_y {
                max_y = y;
            }

            if x > 0 {
                let n = idx - 1;
                if !visited[n] && prob_map[n] > THRESH {
                    visited[n] = true;
                    queue.push(n);
                }
            }
            if x + 1 < map_w {
                let n = idx + 1;
                if !visited[n] && prob_map[n] > THRESH {
                    visited[n] = true;
                    queue.push(n);
                }
            }
            if y > 0 {
                let n = idx - map_w;
                if !visited[n] && prob_map[n] > THRESH {
                    visited[n] = true;
                    queue.push(n);
                }
            }
            if y + 1 < map_h {
                let n = idx + map_w;
                if !visited[n] && prob_map[n] > THRESH {
                    visited[n] = true;
                    queue.push(n);
                }
            }
        }

        let bw = max_x - min_x + 1;
        let bh = max_y - min_y + 1;
        if bw.min(bh) < 3 {
            continue;
        }

        // 用框内平均概率做 boxThresh 过滤，符合 PaddleOCR DBPostProcess("fast")
        let mut box_sum = 0.0f64;
        for py in min_y..=max_y {
            let row = py * map_w;
            for px in min_x..=max_x {
                box_sum += prob_map[row + px] as f64;
            }
        }
        let box_score = (box_sum / (bw * bh).max(1) as f64) as f32;
        if box_score < BOX_THRESH && (prob_sum / area.max(1) as f64) < BOX_THRESH as f64 {
            continue;
        }

        let perimeter = 2.0 * (bw + bh) as f64;
        let dist = (area as f64) * UNCLIP_RATIO / perimeter.max(1.0);

        let max_ox = orig_w.saturating_sub(1) as i64;
        let max_oy = orig_h.saturating_sub(1) as i64;
        let ox1 = ((min_x as f64 - dist) * scale_x).floor() as i64;
        let oy1 = ((min_y as f64 - dist) * scale_y).floor() as i64;
        let ox1 = ox1.clamp(0, max_ox) as u32;
        let oy1 = oy1.clamp(0, max_oy) as u32;

        let ox2 = (((max_x as f64 + 1.0 + dist) * scale_x).ceil() as i64)
            .clamp((ox1 + 1).min(orig_w - 1) as i64, max_ox) as u32;
        let oy2 = (((max_y as f64 + 1.0 + dist) * scale_y).ceil() as i64)
            .clamp((oy1 + 1).min(orig_h - 1) as i64, max_oy) as u32;

        if ox2.saturating_sub(ox1) + 1 >= 4 && oy2.saturating_sub(oy1) + 1 >= 4 {
            boxes.push(OcrBox {
                x1: ox1,
                y1: oy1,
                x2: ox2,
                y2: oy2,
                score: box_score,
            });
        }
    }

    boxes
}

fn sort_boxes_reading_order(boxes: &mut Vec<OcrBox>) {
    if boxes.len() <= 1 {
        return;
    }

    let vertical_count = boxes
        .iter()
        .filter(|b| {
            let w = (b.x2.saturating_sub(b.x1) + 1) as f64;
            let h = (b.y2.saturating_sub(b.y1) + 1) as f64;
            h > w * 1.5
        })
        .count();

    if vertical_count > boxes.len() / 2 {
        // 竖排阅读：按中心 X 从右到左聚列，同列从上到下
        boxes.sort_by(|a, b| {
            let cx_a = (a.x1 + a.x2) as f64 * 0.5;
            let cx_b = (b.x1 + b.x2) as f64 * 0.5;
            cx_b.total_cmp(&cx_a).then_with(|| a.y1.cmp(&b.y1))
        });
        let mut cols: Vec<Vec<OcrBox>> = Vec::new();
        for b in boxes.drain(..) {
            let cx = (b.x1 + b.x2) as f64 * 0.5;
            let bw = (b.x2.saturating_sub(b.x1) + 1) as f64;
            if let Some(col) = cols.last_mut() {
                let first = col[0];
                let col_cx = (first.x1 + first.x2) as f64 * 0.5;
                let col_w = (first.x2.saturating_sub(first.x1) + 1) as f64;
                if (cx - col_cx).abs() <= (bw.min(col_w) * 0.6).max(8.0) {
                    col.push(b);
                    continue;
                }
            }
            cols.push(vec![b]);
        }
        for mut col in cols {
            col.sort_by_key(|b| b.y1);
            boxes.extend(col);
        }
        return;
    }

    // 横排阅读：按中心 Y 从上到下聚类成行，同行从左到右（严格传递，杜绝 sort_by 违例）
    boxes.sort_by(|a, b| {
        let cy_a = (a.y1 + a.y2) as f64 * 0.5;
        let cy_b = (b.y1 + b.y2) as f64 * 0.5;
        cy_a.total_cmp(&cy_b).then_with(|| a.x1.cmp(&b.x1))
    });
    let mut rows: Vec<Vec<OcrBox>> = Vec::new();
    for b in boxes.drain(..) {
        let cy = (b.y1 + b.y2) as f64 * 0.5;
        let bh = (b.y2.saturating_sub(b.y1) + 1) as f64;
        if let Some(row) = rows.last_mut() {
            let first = row[0];
            let row_cy = (first.y1 + first.y2) as f64 * 0.5;
            let row_h = (first.y2.saturating_sub(first.y1) + 1) as f64;
            if (cy - row_cy).abs() <= (bh.min(row_h) * 0.55).max(6.0) {
                row.push(b);
                continue;
            }
        }
        rows.push(vec![b]);
    }
    for mut row in rows {
        row.sort_by_key(|b| b.x1);
        boxes.extend(row);
    }
}

fn rgb_to_chw_tensor(
    img: &RgbImage,
    mean: &[f32; 3],
    std: &[f32; 3],
    use_bgr: bool,
) -> Result<Tensor<f32>, String> {
    let w = img.width() as usize;
    let h = img.height() as usize;
    let plane = w * h;
    let mut floats = vec![0.0f32; 3 * plane];
    let raw = img.as_raw();

    for idx in 0..plane {
        let p = idx * 3;
        let r = raw[p] as f32 / 255.0;
        let g = raw[p + 1] as f32 / 255.0;
        let b = raw[p + 2] as f32 / 255.0;

        let (f0, f2) = if use_bgr { (b, r) } else { (r, b) };
        floats[idx] = (f0 - mean[0]) / std[0];
        floats[plane + idx] = (g - mean[1]) / std[1];
        floats[plane * 2 + idx] = (f2 - mean[2]) / std[2];
    }

    Tensor::from_array(([1usize, 3, h, w], floats.into_boxed_slice()))
        .map_err(|e| format!("创建输入张量失败：{e}"))
}

fn pad_with_border_color(src: &RgbImage, pad: u32) -> RgbImage {
    let bg = *src.get_pixel(0, 0);
    let mut dst = RgbImage::from_pixel(src.width() + pad * 2, src.height() + pad * 2, bg);
    imageops::overlay(&mut dst, src, pad as i64, pad as i64);
    dst
}

fn ensure_probabilities(values: &[f32]) -> Vec<f32> {
    let mut max_v = f32::NEG_INFINITY;
    let mut sum = 0.0f64;
    let mut is_prob = true;
    for &v in values {
        if !(-0.001..=1.001).contains(&v) {
            is_prob = false;
        }
        if v > max_v {
            max_v = v;
        }
        sum += v as f64;
    }
    if is_prob && (sum - 1.0).abs() <= 0.05 {
        return values.to_vec();
    }
    let mut exp_sum = 0.0f64;
    let exps: Vec<f64> = values
        .iter()
        .map(|&v| {
            let e = ((v - max_v) as f64).exp();
            exp_sum += e;
            e
        })
        .collect();
    if exp_sum > 0.0 {
        exps.into_iter().map(|e| (e / exp_sum) as f32).collect()
    } else {
        vec![0.0; values.len()]
    }
}

fn get_arg(args: &[String], prefix: &str) -> Option<String> {
    let key = format!("{prefix}=");
    for a in args {
        if a.len() >= key.len()
            && a.is_char_boundary(key.len())
            && a[..key.len()].eq_ignore_ascii_case(&key)
        {
            return Some(a[key.len()..].to_string());
        }
    }
    None
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn emit_stdout_json(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn parse_parent_pid_from_pipe_name(pipe_name: &str) -> Option<u32> {
    let rest = pipe_name.strip_prefix(PIPE_NAME_PREFIX)?;
    let (pid_str, nonce) = rest.split_once('_')?;
    if nonce.trim().is_empty() {
        return None;
    }
    pid_str.parse::<u32>().ok().filter(|&pid| pid > 0)
}

fn is_safe_pipe_token(pipe_name: &str) -> bool {
    !pipe_name.is_empty()
        && pipe_name.starts_with(PIPE_NAME_PREFIX)
        && !pipe_name.contains(['\\', '/', ':'])
}

fn verify_pipe_client_pid(server: &NamedPipeServer, expected_parent_pid: u32) -> bool {
    if expected_parent_pid == 0 {
        return false;
    }
    let mut client_pid: u32 = 0;
    let ok = unsafe {
        GetNamedPipeClientProcessId(HANDLE(server.as_raw_handle()), &mut client_pid).is_ok()
    };
    ok && client_pid == expected_parent_pid
}

fn normalize_canonical_win_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        local.to_string()
    } else {
        raw.into_owned()
    };
    stripped.replace('/', "\\").to_ascii_lowercase()
}

fn canonicalize_allowed_root(root: &Path) -> Option<PathBuf> {
    if let Ok(canon) = fs::canonicalize(root) {
        return Some(canon);
    }
    let parent = root.parent()?;
    let leaf = root.file_name()?;
    fs::canonicalize(parent).ok().map(|p| p.join(leaf))
}

fn default_allowed_ocr_image_roots(dll_path: &Path) -> Vec<PathBuf> {
    let mut roots = vec![ocr_temp_dir()];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.to_path_buf());
    }
    if let Ok(home) = std::env::var("QUICKTRANS_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            roots.push(PathBuf::from(trimmed));
        }
    }
    if let Some(app_dir) = dll_path.parent().and_then(|p| p.parent()) {
        roots.push(app_dir.to_path_buf());
    }
    roots
}

/// 经 `fs::canonicalize` 校验截图路径必须位于允许的白名单目录（`%TEMP%\QuickTrans\` 或程序目录）内
pub(crate) fn validate_ocr_image_path(
    image_path: &Path,
    allowed_roots: &[PathBuf],
) -> Result<PathBuf, String> {
    let canon_img = fs::canonicalize(image_path).map_err(|e| {
        format!("找不到或无法解析截图路径（{}）：{e}", image_path.display())
    })?;
    if !canon_img.is_file() {
        return Err(format!("截图路径不是普通文件：{}", image_path.display()));
    }
    let norm_img = normalize_canonical_win_path(&canon_img);

    for root in allowed_roots {
        let Some(canon_root) = canonicalize_allowed_root(root) else {
            continue;
        };
        let norm_root = normalize_canonical_win_path(&canon_root);
        let prefix = format!("{}\\", norm_root.trim_end_matches('\\'));
        if norm_img.starts_with(&prefix) {
            return Ok(canon_img);
        }
    }

    Err("安全拦截：拒绝访问临时截图目录（%TEMP%\\QuickTrans\\）或程序目录以外的图片路径".into())
}

/// `--ocr-worker` 子进程主入口（在 `main()` 最开头被拦截调用，不初始化 GPUI、不抢占单实例互斥锁）
pub fn run_cli(args: &[String]) -> i32 {
    let model_dir = get_arg(args, "--model-dir");
    let image_path = get_arg(args, "--image");
    let pipe_arg = get_arg(args, "--pipe")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let parent_pid_arg = get_arg(args, "--parent-pid")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&pid| pid > 0);
    let dll_override = get_arg(args, "--ort-dll");
    let once = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--once") || a.eq_ignore_ascii_case("--run-once"));
    let use_cls = get_arg(args, "--use-cls").as_deref() != Some("0");
    let idle_seconds = get_arg(args, "--idle-seconds")
        .and_then(|s| s.parse::<i64>().ok())
        .map(|s| s.max(0))
        .unwrap_or(30);

    let Some(model_dir_str) = model_dir.filter(|s| !s.trim().is_empty()) else {
        emit_stdout_json(&json!({ "ok": false, "error": "缺少 --model-dir 参数" }));
        return 2;
    };

    let dll_path = match resolve_onnxruntime_dll(dll_override.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            emit_stdout_json(&json!({ "ok": false, "error": e }));
            return 1;
        }
    };
    let allowed_roots = default_allowed_ocr_image_roots(&dll_path);

    let env = match ort::init_from(&dll_path) {
        Ok(builder) => match builder.build() {
            Ok(env) => env,
            Err(e) => {
                emit_stdout_json(&json!({
                    "ok": false,
                    "error": format!("初始化 ONNX Runtime 环境失败：{e}")
                }));
                return 1;
            }
        },
        Err(e) => {
            emit_stdout_json(&json!({
                "ok": false,
                "error": format!("动态加载 onnxruntime.dll 失败：{e}")
            }));
            return 1;
        }
    };

    let mut pipeline = match OcrPipeline::new(&env, Path::new(&model_dir_str), use_cls) {
        Ok(p) => p,
        Err(e) => {
            emit_stdout_json(&json!({ "ok": false, "error": e }));
            return 1;
        }
    };

    if once || image_path.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        let Some(img_str) = image_path.filter(|s| !s.trim().is_empty()) else {
            emit_stdout_json(&json!({ "ok": false, "error": "缺少 --image 参数" }));
            return 2;
        };
        let canon_img = match validate_ocr_image_path(Path::new(&img_str), &allowed_roots) {
            Ok(p) => p,
            Err(e) => {
                emit_stdout_json(&json!({ "ok": false, "error": e }));
                return 2;
            }
        };
        let t0 = Instant::now();
        let res = pipeline.recognize_file(&canon_img);
        emit_stdout_json(&json!({
            "ok": res.ok,
            "text": res.text,
            "lines": res.line_count,
            "elapsedMs": t0.elapsed().as_millis() as u64,
            "error": res.error,
        }));
        return if res.ok { 0 } else { 1 };
    }

    let Some(pipe_name) = pipe_arg.filter(|s| is_safe_pipe_token(s)) else {
        emit_stdout_json(&json!({ "ok": false, "error": "缺少或非法的 --pipe 会话管道名" }));
        return 2;
    };
    let Some(expected_parent_pid) =
        parent_pid_arg.or_else(|| parse_parent_pid_from_pipe_name(&pipe_name))
    else {
        emit_stdout_json(&json!({ "ok": false, "error": "缺少父进程 PID 绑定参数" }));
        return 2;
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            emit_stdout_json(&json!({
                "ok": false,
                "error": format!("初始化 OCR Worker 异步运行时失败：{e}")
            }));
            return 1;
        }
    };

    rt.block_on(run_pipe_server(
        pipeline,
        &pipe_name,
        expected_parent_pid,
        idle_seconds,
        allowed_roots,
    ));
    0
}

fn is_parent_process_alive(parent_pid: u32) -> bool {
    if parent_pid == 0 {
        return false;
    }
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) {
            Ok(handle) => {
                let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
                let _ = CloseHandle(handle);
                alive
            }
            Err(_) => GetLastError() == ERROR_ACCESS_DENIED,
        }
    }
}

async fn run_pipe_server(
    mut pipeline: OcrPipeline,
    pipe_name: &str,
    expected_parent_pid: u32,
    idle_seconds: i64,
    allowed_roots: Vec<PathBuf>,
) {
    let pipe_path = format!(r"\\.\pipe\{pipe_name}");
    let last_used_ms = Arc::new(AtomicI64::new(now_epoch_ms()));
    let busy = Arc::new(AtomicBool::new(false));
    let idle_ms = idle_seconds.saturating_mul(1000);

    loop {
        // 即使 idle_seconds == 0（常驻模式），若父进程已退出/被强杀也立即退出，防孤儿残留
        if !is_parent_process_alive(expected_parent_pid) {
            break;
        }
        if idle_seconds > 0
            && !busy.load(Ordering::Acquire)
            && now_epoch_ms() - last_used_ms.load(Ordering::Acquire) >= idle_ms
        {
            break;
        }

        let server = match ServerOptions::new().max_instances(1).create(&pipe_path) {
            Ok(s) => s,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(80)).await;
                continue;
            }
        };

        let connected = {
            let connect_fut = server.connect();
            tokio::pin!(connect_fut);
            let mut parent_check = tokio::time::interval(Duration::from_secs(2));
            parent_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            parent_check.tick().await;

            loop {
                if idle_seconds > 0 {
                    let elapsed = (now_epoch_ms() - last_used_ms.load(Ordering::Acquire)).max(0);
                    if elapsed >= idle_ms {
                        return;
                    }
                    let remain = Duration::from_millis((idle_ms - elapsed).max(1) as u64);
                    tokio::select! {
                        res = &mut connect_fut => break res.is_ok(),
                        _ = tokio::time::sleep(remain) => return,
                        _ = parent_check.tick() => {
                            if !is_parent_process_alive(expected_parent_pid) {
                                return;
                            }
                        }
                    }
                } else {
                    tokio::select! {
                        res = &mut connect_fut => break res.is_ok(),
                        _ = parent_check.tick() => {
                            if !is_parent_process_alive(expected_parent_pid) {
                                return;
                            }
                        }
                    }
                }
            }
        };

        if !connected {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }

        // 强制校验命名管道对端进程 PID 必须等于父进程 PID，防止同机其他进程投递恶意请求
        if !verify_pipe_client_pid(&server, expected_parent_pid) {
            let _ = server.disconnect();
            continue;
        }

        let mut reader = BufReader::new(server);
        let mut req_line = String::new();
        let read_ok = matches!(
            tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut req_line)).await,
            Ok(Ok(n)) if n > 0
        );
        if !read_ok || req_line.trim().is_empty() {
            continue;
        }

        last_used_ms.store(now_epoch_ms(), Ordering::Release);
        let (reply_json, should_quit) = handle_pipe_request(
            &mut pipeline,
            req_line.trim(),
            &busy,
            &last_used_ms,
            &allowed_roots,
        );

        let reply_line = format!("{reply_json}\n");
        let _ = reader.get_mut().write_all(reply_line.as_bytes()).await;
        let _ = reader.get_mut().flush().await;
        drop(reader);

        if should_quit {
            break;
        }
    }
}

fn handle_pipe_request(
    pipeline: &mut OcrPipeline,
    req_line: &str,
    busy: &AtomicBool,
    last_used_ms: &AtomicI64,
    allowed_roots: &[PathBuf],
) -> (String, bool) {
    let doc: Value = match serde_json::from_str(req_line) {
        Ok(v) => v,
        Err(e) => {
            return (
                json!({ "ok": false, "error": format!("解析请求 JSON 失败：{e}") }).to_string(),
                false,
            );
        }
    };

    let cmd = doc.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
    if cmd.eq_ignore_ascii_case("ping") {
        return (
            json!({
                "ok": true,
                "modelDir": pipeline.model_dir,
                "useCls": pipeline.use_cls,
                "pid": std::process::id(),
            })
            .to_string(),
            false,
        );
    }

    if cmd.eq_ignore_ascii_case("quit") {
        return (json!({ "ok": true }).to_string(), true);
    }

    if cmd.eq_ignore_ascii_case("ocr") {
        let img = doc
            .get("image")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if img.is_empty() {
            return (
                json!({ "ok": false, "error": "缺少 image 参数" }).to_string(),
                false,
            );
        }
        let canon_img = match validate_ocr_image_path(Path::new(img), allowed_roots) {
            Ok(p) => p,
            Err(e) => {
                return (json!({ "ok": false, "error": e }).to_string(), false);
            }
        };
        busy.store(true, Ordering::Release);
        let t0 = Instant::now();
        let res = pipeline.recognize_file(&canon_img);
        busy.store(false, Ordering::Release);
        last_used_ms.store(now_epoch_ms(), Ordering::Release);
        return (
            json!({
                "ok": res.ok,
                "text": res.text,
                "lines": res.line_count,
                "elapsedMs": t0.elapsed().as_millis() as u64,
                "error": res.error,
            })
            .to_string(),
            false,
        );
    }

    (
        json!({ "ok": false, "error": format!("未知指令：{cmd}") }).to_string(),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_decode_and_box_sorting_work() {
        let charset: Vec<String> = vec!["".into(), "你".into(), "好".into(), "A".into()];
        // 4 steps x 4 classes (probabilities): [blank, '你', '你', '好']
        let raw = vec![
            0.9, 0.05, 0.03, 0.02, // blank
            0.05, 0.9, 0.03, 0.02, // 你
            0.05, 0.85, 0.05, 0.05, // 你 (duplicate -> skipped)
            0.02, 0.03, 0.9, 0.05, // 好
        ];
        let (text, score) = decode_ctc_greedy(&raw, 4, 4, &charset);
        assert_eq!(text, "你好");
        assert!(score > 0.85);

        let mut boxes = vec![
            OcrBox { x1: 100, y1: 12, x2: 180, y2: 32, score: 0.9 },
            OcrBox { x1: 10, y1: 60, x2: 90, y2: 80, score: 0.9 },
            OcrBox { x1: 10, y1: 10, x2: 80, y2: 30, score: 0.9 },
        ];
        sort_boxes_reading_order(&mut boxes);
        assert_eq!(boxes[0].x1, 10);
        assert_eq!(boxes[0].y1, 10);
        assert_eq!(boxes[1].x1, 100);
        assert_eq!(boxes[2].y1, 60);
    }

    #[test]
    fn pipe_token_validation_and_ocr_image_path_whitelist_work() {
        assert_eq!(
            parse_parent_pid_from_pipe_name("QuickTrans_OcrWorker_4242_abcdef123456"),
            Some(4242)
        );
        assert_eq!(
            parse_parent_pid_from_pipe_name("QuickTrans_OcrWorker_v1"),
            None
        );
        assert!(is_safe_pipe_token("QuickTrans_OcrWorker_4242_abcdef123456"));
        assert!(!is_safe_pipe_token(r"..\QuickTrans_OcrWorker_4242_abc"));

        let base = std::env::temp_dir().join(format!("qt_ocr_wl_{}", uuid::Uuid::new_v4()));
        let temp_qt = base.join("Temp").join("QuickTrans");
        let temp_evil = base.join("Temp").join("QuickTransEvil");
        let app_dir = base.join("AppDir");
        let outside_dir = base.join("Outside");
        fs::create_dir_all(&temp_qt).unwrap();
        fs::create_dir_all(&temp_evil).unwrap();
        fs::create_dir_all(app_dir.join("sub")).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();

        let ok_temp_img = temp_qt.join("qt_ocr_1.png");
        let ok_app_img = app_dir.join("sub").join("sample.png");
        let evil_prefix_img = temp_evil.join("qt_ocr_2.png");
        let outside_img = outside_dir.join("secret.png");
        for p in [&ok_temp_img, &ok_app_img, &evil_prefix_img, &outside_img] {
            fs::write(p, b"png").unwrap();
        }

        let roots = vec![temp_qt.clone(), app_dir.clone()];

        // 1. 白名单目录内（%TEMP%\QuickTrans\ 与程序目录）合法放行
        assert!(validate_ocr_image_path(&ok_temp_img, &roots).is_ok());
        assert!(validate_ocr_image_path(&ok_app_img, &roots).is_ok());

        // 2. 同前缀兄弟目录（QuickTransEvil）必须拒绝
        assert!(validate_ocr_image_path(&evil_prefix_img, &roots).is_err());

        // 3. `..` 路径穿越到白名单目录外必须拒绝
        let traversal = temp_qt.join("..").join("..").join("Outside").join("secret.png");
        assert!(validate_ocr_image_path(&traversal, &roots).is_err());

        // 4. 任意外部绝对路径必须拒绝
        assert!(validate_ocr_image_path(&outside_img, &roots).is_err());

        // 5. 服务端连接 PID 校验：绑定父进程 PID 后能真实通过 GetNamedPipeClientProcessId 验证本进程客户端
        let pipe_name = format!(
            "QuickTrans_OcrWorker_{}_{}",
            std::process::id(),
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let pipe_path = format!(r"\\.\pipe\{pipe_name}");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let server = ServerOptions::new()
                .max_instances(1)
                .create(&pipe_path)
                .unwrap();
            let client = tokio::net::windows::named_pipe::ClientOptions::new()
                .open(&pipe_path)
                .unwrap();
            server.connect().await.unwrap();
            assert!(verify_pipe_client_pid(&server, std::process::id()));
            assert!(!verify_pipe_client_pid(&server, std::process::id().wrapping_add(1)));
            drop(client);
        });

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parent_process_liveness_detects_live_and_exited_pid() {
        assert!(is_parent_process_alive(std::process::id()));
        assert!(!is_parent_process_alive(0));

        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "exit", "0"])
            .spawn()
            .unwrap();
        let exited_pid = child.id();
        let _ = child.wait();
        assert!(!is_parent_process_alive(exited_pid));
    }
}
