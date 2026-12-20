use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use crate::core::config::{AppConfig, VisionModelEntry};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GgufHeaderInfo {
    pub architecture: String,
    pub general_type: String,
    pub name: String,
    pub basename: String,
    pub projector_type: String,
    pub has_vision_encoder: bool,
    pub projection_dim: i32,
    pub embedding_length: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub file_path: PathBuf,
    pub display_name: String,
    pub size_bytes: u64,
    pub quant: String,
    pub is_custom_path: bool,
    pub mmproj_path: Option<PathBuf>,
}

impl ModelInfo {
    pub fn has_vision(&self) -> bool {
        self.mmproj_path.as_ref().is_some_and(|p| p.exists())
    }

    pub fn mmproj_file_name(&self) -> String {
        self.mmproj_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn size_text(&self) -> String {
        if self.size_bytes >= 1024 * 1024 * 1024 {
            format!("{:.2} GB", self.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0))
        } else {
            format!("{:.0} MB", self.size_bytes as f64 / (1024.0 * 1024.0))
        }
    }
}

#[derive(Clone)]
struct CachedMeta {
    mtime_nanos: u128,
    len: u64,
    info: GgufHeaderInfo,
}

static META_CACHE: OnceLock<Mutex<HashMap<String, CachedMeta>>> = OnceLock::new();

fn meta_cache() -> &'static Mutex<HashMap<String, CachedMeta>> {
    META_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn is_mmproj_or_clip_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.contains("mmproj") || name.starts_with("clip-") || name.contains("-clip-") {
        return true;
    }
    if path.is_file()
        && let Some(meta) = read_gguf_metadata(path)
    {
        return meta.general_type.eq_ignore_ascii_case("mmproj")
            || meta.architecture.eq_ignore_ascii_case("clip")
            || meta.has_vision_encoder;
    }
    false
}

pub fn guess_quant(file_name: &str) -> String {
    let upper = file_name.to_ascii_uppercase();
    const KNOWN: [&str; 31] = [
        "UD-Q8_K_XL",
        "UD-Q6_K_XL",
        "UD-Q5_K_XL",
        "UD-Q4_K_XL",
        "UD-Q4_K_M",
        "IQ4_XS",
        "IQ4_NL",
        "IQ3_XXS",
        "IQ3_XS",
        "IQ2_XXS",
        "1.25-BIT",
        "1.58-BIT",
        "2BIT",
        "Q8_0",
        "Q6_K_XL",
        "Q6_K",
        "Q5_K_M",
        "Q5_K_S",
        "Q5KM",
        "Q5KS",
        "Q4_K_XL",
        "Q4_K_M",
        "Q4_K_S",
        "Q4KM",
        "Q4KS",
        "Q4_0",
        "Q3_K_M",
        "Q2_K",
        "BF16",
        "FP16",
        "F16",
    ];
    for q in KNOWN {
        if upper.contains(q) {
            return q.to_string();
        }
    }
    String::new()
}

fn normalize_win_path_str(p: &Path) -> String {
    let canon = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = canon.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    s.strip_prefix(r"\\?\")
        .unwrap_or(&s)
        .trim_end_matches('\\')
        .to_string()
}

/// Windows 大小写不敏感的目录包含校验（处理 `\\?\` 与 `/` 差异）
pub fn is_under_dir(path: &Path, dir: &Path) -> bool {
    let p = normalize_win_path_str(path);
    let d = normalize_win_path_str(dir);
    if d.is_empty() {
        return false;
    }
    p == d || p.starts_with(&format!("{d}\\"))
}

/// 启动时确保 `text-models/` 与 `vision-models/` 存在，并自动迁移旧版 `models/` 目录下的 GGUF 模型
pub fn ensure_and_migrate_model_dirs(base_dir: &Path) {
    let text_dir = base_dir.join("text-models");
    let vision_dir = base_dir.join("vision-models");
    let _ = fs::create_dir_all(&text_dir);
    let _ = fs::create_dir_all(&vision_dir);

    let legacy_dir = base_dir.join("models");
    if !legacy_dir.is_dir() {
        return;
    }

    // 1. 先处理旧 models/ 下的子目录：包含 mmproj 的整体迁到 vision-models/，其余 GGUF 迁到 text-models/
    if let Ok(rd) = fs::read_dir(&legacy_dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_dir() {
                let ggufs = list_top_ggufs(&p);
                if ggufs.is_empty() {
                    continue;
                }
                let has_mm = ggufs.iter().any(|g| is_mmproj_or_clip_file(g));
                let dest_parent = if has_mm { &vision_dir } else { &text_dir };
                let dest = dest_parent.join(entry.file_name());
                if !dest.exists() {
                    let _ = fs::rename(&p, &dest);
                }
            }
        }
    }

    // 2. 处理旧 models/ 顶层散放的 .gguf 文件
    let top_ggufs = list_top_ggufs(&legacy_dir);
    if !top_ggufs.is_empty() {
        let has_mm = top_ggufs.iter().any(|g| is_mmproj_or_clip_file(g));
        let dest_dir = if has_mm { &vision_dir } else { &text_dir };
        for g in top_ggufs {
            if let Some(fname) = g.file_name() {
                let dst = dest_dir.join(fname);
                if !dst.exists() {
                    let _ = fs::rename(&g, &dst);
                }
            }
        }
    }
}

/// 在常见外部模型目录（LM Studio / Ollama / HuggingFace / ModelScope 等）中自动发现可用 GGUF 模型
pub fn discover_common_model_files(base_dir: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(home) = std::env::var("USERPROFILE") {
        let h = PathBuf::from(home);
        roots.push(h.join(".lmstudio").join("models"));
        roots.push(h.join(".cache").join("lm-studio").join("models"));
        roots.push(h.join(".cache").join("huggingface").join("hub"));
        roots.push(h.join(".cache").join("modelscope").join("hub"));
        roots.push(h.join(".ollama").join("models").join("blobs"));
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        roots.push(PathBuf::from(local_app).join("LM Studio").join("models"));
    }

    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        walk_ggufs_bounded(&root, 0, 4, &mut |p| {
            if is_under_dir(p, base_dir) || is_mmproj_or_clip_file(p) {
                return;
            }
            let Ok(meta) = fs::metadata(p) else {
                return;
            };
            // 仅收集 >= 64 MB 的主模型文件，避免误扫小测试文件
            if meta.len() < 64 * 1024 * 1024 {
                return;
            }
            let key = normalize_win_path_str(p);
            if seen.insert(key) {
                found.push(p.to_path_buf());
            }
        });
    }
    found
}

fn walk_ggufs_bounded(dir: &Path, depth: usize, max_depth: usize, on_file: &mut impl FnMut(&Path)) {
    if depth > max_depth {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_dir() {
            walk_ggufs_bounded(&p, depth + 1, max_depth, on_file);
        } else if p.is_file()
            && p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        {
            on_file(&p);
        }
    }
}

/// 基础 GGUF 文件头校验（≥64 KB 且前 4 字节为 "GGUF"）
pub fn validate_gguf_header(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err("模型文件不存在".into());
    }
    let meta = fs::metadata(path).map_err(|e| format!("无法读取模型文件：{e}"))?;
    if meta.len() < 64 * 1024 {
        return Err("模型文件体积过小，可能未下载完整或已损坏。".into());
    }
    let mut file = File::open(path).map_err(|e| format!("无法读取模型文件：{e}"))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .map_err(|_| "模型文件格式无效（缺少 GGUF 文件头），可能下载损坏或不是有效的 .gguf 模型。".to_string())?;
    if &magic != b"GGUF" {
        return Err("模型文件格式无效（缺少 GGUF 文件头），可能下载损坏或不是有效的 .gguf 模型。".into());
    }
    Ok(())
}

/// 纯内存 64KB 缓冲 GGUF 头部高速顺序读取器（对标 EngineManager.FastGgufReader）
struct FastGgufReader {
    file: File,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    file_len: u64,
    file_pos: u64,
}

impl FastGgufReader {
    fn new(file: File, file_len: u64) -> Self {
        Self {
            file,
            buf: vec![0u8; 65536],
            pos: 0,
            len: 0,
            file_len,
            file_pos: 0,
        }
    }

    fn position(&self) -> u64 {
        self.file_pos - (self.len - self.pos) as u64
    }

    fn ensure(&mut self, needed: usize) -> io::Result<()> {
        if self.len - self.pos >= needed {
            return Ok(());
        }
        let rem = self.len - self.pos;
        if rem > 0 && self.pos > 0 {
            self.buf.copy_within(self.pos..self.len, 0);
        }
        self.pos = 0;
        self.len = rem;
        while self.len < needed {
            let n = self.file.read(&mut self.buf[self.len..])?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            self.len += n;
            self.file_pos += n as u64;
        }
        Ok(())
    }

    fn read_u8(&mut self) -> io::Result<u8> {
        self.ensure(1)?;
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn read_u16(&mut self) -> io::Result<u16> {
        self.ensure(2)?;
        let v = u16::from_le_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    fn read_i16(&mut self) -> io::Result<i16> {
        self.ensure(2)?;
        let v = i16::from_le_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    fn read_u32(&mut self) -> io::Result<u32> {
        self.ensure(4)?;
        let b = &self.buf[self.pos..self.pos + 4];
        let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        self.pos += 4;
        Ok(v)
    }

    fn read_i32(&mut self) -> io::Result<i32> {
        self.ensure(4)?;
        let b = &self.buf[self.pos..self.pos + 4];
        let v = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        self.pos += 4;
        Ok(v)
    }

    fn read_u64(&mut self) -> io::Result<u64> {
        self.ensure(8)?;
        let b = &self.buf[self.pos..self.pos + 8];
        let v = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        self.pos += 8;
        Ok(v)
    }

    fn read_i64(&mut self) -> io::Result<i64> {
        self.ensure(8)?;
        let b = &self.buf[self.pos..self.pos + 8];
        let v = i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        self.pos += 8;
        Ok(v)
    }

    fn skip(&mut self, count: u64) -> io::Result<()> {
        if count == 0 {
            return Ok(());
        }
        let rem = (self.len - self.pos) as u64;
        if count <= rem {
            self.pos += count as usize;
            return Ok(());
        }
        let target = self
            .position()
            .checked_add(count)
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "overflow"))?;
        if target > self.file_len {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "skip eof"));
        }
        self.pos = 0;
        self.len = 0;
        self.file.seek(SeekFrom::Start(target))?;
        self.file_pos = target;
        Ok(())
    }

    fn read_string(&mut self) -> io::Result<String> {
        let n = self.read_u64()?;
        if n > 16_777_216 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "string too long"));
        }
        if n == 0 {
            return Ok(String::new());
        }
        let len = n as usize;
        if len <= self.buf.len() {
            self.ensure(len)?;
            let s = String::from_utf8_lossy(&self.buf[self.pos..self.pos + len]).into_owned();
            self.pos += len;
            return Ok(s);
        }
        let mut dst = vec![0u8; len];
        let mut copied = 0;
        let rem = self.len - self.pos;
        if rem > 0 {
            let take = rem.min(len);
            dst[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            copied += take;
        }
        while copied < len {
            let r = self.file.read(&mut dst[copied..])?;
            if r == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            copied += r;
            self.file_pos += r as u64;
        }
        Ok(String::from_utf8_lossy(&dst).into_owned())
    }
}

const MAX_GGUF_ARRAY_DEPTH: usize = 64;

fn is_int_scalar_type(t: u32) -> bool {
    matches!(t, 0..=5 | 10 | 11)
}

fn scalar_size(t: u32) -> Option<u64> {
    match t {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn skip_value(r: &mut FastGgufReader, t: u32) -> io::Result<()> {
    skip_value_depth(r, t, 0)
}

fn skip_value_depth(r: &mut FastGgufReader, t: u32, depth: usize) -> io::Result<()> {
    if depth > MAX_GGUF_ARRAY_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "gguf array nesting too deep",
        ));
    }
    if let Some(sz) = scalar_size(t) {
        return r.skip(sz);
    }
    if t == 8 {
        let sn = r.read_u64()?;
        if sn > 67_108_864 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "string out of bounds"));
        }
        return r.skip(sn);
    }
    if t == 9 {
        let elem_type = r.read_u32()?;
        let count = r.read_u64()?;
        if count > 50_000_000 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "array too large"));
        }
        if let Some(elem_sz) = scalar_size(elem_type) {
            let total = count
                .checked_mul(elem_sz)
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "overflow"))?;
            return r.skip(total);
        }
        for _ in 0..count {
            skip_value_depth(r, elem_type, depth + 1)?;
        }
        return Ok(());
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown gguf type {t}")))
}

fn read_int_scalar(r: &mut FastGgufReader, t: u32) -> io::Result<i32> {
    Ok(match t {
        0 => r.read_u8()? as i32,
        1 => (r.read_u8()? as i8) as i32,
        2 => r.read_u16()? as i32,
        3 => r.read_i16()? as i32,
        4 => i32::try_from(r.read_u32()?).unwrap_or(0),
        5 => r.read_i32()?,
        10 => i32::try_from(r.read_u64()?).unwrap_or(0),
        11 => i32::try_from(r.read_i64()?).unwrap_or(0),
        other => {
            if let Some(sz) = scalar_size(other) {
                r.skip(sz)?;
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("non-integer scalar type {other}"),
                ));
            }
            0
        }
    })
}

/// 读取并缓存 GGUF 文件头的架构、名称与视觉投影维度（遇到 tokenizer.* 提前中止，防回退 §6.24）
pub fn read_gguf_metadata(path: &Path) -> Option<GgufHeaderInfo> {
    let meta = fs::metadata(path).ok()?;
    let file_len = meta.len();
    if file_len < 24 {
        return None;
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let key_str = path.to_string_lossy().to_ascii_lowercase();

    if let Ok(guard) = meta_cache().lock()
        && let Some(cached) = guard.get(&key_str)
        && cached.mtime_nanos == mtime_nanos
        && cached.len == file_len
    {
        return Some(cached.info.clone());
    }

    let file = File::open(path).ok()?;
    let mut r = FastGgufReader::new(file, file_len);

    let magic = r.read_u32().ok()?;
    if magic != 0x4655_4747 {
        return None;
    }
    let version = r.read_u32().ok()?;
    if !(2..=3).contains(&version) {
        return None;
    }
    let _tensor_count = r.read_u64().ok()?;
    let kv_count = r.read_u64().ok()?;
    if kv_count > 100_000 {
        return None;
    }

    let mut info = GgufHeaderInfo::default();
    for _ in 0..kv_count {
        if r.position() >= file_len {
            break;
        }
        let key = r.read_string().ok()?;
        let val_type = r.read_u32().ok()?;

        if key.starts_with("tokenizer.")
            && !info.architecture.is_empty()
            && (info.embedding_length > 0
                || info.projection_dim > 0
                || info.architecture.eq_ignore_ascii_case("clip")
                || info.general_type.eq_ignore_ascii_case("mmproj"))
        {
            break;
        }

        match (val_type, key.as_str()) {
            (8, "general.architecture") => info.architecture = r.read_string().ok()?,
            (8, "general.type") => info.general_type = r.read_string().ok()?,
            (8, "general.name") => info.name = r.read_string().ok()?,
            (8, "general.basename") => info.basename = r.read_string().ok()?,
            (8, "clip.projector_type") => info.projector_type = r.read_string().ok()?,
            (7, "clip.has_vision_encoder") => info.has_vision_encoder = r.read_u8().ok()? != 0,
            (t, "clip.vision.projection_dim") if is_int_scalar_type(t) => {
                info.projection_dim = read_int_scalar(&mut r, t).ok()?;
            }
            (t, k)
                if k.ends_with(".embedding_length")
                    && !k.starts_with("clip.")
                    && is_int_scalar_type(t) =>
            {
                info.embedding_length = read_int_scalar(&mut r, t).ok()?;
            }
            _ => {
                skip_value(&mut r, val_type).ok()?;
            }
        }
    }

    if let Ok(mut guard) = meta_cache().lock() {
        guard.insert(
            key_str,
            CachedMeta {
                mtime_nanos,
                len: file_len,
                info: info.clone(),
            },
        );
    }
    Some(info)
}

/// 校验 mmproj 与主模型架构/投影维度是否兼容（防回退 §6.17）
pub fn is_compatible_mmproj(main_path: &Path, mmproj_path: &Path) -> Result<(), String> {
    let (Some(main), Some(mm)) = (read_gguf_metadata(main_path), read_gguf_metadata(mmproj_path))
    else {
        return Ok(());
    };
    let mm_file = mmproj_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    if !mm.general_type.is_empty()
        && !mm.general_type.eq_ignore_ascii_case("mmproj")
        && !mm.architecture.eq_ignore_ascii_case("clip")
    {
        return Err(format!("'{mm_file}' 不是有效的 mmproj 视觉投影文件"));
    }

    if mm.projection_dim > 0
        && main.embedding_length > 0
        && mm.projection_dim != main.embedding_length
    {
        return Err(format!(
            "视觉投影维度 ({}) 与主模型隐藏层维度 ({}) 不匹配",
            mm.projection_dim, main.embedding_length
        ));
    }

    if !mm.projector_type.is_empty() && !main.architecture.is_empty() {
        let proj = mm.projector_type.to_ascii_lowercase();
        let arch = main.architecture.to_ascii_lowercase();
        let incompatible = (proj.contains("qwen") && !arch.contains("qwen"))
            || (proj.contains("gemma") && !arch.contains("gemma"))
            || (proj.contains("hunyuan") && !arch.contains("hunyuan"))
            || (proj.contains("paddle") && !arch.contains("paddle"))
            || (proj.contains("pixtral") && !arch.contains("mistral") && !arch.contains("llama"))
            || (proj.contains("internvl") && !arch.contains("intern") && !arch.contains("qwen"))
            || (proj.contains("minicpm") && !arch.contains("minicpm") && !arch.contains("qwen"));
        if incompatible {
            return Err(format!(
                "视觉投影类型 ({}) 与主模型架构 ({}) 不兼容",
                mm.projector_type, main.architecture
            ));
        }
    }

    Ok(())
}

fn normalize_model_id(s: &str) -> String {
    s.to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect()
}

const QUANT_SUFFIX_TOKENS: [&str; 18] = [
    "mmproj", "ud", "q4_k_xl", "q4_k_m", "q4_k_s", "q4_0", "q5_k_m", "q5_k_s", "q6_k", "q8_0",
    "q3_k_m", "q2_k", "iq4_xs", "iq4_nl", "fp16", "bf16", "f16", "f32",
];

fn normalize_mmproj_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let parts: Vec<&str> = stem.split(['-', '_', ' ']).filter(|p| !p.is_empty()).collect();
    let mut kept = String::new();
    let mut i = 0;
    while i < parts.len() {
        // 优先匹配多段量化后缀（如 q4_k_xl / q4_k_m / q8_0），避免按 '_' 切分后变成死代码
        let mut skip = 0;
        for len in (1..=3).rev() {
            if i + len <= parts.len() {
                let cand = parts[i..i + len].join("_");
                if QUANT_SUFFIX_TOKENS.contains(&cand.as_str()) {
                    skip = len;
                    break;
                }
            }
        }
        if skip > 0 {
            i += skip;
        } else {
            kept.push_str(parts[i]);
            i += 1;
        }
    }
    normalize_model_id(&kept)
}

pub fn find_best_matching_mmproj(
    main_path: &Path,
    candidates: &[PathBuf],
    allow_single_pair_fallback: bool,
) -> Option<PathBuf> {
    if candidates.is_empty() {
        return None;
    }
    let main_meta = read_gguf_metadata(main_path);
    let main_file_norm = normalize_model_id(
        &main_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    let main_name_norm = main_meta
        .as_ref()
        .map(|m| normalize_model_id(&m.name))
        .unwrap_or_default();
    let main_base_norm = main_meta
        .as_ref()
        .map(|m| normalize_model_id(&m.basename))
        .unwrap_or_default();

    let threshold = if allow_single_pair_fallback { 40 } else { 60 };
    let mut best: Option<(i32, bool, PathBuf)> = None;

    for mm in candidates {
        if is_compatible_mmproj(main_path, mm).is_err() {
            continue;
        }
        let mm_meta = read_gguf_metadata(mm);
        let mm_name_norm = mm_meta
            .as_ref()
            .map(|m| normalize_model_id(&m.name))
            .unwrap_or_default();
        let mm_base_norm = mm_meta
            .as_ref()
            .map(|m| normalize_model_id(&m.basename))
            .unwrap_or_default();
        let mm_stem_norm = normalize_mmproj_stem(mm);

        let mut score = 0;
        let mut stem_matched = false;

        if (mm_name_norm.len() >= 3
            && (mm_name_norm == main_name_norm || mm_name_norm == main_base_norm))
            || (mm_base_norm.len() >= 3
                && (mm_base_norm == main_name_norm || mm_base_norm == main_base_norm))
        {
            score = 100;
        } else if (mm_name_norm.len() >= 4
            && (main_file_norm.contains(&mm_name_norm)
                || (main_name_norm.len() >= 4 && main_name_norm.contains(&mm_name_norm))))
            || (mm_base_norm.len() >= 4
                && (main_file_norm.contains(&mm_base_norm)
                    || (main_name_norm.len() >= 4 && main_name_norm.contains(&mm_base_norm))))
        {
            score = 80;
        } else if mm_stem_norm.len() >= 4 && main_file_norm.contains(&mm_stem_norm) {
            score = 60;
            stem_matched = true;
        } else if allow_single_pair_fallback && candidates.len() == 1 {
            score = 40;
        }

        if mm_stem_norm.len() >= 4 && main_file_norm.contains(&mm_stem_norm) {
            stem_matched = true;
        }
        if score < threshold {
            continue;
        }

        let replace = match &best {
            None => true,
            Some((bs, bstem, bpath)) => {
                score > *bs
                    || (score == *bs && stem_matched && !*bstem)
                    || (score == *bs
                        && stem_matched == *bstem
                        && mm.to_string_lossy().to_ascii_lowercase()
                            < bpath.to_string_lossy().to_ascii_lowercase())
            }
        };
        if replace {
            best = Some((score, stem_matched, mm.clone()));
        }
    }

    best.map(|(_, _, p)| p)
}

fn list_top_ggufs(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        })
        .collect()
}

/// 严格隔离扫描纯文本模型目录（text-models/ 及自定义纯文本路径，防回退 §6.23）
pub fn scan_text_models(
    base_dir: &Path,
    extra_paths: &[String],
    hidden_names: &[String],
) -> Vec<ModelInfo> {
    let text_dir = base_dir.join("text-models");
    let hidden: HashSet<String> = hidden_names
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut seen = HashSet::new();
    let mut list = Vec::new();

    let mut try_add = |path: PathBuf, is_custom: bool| {
        if is_mmproj_or_clip_file(&path) || !path.is_file() {
            return;
        }
        let Ok(meta) = fs::metadata(&path) else {
            return;
        };
        let display = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !is_custom && hidden.contains(&display.to_ascii_lowercase()) {
            return;
        }
        let norm_key = path.to_string_lossy().to_ascii_lowercase();
        if !seen.insert(norm_key) {
            return;
        }
        let fname = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        list.push(ModelInfo {
            file_path: path,
            display_name: display,
            size_bytes: meta.len(),
            quant: guess_quant(&fname),
            is_custom_path: is_custom,
            mmproj_path: None,
        });
    };

    if text_dir.is_dir() {
        for f in list_top_ggufs(&text_dir) {
            try_add(f, false);
        }
        if let Ok(rd) = fs::read_dir(&text_dir) {
            for entry in rd.filter_map(|e| e.ok()) {
                if entry.path().is_dir() {
                    for f in list_top_ggufs(&entry.path()) {
                        try_add(f, false);
                    }
                }
            }
        }
    }

    for raw in extra_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if p.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        {
            try_add(p, true);
        }
    }

    list.sort_by_key(|a| std::cmp::Reverse(a.size_bytes));
    list
}

/// 严格隔离扫描视觉一体模型目录（vision-models/ 自动配对 mmproj + 自定义配对）
pub fn scan_vision_models(
    base_dir: &Path,
    custom_visions: &[VisionModelEntry],
    hidden_names: &[String],
) -> Vec<ModelInfo> {
    let vision_dir = base_dir.join("vision-models");
    let hidden: HashSet<String> = hidden_names
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut seen = HashSet::new();
    let mut list = Vec::new();

    let mut try_add = |main_p: PathBuf, mm_p: PathBuf, display_override: Option<&str>, is_custom: bool| {
        if is_mmproj_or_clip_file(&main_p) || !main_p.is_file() || !mm_p.is_file() {
            return;
        }
        let (Ok(m_main), Ok(m_mm)) = (fs::metadata(&main_p), fs::metadata(&mm_p)) else {
            return;
        };
        let display = display_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                main_p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        if !is_custom && hidden.contains(&display.to_ascii_lowercase()) {
            return;
        }
        let norm_key = main_p.to_string_lossy().to_ascii_lowercase();
        if !seen.insert(norm_key) {
            return;
        }
        let fname = main_p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        list.push(ModelInfo {
            file_path: main_p,
            display_name: display,
            size_bytes: m_main.len() + m_mm.len(),
            quant: guess_quant(&fname),
            is_custom_path: is_custom,
            mmproj_path: Some(mm_p),
        });
    };

    for v in custom_visions {
        if v.model_path.trim().is_empty() || v.mmproj_path.trim().is_empty() {
            continue;
        }
        let mp = PathBuf::from(v.model_path.trim());
        let mm = PathBuf::from(v.mmproj_path.trim());
        let is_custom = !is_under_dir(&mp, &vision_dir);
        try_add(mp, mm, Some(&v.display_name), is_custom);
    }

    if vision_dir.is_dir() {
        let mut scan_folder = |folder: &Path, single_folder_pair: bool| {
            let ggufs = list_top_ggufs(folder);
            if ggufs.is_empty() {
                return;
            }
            let mms: Vec<PathBuf> = ggufs
                .iter()
                .filter(|p| is_mmproj_or_clip_file(p))
                .cloned()
                .collect();
            let mains: Vec<PathBuf> = ggufs
                .into_iter()
                .filter(|p| !is_mmproj_or_clip_file(p))
                .collect();
            let fallback = if single_folder_pair {
                mains.len() == 1 && mms.len() == 1
            } else {
                mains.len() == 1
            };
            for main_p in mains {
                if let Some(matched) = find_best_matching_mmproj(&main_p, &mms, fallback) {
                    try_add(main_p, matched, None, false);
                }
            }
        };

        scan_folder(&vision_dir, false);
        if let Ok(rd) = fs::read_dir(&vision_dir) {
            for entry in rd.filter_map(|e| e.ok()) {
                if entry.path().is_dir() {
                    scan_folder(&entry.path(), true);
                }
            }
        }
    }

    list.sort_by_key(|a| std::cmp::Reverse(a.size_bytes));
    list
}

pub fn sort_models(models: &mut [ModelInfo], order: &str) {
    match order.to_ascii_lowercase().as_str() {
        "size_asc" | "sizeasc" => models.sort_by_key(|a| a.size_bytes),
        "name_asc" | "nameasc" | "name" => models.sort_by(|a, b| {
            a.display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase())
        }),
        "name_desc" | "namedesc" => models.sort_by(|a, b| {
            b.display_name
                .to_ascii_lowercase()
                .cmp(&a.display_name.to_ascii_lowercase())
        }),
        _ => models.sort_by_key(|a| std::cmp::Reverse(a.size_bytes)),
    }
}

pub fn resolve_selected_model(base_dir: &Path, cfg: &AppConfig) -> Option<ModelInfo> {
    if cfg.is_vision_work_mode() {
        let list = scan_vision_models(base_dir, &cfg.custom_vision_models, &cfg.hidden_vision_models);
        list.iter()
            .find(|m| m.display_name.eq_ignore_ascii_case(&cfg.selected_vision_model))
            .cloned()
            .or_else(|| list.into_iter().next())
    } else {
        let list = scan_text_models(base_dir, &cfg.custom_model_paths, &cfg.hidden_text_models);
        list.iter()
            .find(|m| m.display_name.eq_ignore_ascii_case(&cfg.selected_model))
            .cloned()
            .or_else(|| list.into_iter().next())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_test_gguf(path: &Path, kvs: &[(&str, &str)], int_kvs: &[(&str, u32)], pad_to: usize) {
        let mut f = File::create(path).unwrap();
        f.write_all(b"GGUF").unwrap();
        f.write_all(&3u32.to_le_bytes()).unwrap(); // version 3
        f.write_all(&0u64.to_le_bytes()).unwrap(); // tensor_count
        let total_kv = (kvs.len() + int_kvs.len()) as u64;
        f.write_all(&total_kv.to_le_bytes()).unwrap();

        for (k, v) in kvs {
            f.write_all(&(k.len() as u64).to_le_bytes()).unwrap();
            f.write_all(k.as_bytes()).unwrap();
            f.write_all(&8u32.to_le_bytes()).unwrap(); // string
            f.write_all(&(v.len() as u64).to_le_bytes()).unwrap();
            f.write_all(v.as_bytes()).unwrap();
        }
        for (k, v) in int_kvs {
            f.write_all(&(k.len() as u64).to_le_bytes()).unwrap();
            f.write_all(k.as_bytes()).unwrap();
            f.write_all(&4u32.to_le_bytes()).unwrap(); // u32
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        let pos = f.stream_position().unwrap() as usize;
        if pos < pad_to {
            f.write_all(&vec![0u8; pad_to - pos]).unwrap();
        }
    }

    #[test]
    fn gguf_header_validation_and_mmproj_compatibility() {
        let dir = std::env::temp_dir().join(format!("qt_gguf_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let main_qwen = dir.join("Qwen3-VL-4B-Q4_K_M.gguf");
        let mm_qwen = dir.join("mmproj-Qwen3-VL-4B-F16.gguf");
        let mm_gemma = dir.join("mmproj-Gemma3-F16.gguf");
        let bad_file = dir.join("corrupt.gguf");

        write_test_gguf(
            &main_qwen,
            &[
                ("general.architecture", "qwen3vl"),
                ("general.name", "Qwen3-VL-4B"),
            ],
            &[("qwen3vl.embedding_length", 2560)],
            70 * 1024,
        );
        write_test_gguf(
            &mm_qwen,
            &[
                ("general.architecture", "clip"),
                ("general.type", "mmproj"),
                ("general.name", "Qwen3-VL-4B"),
                ("clip.projector_type", "qwen3vl_merger"),
            ],
            &[("clip.vision.projection_dim", 2560)],
            70 * 1024,
        );
        write_test_gguf(
            &mm_gemma,
            &[
                ("general.architecture", "clip"),
                ("general.type", "mmproj"),
                ("clip.projector_type", "gemma3"),
            ],
            &[("clip.vision.projection_dim", 2048)],
            70 * 1024,
        );
        fs::write(&bad_file, b"<html>not a gguf</html>").unwrap();

        assert!(validate_gguf_header(&main_qwen).is_ok());
        assert!(validate_gguf_header(&bad_file).is_err());

        let meta = read_gguf_metadata(&main_qwen).unwrap();
        assert_eq!(meta.architecture, "qwen3vl");
        assert_eq!(meta.embedding_length, 2560);

        assert!(is_compatible_mmproj(&main_qwen, &mm_qwen).is_ok());
        assert!(is_compatible_mmproj(&main_qwen, &mm_gemma).is_err());

        let best = find_best_matching_mmproj(&main_qwen, &[mm_gemma.clone(), mm_qwen.clone()], false);
        assert_eq!(best, Some(mm_qwen));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gguf_deeply_nested_array_fails_safely_without_stack_overflow() {
        let dir = std::env::temp_dir().join(format!("qt_gguf_nest_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("deep_nested.gguf");

        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&1u64.to_le_bytes()); // 1 kv
        let k = b"evil.nested";
        buf.extend_from_slice(&(k.len() as u64).to_le_bytes());
        buf.extend_from_slice(k);
        // 200 层嵌套 GGUF_TYPE_ARRAY(9) of ARRAY(9), count=1
        for _ in 0..200 {
            buf.extend_from_slice(&9u32.to_le_bytes());
            buf.extend_from_slice(&9u32.to_le_bytes());
            buf.extend_from_slice(&1u64.to_le_bytes());
        }
        buf.extend_from_slice(&4u32.to_le_bytes()); // inner u32 array
        buf.extend_from_slice(&1u64.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        fs::write(&p, buf).unwrap();

        let info = read_gguf_metadata(&p);
        let _ = fs::remove_dir_all(&dir);
        assert!(info.is_none(), "deeply nested array must be rejected safely");
    }

    #[test]
    fn mmproj_underscore_quant_suffix_pairing_and_float_projection_dim() {
        assert_eq!(
            normalize_mmproj_stem(Path::new("mmproj-Qwen3-VL-4B-Q8_0.gguf")),
            "qwen3vl4b"
        );
        assert_eq!(
            normalize_mmproj_stem(Path::new("mmproj-Qwen3-VL-4B-UD-Q4_K_XL.gguf")),
            "qwen3vl4b"
        );
        assert_eq!(
            normalize_mmproj_stem(Path::new("mmproj_Qwen3_VL_4B_Q4_K_M.gguf")),
            "qwen3vl4b"
        );

        let dir = std::env::temp_dir().join(format!("qt_gguf_pair_flt_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let main_a = dir.join("Qwen3-VL-4B-Q4_K_M.gguf");
        let mm_a = dir.join("mmproj-Qwen3-VL-4B-Q8_0.gguf");
        let mm_b = dir.join("mmproj-Other-VL-2B-F16.gguf");
        write_test_gguf(
            &main_a,
            &[("general.architecture", "qwen3vl")],
            &[("qwen3vl.embedding_length", 2560)],
            0,
        );
        write_test_gguf(
            &mm_a,
            &[("general.architecture", "clip")],
            &[("clip.vision.projection_dim", 2560)],
            0,
        );
        write_test_gguf(
            &mm_b,
            &[("general.architecture", "clip")],
            &[("clip.vision.projection_dim", 2560)],
            0,
        );
        let matched =
            find_best_matching_mmproj(&main_a, &[mm_b.clone(), mm_a.clone()], false);
        assert_eq!(matched.as_deref(), Some(mm_a.as_path()));

        // FLOAT32 类型的 clip.vision.projection_dim 必须正确推进流游标，不破坏后续 KV 读取
        let p_flt = dir.join("clip_float.gguf");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&2u64.to_le_bytes());
        let k1 = b"clip.vision.projection_dim";
        buf.extend_from_slice(&(k1.len() as u64).to_le_bytes());
        buf.extend_from_slice(k1);
        buf.extend_from_slice(&6u32.to_le_bytes()); // FLOAT32
        buf.extend_from_slice(&2560.0f32.to_le_bytes());
        let k2 = b"general.architecture";
        buf.extend_from_slice(&(k2.len() as u64).to_le_bytes());
        buf.extend_from_slice(k2);
        buf.extend_from_slice(&8u32.to_le_bytes());
        buf.extend_from_slice(&4u64.to_le_bytes());
        buf.extend_from_slice(b"clip");
        fs::write(&p_flt, buf).unwrap();

        let info = read_gguf_metadata(&p_flt).expect("FLOAT32 projection_dim must not desync");
        assert_eq!(info.architecture, "clip");

        let _ = fs::remove_dir_all(&dir);
    }
}
