use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ComponentFile {
    pub file_name: String,
    pub size_bytes: u64,
    pub url: String,
    pub mirror_url: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ComponentItem {
    pub id: String,
    pub group_id: String,
    pub variant_label: String,
    pub name: String,
    pub description: String,
    /// engine / model / vision-model / ocr-engine / ocr-model
    pub kind: String,
    pub size_bytes: u64,
    pub url: String,
    pub mirror_url: String,
    pub sha256: String,
    pub target: String,
    /// zip / none / multi
    pub archive_kind: String,
    pub check_file: String,
    pub match_prefixes: Vec<String>,
    pub files: Vec<ComponentFile>,
}

impl Default for ComponentItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            group_id: String::new(),
            variant_label: String::new(),
            name: String::new(),
            description: String::new(),
            kind: "model".into(),
            size_bytes: 0,
            url: String::new(),
            mirror_url: String::new(),
            sha256: String::new(),
            target: String::new(),
            archive_kind: "zip".into(),
            check_file: String::new(),
            match_prefixes: Vec::new(),
            files: Vec::new(),
        }
    }
}

impl ComponentItem {
    pub fn size_text(&self) -> String {
        if self.size_bytes >= 1024 * 1024 * 1024 {
            format!(
                "{:.2} GB",
                self.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            )
        } else {
            format!("{:.0} MB", self.size_bytes as f64 / (1024.0 * 1024.0))
        }
    }

    /// 完整安装校验：支持自定义模型路径、视觉模型 main+mmproj 配对校验、OCR det+rec 配对校验（P1-24）
    pub fn is_installed_with_config(
        &self,
        base_dir: &Path,
        cfg: Option<&crate::core::config::AppConfig>,
    ) -> bool {
        let dir = base_dir.join(&self.target);

        match self.kind.as_str() {
            "vision-model" => {
                if !self.files.is_empty()
                    && self.files.iter().all(|f| dir.join(&f.file_name).is_file())
                {
                    return true;
                }
                if !self.match_prefixes.is_empty()
                    && let Ok(rd) = std::fs::read_dir(&dir)
                {
                    let mut has_main = false;
                    let mut has_mmproj = false;
                    for entry in rd.filter_map(|e| e.ok()) {
                        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
                        if !fname.ends_with(".gguf") {
                            continue;
                        }
                        if fname.contains("mmproj") || fname.contains("clip") {
                            has_mmproj = true;
                        } else if self
                            .match_prefixes
                            .iter()
                            .any(|p| fname.starts_with(&p.to_ascii_lowercase()))
                        {
                            has_main = true;
                        }
                    }
                    if has_main && has_mmproj {
                        return true;
                    }
                }
                if let Some(c) = cfg {
                    for entry in &c.custom_vision_models {
                        let mp = Path::new(&entry.model_path);
                        let mm = Path::new(&entry.mmproj_path);
                        if !mp.is_file() || !mm.is_file() {
                            continue;
                        }
                        let fname = mp
                            .file_name()
                            .map(|s| s.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        if (!self.check_file.is_empty()
                            && fname == self.check_file.to_ascii_lowercase())
                            || self
                                .match_prefixes
                                .iter()
                                .any(|p| fname.starts_with(&p.to_ascii_lowercase()))
                        {
                            return true;
                        }
                    }
                }
                false
            }
            "ocr-model" => {
                let has_det_rec = |d: &Path| -> bool {
                    let Ok(rd) = std::fs::read_dir(d) else {
                        return false;
                    };
                    let mut det = false;
                    let mut rec = false;
                    for entry in rd.filter_map(|e| e.ok()) {
                        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
                        if !fname.ends_with(".onnx") {
                            continue;
                        }
                        if fname.contains("det") {
                            det = true;
                        } else if fname.contains("rec") {
                            rec = true;
                        }
                    }
                    det && rec
                };

                if !self.files.is_empty() {
                    if self.files.iter().all(|f| dir.join(&f.file_name).is_file()) {
                        return true;
                    }
                } else if has_det_rec(&dir) {
                    return true;
                }
                if let Some(c) = cfg {
                    let target_leaf = Path::new(&self.target)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_ascii_lowercase())
                        .unwrap_or_default();
                    for custom_dir in &c.custom_ocr_model_dirs {
                        let p = Path::new(custom_dir);
                        let leaf = p
                            .file_name()
                            .map(|s| s.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        if !target_leaf.is_empty() && leaf == target_leaf && has_det_rec(p) {
                            return true;
                        }
                    }
                }
                false
            }
            "model" => {
                if !self.check_file.is_empty() && dir.join(&self.check_file).is_file() {
                    return true;
                }
                if !self.match_prefixes.is_empty()
                    && let Ok(rd) = std::fs::read_dir(&dir)
                {
                    for entry in rd.filter_map(|e| e.ok()) {
                        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
                        if fname.ends_with(".gguf")
                            && self
                                .match_prefixes
                                .iter()
                                .any(|p| fname.starts_with(&p.to_ascii_lowercase()))
                        {
                            return true;
                        }
                    }
                }
                if let Some(c) = cfg {
                    for p_str in &c.custom_model_paths {
                        let p = Path::new(p_str);
                        if !p.is_file() {
                            continue;
                        }
                        let fname = p
                            .file_name()
                            .map(|s| s.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        if (!self.check_file.is_empty()
                            && fname == self.check_file.to_ascii_lowercase())
                            || self
                                .match_prefixes
                                .iter()
                                .any(|p| fname.starts_with(&p.to_ascii_lowercase()))
                        {
                            return true;
                        }
                    }
                }
                false
            }
            _ => {
                if !self.check_file.is_empty() && dir.join(&self.check_file).is_file() {
                    return true;
                }
                if !self.files.is_empty()
                    && self.files.iter().all(|f| dir.join(&f.file_name).is_file())
                {
                    return true;
                }
                false
            }
        }
    }

    pub fn uninstall(&self, base_dir: &Path) -> Result<(), String> {
        let dir = base_dir.join(&self.target);
        match self.kind.as_str() {
            "engine" | "ocr-engine" | "ocr-model" => {
                if dir.is_dir() {
                    std::fs::remove_dir_all(&dir).map_err(|e| format!("卸载目录失败：{e}"))?;
                }
            }
            _ => {
                if !self.files.is_empty() {
                    for f in &self.files {
                        let p = dir.join(&f.file_name);
                        if p.is_file() {
                            std::fs::remove_file(&p)
                                .map_err(|e| format!("删除文件 {} 失败：{e}", f.file_name))?;
                        }
                    }
                } else if !self.check_file.is_empty() {
                    let p = dir.join(&self.check_file);
                    if p.is_file() {
                        std::fs::remove_file(&p)
                            .map_err(|e| format!("删除文件 {} 失败：{e}", self.check_file))?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn ordered_urls(&self, source: &str) -> Vec<String> {
        let mut urls = Vec::new();
        if source.eq_ignore_ascii_case("cn") {
            if !self.mirror_url.is_empty() {
                urls.push(self.mirror_url.clone());
            }
            if !self.url.is_empty() {
                urls.push(self.url.clone());
            }
        } else {
            if !self.url.is_empty() {
                urls.push(self.url.clone());
            }
            if !self.mirror_url.is_empty() {
                urls.push(self.mirror_url.clone());
            }
        }
        urls
    }
}

const REPO_BASE: &str = "https://github.com/kmc130908/QuickTrans/releases/download/v1.1.0";
const ENGINE_REPO_BASE: &str = "https://github.com/kmc130908/QuickTrans/releases/download/v2.0.0";
const OCR_ENGINE_REPO_BASE: &str =
    "https://github.com/kmc130908/QuickTrans/releases/download/v2.6.1";
const MS_OCR_BASE: &str = "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx";
const GLOBAL_OCR_BASE: &str = "https://modelscope.ai/models/RapidAI/RapidOCR/resolve/master/onnx";

fn ocr_file(rel_path: &str, size_bytes: u64) -> ComponentFile {
    let fname = Path::new(rel_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel_path.to_string());
    ComponentFile {
        file_name: fname,
        size_bytes,
        url: format!("{GLOBAL_OCR_BASE}/{rel_path}"),
        mirror_url: format!("{MS_OCR_BASE}/{rel_path}"),
        sha256: String::new(),
    }
}

fn ocr_file_sha(rel_path: &str, size_bytes: u64, sha256: &str) -> ComponentFile {
    let mut f = ocr_file(rel_path, size_bytes);
    f.sha256 = sha256.into();
    f
}

/// 内置组件清单（完整对齐原版 C# `src/Models/ComponentManifest.cs` 全部 31 项，含国内/国际双镜像与 SHA256）
pub fn default_components() -> Vec<ComponentItem> {
    vec![
        ComponentItem {
            id: "engine-vulkan".into(),
            name: "Vulkan 通用 GPU 加速引擎".into(),
            description: "支持 NVIDIA / AMD / Intel 全系显卡加速（仅 31MB，并自带 CPU 兜底）。不装只能用 CPU，速度慢 3–4 倍。".into(),
            kind: "engine".into(),
            size_bytes: 32_840_864,
            url: format!("{ENGINE_REPO_BASE}/engine-vulkan.zip"),
            mirror_url: format!("https://ghfast.top/{ENGINE_REPO_BASE}/engine-vulkan.zip"),
            sha256: "4C9AA655405F5A5FA5498968F70969F8CB410EA8EFDCE37A9D8BA7C7EE9FB982".into(),
            target: "engine".into(),
            archive_kind: "zip".into(),
            check_file: "ggml-vulkan.dll".into(),
            ..Default::default()
        },

        // ==================== 1. 纯文本翻译模型（落盘至 text-models\） ====================
        ComponentItem {
            id: "model-hymt2-18b".into(),
            group_id: "group-hymt2".into(),
            variant_label: "1.8B · Q4_K_M（1.06GB，专精推荐）".into(),
            name: "Hy-MT2-1.8B（1.06GB，中英专精稳健）".into(),
            description: "专用机器翻译架构，中英长难句准确稳定、不乱输出解释废话且无繁体误转风险（本项目自行量化发布）。".into(),
            kind: "model".into(),
            size_bytes: 1_133_080_448,
            url: format!("{REPO_BASE}/Hy-MT2-1.8B-Q4_K_M.gguf"),
            mirror_url: format!("https://ghfast.top/{REPO_BASE}/Hy-MT2-1.8B-Q4_K_M.gguf"),
            sha256: "DC5F44FCF1FA496EE7AD725982C0C8C553A4DE00259B53AF84C4B89FB0C06699".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "Hy-MT2-1.8B-Q4_K_M.gguf".into(),
            match_prefixes: vec![
                "Hy-MT2-1.8B".into(),
                "HY-MT1.5-1.8B".into(),
                "HY-MT-1.8B".into(),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "model-qwen3-17b".into(),
            group_id: "group-qwen3".into(),
            variant_label: "1.7B · Q4_K_M（1.03GB，综合推荐）".into(),
            name: "Qwen3-1.7B（1.03GB，综合推荐）".into(),
            description: "Q4_K_M 量化。兼顾多语种互译、单词词典解析、文本润色与代码/术语解释，综合性价比高。".into(),
            kind: "model".into(),
            size_bytes: 1_107_409_472,
            url: "https://huggingface.co/unsloth/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf".into(),
            mirror_url: "https://modelscope.cn/models/unsloth/Qwen3-1.7B-GGUF/resolve/master/Qwen3-1.7B-Q4_K_M.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "Qwen3-1.7B-Q4_K_M.gguf".into(),
            match_prefixes: vec!["Qwen3-1.7B".into()],
            ..Default::default()
        },
        ComponentItem {
            id: "model-qwen3-06b".into(),
            group_id: "group-qwen3".into(),
            variant_label: "0.6B · Q4_K_M（378MB，极轻极快）".into(),
            name: "Qwen3-0.6B（378MB，最轻快）".into(),
            description: "Q4_K_M 量化。体积最小、首字响应极快，显存/内存门槛最低，适合轻度划词与低配 CPU 电脑看大意。".into(),
            kind: "model".into(),
            size_bytes: 396_705_472,
            url: "https://huggingface.co/unsloth/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf".into(),
            mirror_url: "https://modelscope.cn/models/unsloth/Qwen3-0.6B-GGUF/resolve/master/Qwen3-0.6B-Q4_K_M.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "Qwen3-0.6B-Q4_K_M.gguf".into(),
            match_prefixes: vec!["Qwen3-0.6B".into()],
            ..Default::default()
        },
        ComponentItem {
            id: "model-qwen35-4b".into(),
            group_id: "group-qwen35-text".into(),
            variant_label: "4B · UD-Q4_K_XL（2.71GB，旗舰全能）".into(),
            name: "Qwen3.5-4B UD-Q4_K_XL（2.71GB，旗舰全能）".into(),
            description: "Unsloth 动态高精度 4-bit 量化（仅主模型权重）。翻译信达雅、术语解释/润色/词典全能，推荐 ≥8GB 显存。".into(),
            kind: "model".into(),
            size_bytes: 2_912_109_728,
            url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-UD-Q4_K_XL.gguf".into(),
            mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/Qwen3.5-4B-UD-Q4_K_XL.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "Qwen3.5-4B-UD-Q4_K_XL.gguf".into(),
            match_prefixes: vec!["Qwen3.5-4B".into()],
            ..Default::default()
        },
        ComponentItem {
            id: "model-translategemma-4b".into(),
            group_id: "group-translategemma".into(),
            variant_label: "4B · Q4_K_M（2.32GB，55 语专精）".into(),
            name: "TranslateGemma-4B-IT（2.32GB，Google 开源多语专精）".into(),
            description: "Q4_K_M 量化（基于 Gemma 3 架构，覆盖 55 种语言）。欧美语系、长段落上下文连贯性与多语互译质量出色。".into(),
            kind: "model".into(),
            size_bytes: 2_489_909_760,
            url: "https://huggingface.co/mradermacher/translategemma-4b-it-GGUF/resolve/main/translategemma-4b-it.Q4_K_M.gguf".into(),
            mirror_url: "https://hf-mirror.com/mradermacher/translategemma-4b-it-GGUF/resolve/main/translategemma-4b-it.Q4_K_M.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "translategemma-4b-it.Q4_K_M.gguf".into(),
            match_prefixes: vec!["translategemma-4b".into()],
            ..Default::default()
        },
        ComponentItem {
            id: "model-plamo3-2b".into(),
            group_id: "group-plamo3".into(),
            variant_label: "2B · Q4_K_M（1.68GB，高精推荐）".into(),
            name: "PLaMo-3-Translate-2B（1.68GB，日英高精专精）".into(),
            description: "Q4_K_M 量化，支持 53 种语言。在日语复杂从句、敬语及英日互译准确度上明显优于 0.8B 轻量版。".into(),
            kind: "model".into(),
            size_bytes: 1_807_203_040,
            url: "https://huggingface.co/pfnet/plamo-3-translate-2b-GGUF/resolve/main/plamo-3-translate-2b-Q4_K_M.gguf".into(),
            mirror_url: "https://hf-mirror.com/pfnet/plamo-3-translate-2b-GGUF/resolve/main/plamo-3-translate-2b-Q4_K_M.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "plamo-3-translate-2b-Q4_K_M.gguf".into(),
            match_prefixes: vec!["plamo-3-translate-2b".into()],
            ..Default::default()
        },
        ComponentItem {
            id: "model-plamo3-08b".into(),
            group_id: "group-plamo3".into(),
            variant_label: "0.8B · Q4_K_M（547MB，轻量版）".into(),
            name: "PLaMo-3-Translate-0.8B（547MB，日英专精轻量版）".into(),
            description: "Q4_K_M 量化（PFN 专用翻译模型）。对日语口语、技术文档与英互译自然流畅，轻巧省资源。".into(),
            kind: "model".into(),
            size_bytes: 573_126_848,
            url: "https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF/resolve/main/plamo-3-translate-0.8b-Q4_K_M.gguf".into(),
            mirror_url: "https://hf-mirror.com/pfnet/plamo-3-translate-0.8b-GGUF/resolve/main/plamo-3-translate-0.8b-Q4_K_M.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "plamo-3-translate-0.8b-Q4_K_M.gguf".into(),
            match_prefixes: vec!["plamo-3-translate-0.8b".into()],
            ..Default::default()
        },
        ComponentItem {
            id: "model-sakura-15b-q5ks".into(),
            group_id: "group-sakura15".into(),
            variant_label: "1.5B · Q5_K_S（1.17GB，均衡推荐）".into(),
            name: "Sakura-1.5B-v1.0 Q5_K_S（1.17GB，轻小说/Galgame 日译中）".into(),
            description: "二次元与日系小说专精微调（基于 Qwen2.5-1.5B），日译中人称代词与语气还原地道；Q5KS 兼顾体积与精度。".into(),
            kind: "model".into(),
            size_bytes: 1_259_173_504,
            url: "https://huggingface.co/shing3232/Sakura-1.5B-Qwen2.5-v1.0-GGUF-IMX/resolve/main/sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf".into(),
            mirror_url: "https://hf-mirror.com/shing3232/Sakura-1.5B-Qwen2.5-v1.0-GGUF-IMX/resolve/main/sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf".into(),
            match_prefixes: vec![
                "sakura-1.5b-qwen2.5-v1.0-q5ks".into(),
                "sakura-1.5b-qwen2.5-v1.0-q5_k_s".into(),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "model-sakura-15b-fp16".into(),
            group_id: "group-sakura15".into(),
            variant_label: "1.5B · FP16（3.32GB，无损原精度）".into(),
            name: "Sakura-1.5B-v1.0 FP16（3.32GB，日译中无损原精度）".into(),
            description: "半精度无损 GGUF（基于 Qwen2.5-1.5B）。日译中完全保留原模型精度，模型自身约 3.3GB，推荐 ≥8GB 显存充裕设备使用。".into(),
            kind: "model".into(),
            size_bytes: 3_560_416_256,
            url: "https://huggingface.co/SakuraLLM/Sakura-1.5B-Qwen2.5-v1.0-GGUF/resolve/main/sakura-1.5b-qwen2.5-v1.0-fp16.gguf".into(),
            mirror_url: "https://hf-mirror.com/SakuraLLM/Sakura-1.5B-Qwen2.5-v1.0-GGUF/resolve/main/sakura-1.5b-qwen2.5-v1.0-fp16.gguf".into(),
            target: "text-models".into(),
            archive_kind: "none".into(),
            check_file: "sakura-1.5b-qwen2.5-v1.0-fp16.gguf".into(),
            match_prefixes: vec!["sakura-1.5b-qwen2.5-v1.0-fp16".into()],
            ..Default::default()
        },

        // ==================== 2. 离线 OCR 引擎与模型（落盘至 ocr-engine\ 与 ocr-models\） ====================
        ComponentItem {
            id: "ocr-engine".into(),
            name: "离线 OCR 推理子进程（ONNX Runtime CPU）".into(),
            description: "独立外置进程（约 4.7MB 压缩包），纯 CPU 运行零显存占用，关闭内存池累积，用完自动退出不占日常内存。".into(),
            kind: "ocr-engine".into(),
            size_bytes: 4_940_252,
            url: format!("{OCR_ENGINE_REPO_BASE}/ocr-engine.zip"),
            mirror_url: format!("https://ghfast.top/{OCR_ENGINE_REPO_BASE}/ocr-engine.zip"),
            sha256: "68DDC5EAB3F5EBBE9787D7E1C040FC4773FF40EB5908C04EADCA51BAC14F6F33".into(),
            target: "ocr-engine".into(),
            archive_kind: "zip".into(),
            check_file: "QuickTrans.OcrWorker.exe".into(),
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv6-small".into(),
            group_id: "group-ppocrv6".into(),
            variant_label: "Small · 均衡主力推荐（31MB，50 语统一词表）".into(),
            name: "PP-OCRv6 Small 均衡版（det + rec + cls，31MB）".into(),
            description: "阿里魔搭 RapidOCR 直连。PaddleOCR 新一代架构（18,708 字 50 语种统一词表），兼顾低 CPU 占用与高精度中英日韩识别。".into(),
            kind: "ocr-model".into(),
            size_bytes: 9_929_594 + 21_234_383 + 1_018_508,
            target: "ocr-models\\ppocr-v6-small".into(),
            archive_kind: "multi".into(),
            check_file: "PP-OCRv6_rec_small.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv6/det/PP-OCRv6_det_small.onnx", 9_929_594),
                ocr_file("PP-OCRv6/rec/PP-OCRv6_rec_small.onnx", 21_234_383),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv6-tiny".into(),
            group_id: "group-ppocrv6".into(),
            variant_label: "Tiny · 极速轻量（7MB，低配首选）".into(),
            name: "PP-OCRv6 Tiny 极速版（det + rec + cls，7MB）".into(),
            description: "1.5M 超轻量化网络，体积仅约 7MB，响应极快、内存开销极低，适合老旧笔记本与常规清晰界面截屏。".into(),
            kind: "ocr-model".into(),
            size_bytes: 1_829_618 + 4_489_813 + 1_018_508,
            target: "ocr-models\\ppocr-v6-tiny".into(),
            archive_kind: "multi".into(),
            check_file: "PP-OCRv6_rec_tiny.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv6/det/PP-OCRv6_det_tiny.onnx", 1_829_618),
                ocr_file("PP-OCRv6/rec/PP-OCRv6_rec_tiny.onnx", 4_489_813),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv6-hybrid".into(),
            group_id: "group-ppocrv6".into(),
            variant_label: "混搭高精 · Small det + Medium rec（84MB）".into(),
            name: "PP-OCRv6 混搭高精版（Small det + Medium rec + cls，84MB）".into(),
            description: "轻量 Small 检测搭配 34.5M 级 Medium 识别网络：艺术字/生僻字/50 语密集小字精度大幅提升，同时避开 Medium 检测的内存上涨。".into(),
            kind: "ocr-model".into(),
            size_bytes: 9_929_594 + 76_629_984 + 1_018_508,
            target: "ocr-models\\ppocr-v6-hybrid".into(),
            archive_kind: "multi".into(),
            check_file: "PP-OCRv6_rec_medium.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv6/det/PP-OCRv6_det_small.onnx", 9_929_594),
                ocr_file("PP-OCRv6/rec/PP-OCRv6_rec_medium.onnx", 76_629_984),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv6-medium".into(),
            group_id: "group-ppocrv6".into(),
            variant_label: "Medium · 完整高精（133MB，Server 级）".into(),
            name: "PP-OCRv6 Medium 完整高精版（det + rec + cls，133MB）".into(),
            description: "全链路 34.5M 级 Medium 检测+识别网络，微弱对比度与密集多语文档框选最准，识别耗时与 CPU 内存占用高于 Small/混搭版。".into(),
            kind: "ocr-model".into(),
            size_bytes: 62_119_454 + 76_629_984 + 1_018_508,
            target: "ocr-models\\ppocr-v6-medium".into(),
            archive_kind: "multi".into(),
            check_file: "PP-OCRv6_rec_medium.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv6/det/PP-OCRv6_det_medium.onnx", 62_119_454),
                ocr_file("PP-OCRv6/rec/PP-OCRv6_rec_medium.onnx", 76_629_984),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv6-manga".into(),
            group_id: "group-ppocrv6".into(),
            variant_label: "日漫专精 · Small det + Manga rec（31MB）".into(),
            name: "PP-OCRv6 日漫专精版（Small det + Manga rec + cls，31MB）".into(),
            description: "基于 PP-OCRv6 Small 针对日漫/轻小说/竖排气泡与手写拟声词微调的识别模型，搭配 Small 检测与方向分类，生肉漫画与竖排日文识别大幅提升。".into(),
            kind: "ocr-model".into(),
            size_bytes: 9_929_594 + 21_143_614 + 1_018_508 + 74_947,
            target: "ocr-models\\ppocr-v6-manga".into(),
            archive_kind: "multi".into(),
            check_file: "ppocr-rec-v6-small-manga.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv6/det/PP-OCRv6_det_small.onnx", 9_929_594),
                ComponentFile {
                    file_name: "ppocr-rec-v6-small-manga.onnx".into(),
                    size_bytes: 21_143_614,
                    url: "https://huggingface.co/fumetodev/PP-OCRv6_small_rec_manga_ONNX/resolve/main/ppocr-rec-v6-small-manga.onnx".into(),
                    mirror_url: "https://hf-mirror.com/fumetodev/PP-OCRv6_small_rec_manga_ONNX/resolve/main/ppocr-rec-v6-small-manga.onnx".into(),
                    sha256: "C5CC5038A98C3DF3E2D37DE5716F603E2B0BCD3536C74078FDD91876A48A25EF".into(),
                },
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
                ComponentFile {
                    file_name: "ppocrv6_dict.txt".into(),
                    size_bytes: 74_947,
                    url: "https://modelscope.ai/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv6/rec/PP-OCRv6_rec_small/ppocrv6_dict.txt".into(),
                    mirror_url: "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv6/rec/PP-OCRv6_rec_small/ppocrv6_dict.txt".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv5-mobile".into(),
            group_id: "group-ppocrv5".into(),
            variant_label: "Mobile · 均衡经典（21MB）".into(),
            name: "PP-OCRv5 均衡版（det + rec + cls，21MB）".into(),
            description: "经典 PP-OCRv5 轻量版。含检测、中英日识别与方向分类（支持竖排与倒置字），实测约 58MB 私有内存。".into(),
            kind: "ocr-model".into(),
            size_bytes: 4_819_576 + 16_631_306 + 1_018_508,
            target: "ocr-models\\ppocr-v5-mobile".into(),
            archive_kind: "multi".into(),
            check_file: "ch_PP-OCRv5_rec_mobile.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576),
                ocr_file("PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx", 16_631_306),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv5-server-rec".into(),
            group_id: "group-ppocrv5".into(),
            variant_label: "混搭高精 · mobile det + server rec（86MB）".into(),
            name: "PP-OCRv5 高精混搭版（mobile_det + server_rec + cls，86MB）".into(),
            description: "轻量检测搭配 PP-OCRv5 Server 识别网络，复杂字体、花体艺术字与生僻字更准，内存占用克制。".into(),
            kind: "ocr-model".into(),
            size_bytes: 4_819_576 + 84_577_022 + 1_018_508,
            target: "ocr-models\\ppocr-v5-server-rec".into(),
            archive_kind: "multi".into(),
            check_file: "ch_PP-OCRv5_rec_server.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576),
                ocr_file("PP-OCRv5/rec/ch_PP-OCRv5_rec_server.onnx", 84_577_022),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv5-korean".into(),
            group_id: "group-ppocrv5".into(),
            variant_label: "韩语专精 · mobile det + korean rec（18MB）".into(),
            name: "PP-OCRv5 韩语专精版（mobile det + korean rec + cls，18MB）".into(),
            description: "阿里魔搭 RapidOCR 直连。专为韩语（Hangul）及韩英混排优化的轻量识别网络，韩漫、韩游与韩文界面截图精度优于通用中文模型。".into(),
            kind: "ocr-model".into(),
            size_bytes: 4_819_576 + 13_488_748 + 1_018_508,
            target: "ocr-models\\ppocr-v5-korean".into(),
            archive_kind: "multi".into(),
            check_file: "korean_PP-OCRv5_rec_mobile.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576),
                ocr_file_sha(
                    "PP-OCRv5/rec/korean_PP-OCRv5_rec_mobile.onnx",
                    13_488_748,
                    "CD6E2EA50F6943CA7271EB8C56A877A5A90720B7047FE9C41A2E541A25773C9B",
                ),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "ocr-ppocrv5-eslav".into(),
            group_id: "group-ppocrv5".into(),
            variant_label: "俄语/东斯拉夫语专精 · mobile det + eslav rec（13MB）".into(),
            name: "PP-OCRv5 俄语/东斯拉夫语专精版（mobile det + eslav rec + cls，13MB）".into(),
            description: "阿里魔搭 RapidOCR 直连。专为俄语、乌克兰语、白俄罗斯语等西里尔字母及俄英混排优化的轻量识别网络，体积小巧、识别精准。".into(),
            kind: "ocr-model".into(),
            size_bytes: 4_819_576 + 7_911_802 + 1_018_508,
            target: "ocr-models\\ppocr-v5-eslav".into(),
            archive_kind: "multi".into(),
            check_file: "eslav_PP-OCRv5_rec_mobile.onnx".into(),
            files: vec![
                ocr_file("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576),
                ocr_file_sha(
                    "PP-OCRv5/rec/eslav_PP-OCRv5_rec_mobile.onnx",
                    7_911_802,
                    "08705D6721849B1347D26187F15A5E362C431963A2A62BFFF4FEAC578C489AAB",
                ),
                ocr_file(
                    "PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx",
                    1_018_508,
                ),
            ],
            ..Default::default()
        },

        // ==================== 3. 视觉翻译一体模型（含 mmproj，落盘至 vision-models\） ====================
        ComponentItem {
            id: "vision-qwen35-2b".into(),
            group_id: "group-vision-qwen35".into(),
            variant_label: "2B · Q4_K_M + mmproj-F16（1.82GB，轻量主力推荐）".into(),
            name: "Qwen3.5-2B 视觉一体（1.82GB，轻量主力推荐）".into(),
            description: "主模型 Q4_K_M（1.19GB）+ mmproj-F16（637MB）。显存占用比 4B 版省近一半，兼具精准多语 OCR 与自然流畅的划词/截图翻译体验。".into(),
            kind: "vision-model".into(),
            size_bytes: 1_280_835_840 + 668_227_264,
            target: "vision-models\\Qwen3.5-2B-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "Qwen3.5-2B-Q4_K_M.gguf".into(),
            match_prefixes: vec!["Qwen3.5-2B".into()],
            files: vec![
                ComponentFile {
                    file_name: "Qwen3.5-2B-Q4_K_M.gguf".into(),
                    size_bytes: 1_280_835_840,
                    url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-2B-GGUF/resolve/master/Qwen3.5-2B-Q4_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-F16.gguf".into(),
                    size_bytes: 668_227_264,
                    url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/mmproj-F16.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-2B-GGUF/resolve/master/mmproj-F16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-qwen35-08b".into(),
            group_id: "group-vision-qwen35".into(),
            variant_label: "0.8B · Q4_K_M + mmproj-F16（703MB，极轻入门）".into(),
            name: "Qwen3.5-0.8B 视觉一体（703MB，极轻入门）".into(),
            description: "主模型 Q4_K_M（508MB）+ mmproj-F16（195MB）。体积最小、显存门槛最低（约 1GB 级），常规清晰截图可直接识别并翻译。".into(),
            kind: "vision-model".into(),
            size_bytes: 532_517_120 + 204_987_232,
            target: "vision-models\\Qwen3.5-0.8B-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "Qwen3.5-0.8B-Q4_K_M.gguf".into(),
            match_prefixes: vec!["Qwen3.5-0.8B".into()],
            files: vec![
                ComponentFile {
                    file_name: "Qwen3.5-0.8B-Q4_K_M.gguf".into(),
                    size_bytes: 532_517_120,
                    url: "https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF/resolve/main/Qwen3.5-0.8B-Q4_K_M.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-0.8B-GGUF/resolve/master/Qwen3.5-0.8B-Q4_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-F16.gguf".into(),
                    size_bytes: 204_987_232,
                    url: "https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF/resolve/main/mmproj-F16.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-0.8B-GGUF/resolve/master/mmproj-F16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-qwen35-4b".into(),
            group_id: "group-vision-qwen35".into(),
            variant_label: "4B · UD-Q4_K_XL + mmproj-F16（3.34GB，旗舰全能）".into(),
            name: "Qwen3.5-4B UD-Q4_K_XL 视觉一体（3.34GB，旗舰全能）".into(),
            description: "主模型 UD-Q4_K_XL（2.71GB）+ mmproj-F16（641MB）。复杂艺术字、小字密集排版识别与中英日多语信达雅翻译兼得，建议 ≥8–12GB 显存。".into(),
            kind: "vision-model".into(),
            size_bytes: 2_912_109_728 + 672_423_616,
            target: "vision-models\\Qwen3.5-4B-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "Qwen3.5-4B-UD-Q4_K_XL.gguf".into(),
            match_prefixes: vec!["Qwen3.5-4B".into()],
            files: vec![
                ComponentFile {
                    file_name: "Qwen3.5-4B-UD-Q4_K_XL.gguf".into(),
                    size_bytes: 2_912_109_728,
                    url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-UD-Q4_K_XL.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/Qwen3.5-4B-UD-Q4_K_XL.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-F16.gguf".into(),
                    size_bytes: 672_423_616,
                    url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/mmproj-F16.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/mmproj-F16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-qwen35-9b".into(),
            group_id: "group-vision-qwen35".into(),
            variant_label: "9B · Q4_K_M + mmproj-F16（6.15GB，高显存旗舰）".into(),
            name: "Qwen3.5-9B Q4_K_M 视觉一体（6.15GB，高显存旗舰）".into(),
            description: "主模型 Q4_K_M（5.29GB）+ mmproj-F16（876MB）。长难句理解、专业术语、复杂视觉排版全能旗舰，建议 ≥12–16GB 显存。".into(),
            kind: "vision-model".into(),
            size_bytes: 5_680_522_464 + 918_166_080,
            target: "vision-models\\Qwen3.5-9B-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "Qwen3.5-9B-Q4_K_M.gguf".into(),
            match_prefixes: vec!["Qwen3.5-9B".into()],
            files: vec![
                ComponentFile {
                    file_name: "Qwen3.5-9B-Q4_K_M.gguf".into(),
                    size_bytes: 5_680_522_464,
                    url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-9B-GGUF/resolve/master/Qwen3.5-9B-Q4_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-F16.gguf".into(),
                    size_bytes: 918_166_080,
                    url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/mmproj-F16.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/Qwen3.5-9B-GGUF/resolve/master/mmproj-F16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-qwen3-vl-2b".into(),
            group_id: "group-vision-qwen3vl".into(),
            variant_label: "2B · Q4_K_M + mmproj-Q8_0（1.45GB，轻量视觉专精）".into(),
            name: "Qwen3-VL-2B-Instruct 视觉一体（1.45GB，视觉专精轻量）".into(),
            description: "主模型 Q4_K_M（1.03GB）+ 专版 mmproj-Q8_0（424MB）。专注视觉理解与小字 OCR 定位，识别扎实、显存克制。".into(),
            kind: "vision-model".into(),
            size_bytes: 1_107_409_952 + 445_053_216,
            target: "vision-models\\Qwen3-VL-2B-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "Qwen3VL-2B-Instruct-Q4_K_M.gguf".into(),
            match_prefixes: vec!["Qwen3VL-2B".into(), "Qwen3-VL-2B".into()],
            files: vec![
                ComponentFile {
                    file_name: "Qwen3VL-2B-Instruct-Q4_K_M.gguf".into(),
                    size_bytes: 1_107_409_952,
                    url: "https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/main/Qwen3VL-2B-Instruct-Q4_K_M.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/master/Qwen3VL-2B-Instruct-Q4_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf".into(),
                    size_bytes: 445_053_216,
                    url: "https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/main/mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/master/mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-qwen3-vl-4b".into(),
            group_id: "group-vision-qwen3vl".into(),
            variant_label: "4B · Q4_K_M + mmproj-F16（3.10GB，密集文档更稳）".into(),
            name: "Qwen3-VL-4B-Instruct 视觉一体（3.10GB，高精视觉识别）".into(),
            description: "主模型 Q4_K_M（2.33GB）+ mmproj-F16（797MB）。复杂艺术字、密集多栏截图与多语言 OCR 能力显著优于 2B 版，建议 ≥8–12GB 显存。".into(),
            kind: "vision-model".into(),
            size_bytes: 2_497_281_664 + 836_180_256,
            target: "vision-models\\Qwen3-VL-4B-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "Qwen3VL-4B-Instruct-Q4_K_M.gguf".into(),
            match_prefixes: vec!["Qwen3VL-4B".into(), "Qwen3-VL-4B".into()],
            files: vec![
                ComponentFile {
                    file_name: "Qwen3VL-4B-Instruct-Q4_K_M.gguf".into(),
                    size_bytes: 2_497_281_664,
                    url: "https://huggingface.co/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/main/Qwen3VL-4B-Instruct-Q4_K_M.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/master/Qwen3VL-4B-Instruct-Q4_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-Qwen3VL-4B-Instruct-F16.gguf".into(),
                    size_bytes: 836_180_256,
                    url: "https://huggingface.co/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/main/mmproj-Qwen3VL-4B-Instruct-F16.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/master/mmproj-Qwen3VL-4B-Instruct-F16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-gemma3-4b-q4".into(),
            group_id: "group-vision-gemma3".into(),
            variant_label: "4B · Q4_K_M + mmproj-F16（3.11GB，均衡推荐）".into(),
            name: "Gemma-3-4B-IT 视觉一体 Q4_K_M（3.11GB，Google 多语视觉）".into(),
            description: "主模型 Q4_K_M（2.32GB）+ mmproj-F16（812MB）。Google 开源多模态模型，欧美语系长文自然度与图文理解优异，建议 ≥8–12GB 显存。".into(),
            kind: "vision-model".into(),
            size_bytes: 2_489_894_016 + 851_251_328,
            target: "vision-models\\Gemma3-4B-Q4-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "gemma-3-4b-it-Q4_K_M.gguf".into(),
            match_prefixes: vec!["gemma-3-4b-it-Q4".into(), "gemma-3-4b-it".into()],
            files: vec![
                ComponentFile {
                    file_name: "gemma-3-4b-it-Q4_K_M.gguf".into(),
                    size_bytes: 2_489_894_016,
                    url: "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/gemma-3-4b-it-Q4_K_M.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/gemma-3-4b-it-Q4_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-F16.gguf".into(),
                    size_bytes: 851_251_328,
                    url: "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/mmproj-F16.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/mmproj-F16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-gemma3-4b-q5".into(),
            group_id: "group-vision-gemma3".into(),
            variant_label: "4B · Q5_K_M + mmproj-F16（3.43GB，高精版）".into(),
            name: "Gemma-3-4B-IT 视觉一体 Q5_K_M（3.43GB，Google 高精视觉）".into(),
            description: "主模型 Q5_K_M（2.64GB）+ mmproj-F16（812MB）。比 Q4_K_M 保留更多欧美语种与细腻措辞精度，建议 ≥8–12GB 显存。".into(),
            kind: "vision-model".into(),
            size_bytes: 2_829_698_176 + 851_251_328,
            target: "vision-models\\Gemma3-4B-Q5-Vision".into(),
            archive_kind: "multi".into(),
            check_file: "gemma-3-4b-it-Q5_K_M.gguf".into(),
            match_prefixes: vec!["gemma-3-4b-it-Q5".into()],
            files: vec![
                ComponentFile {
                    file_name: "gemma-3-4b-it-Q5_K_M.gguf".into(),
                    size_bytes: 2_829_698_176,
                    url: "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/gemma-3-4b-it-Q5_K_M.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/gemma-3-4b-it-Q5_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "mmproj-F16.gguf".into(),
                    size_bytes: 851_251_328,
                    url: "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/mmproj-F16.gguf".into(),
                    mirror_url: "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/mmproj-F16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-hunyuanocr-15-q4".into(),
            group_id: "group-vision-hunyuanocr".into(),
            variant_label: "1B · Q4_K_M + mmproj-Q8_0（1.01GB，超轻推荐）".into(),
            name: "HunyuanOCR-1.5 Q4_K_M（1.01GB，截图识图/看图直译专精）".into(),
            description: "截图识图/看图直译专精（不推荐用于纯文本润色/词典）：腾讯 1B 端到端 OCR 模型（主模型 339MB + mmproj-q8 699MB），百余语种识字与截图直译极快极省显存。".into(),
            kind: "vision-model".into(),
            size_bytes: 354_966_656 + 732_938_144,
            target: "vision-models\\HunyuanOCR-1.5-Q4".into(),
            archive_kind: "multi".into(),
            check_file: "HunyuanOCR.Q4_K_M.gguf".into(),
            match_prefixes: vec!["HunyuanOCR.Q4_K_M".into(), "HunyuanOCR".into()],
            files: vec![
                ComponentFile {
                    file_name: "HunyuanOCR.Q4_K_M.gguf".into(),
                    size_bytes: 354_966_656,
                    url: "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q4_K_M.gguf".into(),
                    mirror_url: "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q4_K_M.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "HunyuanOCR.mmproj-q8_0.gguf".into(),
                    size_bytes: 732_938_144,
                    url: "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf".into(),
                    mirror_url: "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-hunyuanocr-15-q8".into(),
            group_id: "group-vision-hunyuanocr".into(),
            variant_label: "1B · Q8_0 + mmproj-Q8_0（1.22GB，高精度均衡）".into(),
            name: "HunyuanOCR-1.5 Q8_0（1.22GB，截图识图/看图直译专精）".into(),
            description: "截图识图/看图直译专精（不推荐用于纯文本润色/词典）：8-bit 高精度量化（主模型 551MB + mmproj-q8 699MB），生僻字、公式与小字截图识别更稳。".into(),
            kind: "vision-model".into(),
            size_bytes: 577_949_408 + 732_938_144,
            target: "vision-models\\HunyuanOCR-1.5-Q8".into(),
            archive_kind: "multi".into(),
            check_file: "HunyuanOCR.Q8_0.gguf".into(),
            match_prefixes: vec!["HunyuanOCR.Q8_0".into(), "HunyuanOCR-Q8_0".into()],
            files: vec![
                ComponentFile {
                    file_name: "HunyuanOCR.Q8_0.gguf".into(),
                    size_bytes: 577_949_408,
                    url: "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q8_0.gguf".into(),
                    mirror_url: "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q8_0.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "HunyuanOCR.mmproj-q8_0.gguf".into(),
                    size_bytes: 732_938_144,
                    url: "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf".into(),
                    mirror_url: "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
        ComponentItem {
            id: "vision-hunyuanocr-15-f16".into(),
            group_id: "group-vision-hunyuanocr".into(),
            variant_label: "1B · F16 + mmproj-F16（1.94GB，全精度）".into(),
            name: "HunyuanOCR-1.5 F16（1.94GB，截图识图/看图直译专精）".into(),
            description: "截图识图/看图直译专精（不推荐用于纯文本润色/词典）：F16 全精度主模型（1.01GB）+ mmproj-f16（951MB），无损识别复杂表格与极小字体。".into(),
            kind: "vision-model".into(),
            size_bytes: 1_083_218_528 + 997_235_744,
            target: "vision-models\\HunyuanOCR-1.5-F16".into(),
            archive_kind: "multi".into(),
            check_file: "HunyuanOCR.F16.gguf".into(),
            match_prefixes: vec!["HunyuanOCR.F16".into()],
            files: vec![
                ComponentFile {
                    file_name: "HunyuanOCR.F16.gguf".into(),
                    size_bytes: 1_083_218_528,
                    url: "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.F16.gguf".into(),
                    mirror_url: "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.F16.gguf".into(),
                    sha256: String::new(),
                },
                ComponentFile {
                    file_name: "HunyuanOCR.mmproj-f16.gguf".into(),
                    size_bytes: 997_235_744,
                    url: "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-f16.gguf".into(),
                    mirror_url: "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-f16.gguf".into(),
                    sha256: String::new(),
                },
            ],
            ..Default::default()
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn manifest_entries_have_valid_dual_mirrors() {
        let items = default_components();
        assert_eq!(items.len(), 31, "must match C# DefaultManifest 31 components");

        let mut ids = HashSet::new();
        for item in &items {
            assert!(!item.id.is_empty());
            assert!(ids.insert(item.id.clone()), "duplicate id: {}", item.id);
            assert!(!item.name.is_empty());
            assert!(!item.target.is_empty());
            assert!(item.size_bytes > 0);
            if item.archive_kind == "multi" {
                assert!(!item.files.is_empty(), "empty files for {}", item.id);
                for f in &item.files {
                    assert!(!f.file_name.is_empty());
                    assert!(!f.url.is_empty());
                    assert!(!f.mirror_url.is_empty());
                }
            } else {
                let cn = item.ordered_urls("cn");
                let global = item.ordered_urls("global");
                assert_eq!(cn.len(), 2, "missing dual mirrors for {}", item.id);
                assert_eq!(global.len(), 2);
                assert_eq!(cn[0], global[1]);
            }
        }

        // 核对关键组件 ID、SHA256 与修复后的文件名
        let ocr_eng = items.iter().find(|i| i.id == "ocr-engine").unwrap();
        assert_eq!(
            ocr_eng.sha256,
            "68DDC5EAB3F5EBBE9787D7E1C040FC4773FF40EB5908C04EADCA51BAC14F6F33"
        );
        let hymt = items.iter().find(|i| i.id == "model-hymt2-18b").unwrap();
        assert_eq!(
            hymt.sha256,
            "DC5F44FCF1FA496EE7AD725982C0C8C553A4DE00259B53AF84C4B89FB0C06699"
        );
        let qwen3vl = items.iter().find(|i| i.id == "vision-qwen3-vl-4b").unwrap();
        assert_eq!(qwen3vl.check_file, "Qwen3VL-4B-Instruct-Q4_K_M.gguf");
        assert!(
            qwen3vl.files[0]
                .url
                .ends_with("/Qwen3VL-4B-Instruct-Q4_K_M.gguf")
        );
        let ppv5 = items.iter().find(|i| i.id == "ocr-ppocrv5-mobile").unwrap();
        assert!(
            ppv5.files[0]
                .url
                .ends_with("/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx")
        );
        assert!(items.iter().any(|i| i.id == "ocr-ppocrv6-small"));
        assert!(items.iter().any(|i| i.id == "ocr-ppocrv6-manga"));
        assert!(items.iter().any(|i| i.id == "vision-hunyuanocr-15-q4"));
    }
}
