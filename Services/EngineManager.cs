using System.Collections.Concurrent;
using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Text;
using QuickTrans.Models;

namespace QuickTrans.Services;

public sealed record GgufHeaderInfo(
    string Architecture,
    string GeneralType,
    string Name,
    string Basename,
    string ProjectorType,
    bool HasVisionEncoder,
    int ProjectionDim,
    int EmbeddingLength);

/// <summary>models 目录或用户手动添加的外部路径里的一个 GGUF 模型（可选附带 mmproj 视觉编码器）。</summary>
public sealed record ModelInfo(
    string FilePath,
    string DisplayName,
    long SizeBytes,
    string Quant,
    bool IsCustomPath = false,
    string? MmprojPath = null)
{
    public bool HasVision => !string.IsNullOrWhiteSpace(MmprojPath) && File.Exists(MmprojPath);
    public string MmprojFileName => string.IsNullOrWhiteSpace(MmprojPath) ? "" : Path.GetFileName(MmprojPath);

    public string SizeText => SizeBytes >= 1024L * 1024 * 1024
        ? $"{SizeBytes / 1024.0 / 1024 / 1024:F2} GB"
        : $"{SizeBytes / 1024.0 / 1024:F0} MB";
}

/// <summary>
/// 管理本地的 llama-server 进程。模型就是 models 目录下的裸 .gguf 文件，
/// 用户自己丢进去、自己删掉，软件只负责扫描和加载。
/// </summary>
public sealed class EngineManager : IDisposable
{
    private readonly HttpClient _http = new() { Timeout = TimeSpan.FromSeconds(3) };
    private readonly StringBuilder _log = new();
    private Process? _proc;
    private int _port = 8771;

    // 同一时刻只允许一个加载流程：预热、热键翻译、设置页“使用”可能同时触发加载，
    // 没有这把锁时后来者会看到“进程已启动”就误以为模型已就绪，直接请求导致失败。
    private readonly SemaphoreSlim _loadGate = new(1, 1);
    private volatile bool _loading;
    private volatile bool _ready;

    public string BaseDir { get; }
    public string TextModelsDir { get; }
    public string VisionModelsDir { get; }
    public string ModelsDir => TextModelsDir;
    public string EngineDir { get; private set; }

    public string? LoadedModelPath { get; private set; }
    public string? LoadedMmprojPath { get; private set; }
    public int LoadedGpuLayers { get; private set; }
    public string? LastError { get; private set; }
    public bool IsRunning => _proc is { HasExited: false };

    /// <summary>进程已起来并且健康检查通过，可以直接发请求。</summary>
    public bool IsReady => _ready && IsRunning;

    /// <summary>最后一次被使用的时间，供闲置卸载策略判断。</summary>
    public DateTime? LastUsedAt { get; private set; }

    // 正在翻译的“租约”：当前时间还没超过这个时间点，就认为引擎在忙，闲置卸载不动它。
    // 用时间戳而不是计数器，是为了子进程被强杀、没来得及发结束通知时也能自动过期，
    // 不会把闲置卸载永久卡死。
    private long _busyUntilTick;

    /// <summary>标记一次使用（加载成功或完成翻译）。</summary>
    public void MarkUsed() => LastUsedAt = DateTime.Now;

    /// <summary>开始一段翻译：在租约到期前禁止闲置卸载。</summary>
    public void BeginTranslateLease(int seconds = 900)
    {
        var until = Environment.TickCount64 + Math.Max(10, seconds) * 1000L;
        var prev = Volatile.Read(ref _busyUntilTick);
        if (until > prev) Volatile.Write(ref _busyUntilTick, until);
        MarkUsed();
    }

    /// <summary>本轮翻译结束，解除忙碌租约。</summary>
    public void EndTranslateLease() => Volatile.Write(ref _busyUntilTick, 0);

    /// <summary>进程是否正处于加载或活跃翻译租约中（未释放）。</summary>
    public bool IsBusy => _loading || Environment.TickCount64 < Volatile.Read(ref _busyUntilTick);

    /// <summary>闲置时长，未加载或正在翻译时返回 null。</summary>
    public TimeSpan? IdleFor
    {
        get
        {
            if (!IsRunning || _loading || !LastUsedAt.HasValue) return null;
            if (Environment.TickCount64 < Volatile.Read(ref _busyUntilTick)) return null;
            return DateTime.Now - LastUsedAt.Value;
        }
    }
    public int Port => _port;
    public string BaseUrl => $"http://127.0.0.1:{_port}";
    public string LogText => _log.ToString();

    public EngineManager(string baseDir, string engineVariant = "gpu", int initialPort = 8771)
    {
        BaseDir = baseDir;
        TextModelsDir = Path.Combine(baseDir, "text-models");
        VisionModelsDir = Path.Combine(baseDir, "vision-models");
        EngineDir = ResolveEngineDir(baseDir, engineVariant);
        EngineVariant = ResolveVariant(baseDir, engineVariant);
        _port = initialPort;
        try
        {
            Directory.CreateDirectory(TextModelsDir);
            Directory.CreateDirectory(VisionModelsDir);
            MigrateLegacyModelsFolder(baseDir);
        }
        catch { /* 只读目录不致命 */ }
    }

    /// <summary>兼容老版本根目录下的 models\：首次启动自动按纯文本 / 视觉一体拆迁到 text-models\ 与 vision-models\。</summary>
    public static void MigrateLegacyModelsFolder(string baseDir)
    {
        try
        {
            var legacyDir = Path.Combine(baseDir, "models");
            if (!Directory.Exists(legacyDir)) return;

            var textDir = Path.Combine(baseDir, "text-models");
            var visionDir = Path.Combine(baseDir, "vision-models");
            Directory.CreateDirectory(textDir);
            Directory.CreateDirectory(visionDir);

            // 1) 根目录散放文件：先识别视觉配对，再移动其余主模型
            var rootGgufs = Directory.GetFiles(legacyDir, "*.gguf", SearchOption.TopDirectoryOnly)
                .Select(Path.GetFullPath).ToList();
            if (rootGgufs.Count > 0)
            {
                var rootMm = rootGgufs.Where(IsMmprojOrClipFile).ToList();
                var rootMains = rootGgufs.Where(f => !IsMmprojOrClipFile(f)).ToList();
                var movedFiles = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

                foreach (var main in rootMains)
                {
                    var matchedMm = FindBestMatchingMmproj(main, rootMm, allowSinglePairFallback: rootMains.Count == 1);
                    if (matchedMm != null)
                    {
                        MoveFileIfMissing(main, Path.Combine(visionDir, Path.GetFileName(main)));
                        MoveFileIfMissing(matchedMm, Path.Combine(visionDir, Path.GetFileName(matchedMm)));
                        movedFiles.Add(main);
                        movedFiles.Add(matchedMm);
                    }
                    else
                    {
                        MoveFileIfMissing(main, Path.Combine(textDir, Path.GetFileName(main)));
                        movedFiles.Add(main);
                    }
                }
                foreach (var mm in rootMm.Where(m => !movedFiles.Contains(m)))
                    MoveFileIfMissing(mm, Path.Combine(visionDir, Path.GetFileName(mm)));
            }

            // 2) 子目录：含 mmproj 的整夹迁入 vision-models，其余迁入 text-models
            foreach (var sub in Directory.GetDirectories(legacyDir))
            {
                try
                {
                    var name = Path.GetFileName(sub);
                    var subGgufs = Directory.GetFiles(sub, "*.gguf", SearchOption.TopDirectoryOnly);
                    if (subGgufs.Length == 0) continue;
                    var hasMm = subGgufs.Any(IsMmprojOrClipFile);
                    var destSub = Path.Combine(hasMm ? visionDir : textDir, name);
                    if (!Directory.Exists(destSub))
                        Directory.Move(sub, destSub);
                }
                catch { }
            }

            // 若旧 models 目录已完全为空则顺手清理，不强制
            if (Directory.GetFileSystemEntries(legacyDir).Length == 0)
                Directory.Delete(legacyDir, false);
        }
        catch { }
    }

    private static void MoveFileIfMissing(string srcPath, string dstPath)
    {
        if (!File.Exists(srcPath)) return;
        if (!File.Exists(dstPath))
            File.Move(srcPath, dstPath);
    }

    /// <summary>当前使用的引擎版本：gpu 或 cpu。</summary>
    public string EngineVariant { get; private set; }

    /// <summary>把版本名映射成实际目录，目录不存在时退回 engine。</summary>
    private static string ResolveEngineDir(string baseDir, string variant)
    {
        var cpuDir = Path.Combine(baseDir, "engine-cpu");
        if (string.Equals(variant, "cpu", StringComparison.OrdinalIgnoreCase) && Directory.Exists(cpuDir))
            return cpuDir;

        return Path.Combine(baseDir, "engine");
    }

    private static string ResolveVariant(string baseDir, string variant)
    {
        var cpuDir = Path.Combine(baseDir, "engine-cpu");
        return string.Equals(variant, "cpu", StringComparison.OrdinalIgnoreCase) && Directory.Exists(cpuDir)
            ? "cpu"
            : "gpu";
    }

    /// <summary>两套引擎目录各自是否存在，供设置页展示可选项。</summary>
    public static (bool Gpu, bool Cpu) DetectVariants(string baseDir) =>
        (Directory.Exists(Path.Combine(baseDir, "engine")),
         Directory.Exists(Path.Combine(baseDir, "engine-cpu")));

    /// <summary>切换到另一套引擎。调用方需要先保证模型已卸载。</summary>
    public bool SwitchEngine(string variant)
    {
        var resolved = ResolveVariant(BaseDir, variant);
        var dir = ResolveEngineDir(BaseDir, resolved);

        if (string.Equals(dir, EngineDir, StringComparison.OrdinalIgnoreCase)) return false;

        EngineVariant = resolved;
        EngineDir = dir;
        _supportsGpuCache = null;   // 换了目录，GPU 能力要重新判定
        return true;
    }

    private static readonly ConcurrentDictionary<string, (long LastWriteTicks, long Length, GgufHeaderInfo Info)> GgufMetaCache =
        new(StringComparer.OrdinalIgnoreCase);

    public static bool IsMmprojFile(string path) =>
        Path.GetFileName(path).Contains("mmproj", StringComparison.OrdinalIgnoreCase);

    private static bool IsMmprojOrClipFile(string path)
    {
        if (IsMmprojFile(path)) return true;
        var meta = ReadGgufMetadata(path);
        return meta != null
               && (string.Equals(meta.GeneralType, "mmproj", StringComparison.OrdinalIgnoreCase)
                   || string.Equals(meta.Architecture, "clip", StringComparison.OrdinalIgnoreCase));
    }

    public static List<string> FindMmprojCandidates(string dir)
    {
        try
        {
            if (string.IsNullOrWhiteSpace(dir) || !Directory.Exists(dir))
                return new List<string>();
            return Directory.GetFiles(dir, "*.gguf", SearchOption.TopDirectoryOnly)
                .Where(IsMmprojOrClipFile)
                .Select(Path.GetFullPath)
                .OrderBy(p => p, StringComparer.OrdinalIgnoreCase)
                .ToList();
        }
        catch
        {
            return new List<string>();
        }
    }

    /// <summary>读取并缓存 GGUF 文件头的架构、名称与视觉投影维度等轻量元数据（自动跳过张量与大数组）。</summary>
    public static GgufHeaderInfo? ReadGgufMetadata(string path)
    {
        try
        {
            if (string.IsNullOrWhiteSpace(path) || !File.Exists(path)) return null;
            var full = Path.GetFullPath(path);
            var fi = new FileInfo(full);
            var ticks = fi.LastWriteTimeUtc.Ticks;
            var len = fi.Length;

            if (GgufMetaCache.TryGetValue(full, out var cached)
                && cached.LastWriteTicks == ticks && cached.Length == len)
            {
                return cached.Info;
            }

            using var fs = new FileStream(full, FileMode.Open, FileAccess.Read, FileShare.ReadWrite, 65536);
            if (fs.Length < 24) return null;
            var r = new FastGgufReader(fs);

            var magic = r.ReadUInt32();
            if (magic != 0x46554747) // 'G' 'G' 'U' 'F' little-endian
                return null;

            var version = r.ReadUInt32();
            if (version < 2 || version > 3) return null;

            _ = r.ReadUInt64(); // tensor_count
            var kvCount = r.ReadUInt64();
            if (kvCount > 100_000) return null;

            string arch = "", genType = "", name = "", basename = "", projType = "";
            bool hasVisionEncoder = false;
            int projDim = 0, embLen = 0;

            static int ScalarSize(uint t) => t switch
            {
                0 or 1 or 7 => 1,
                2 or 3 => 2,
                4 or 5 or 6 => 4,
                10 or 11 or 12 => 8,
                _ => -1,
            };

            static void SkipValue(FastGgufReader r, uint t)
            {
                var sz = ScalarSize(t);
                if (sz > 0)
                {
                    r.Skip(sz);
                    return;
                }
                if (t == 8)
                {
                    var sn = r.ReadUInt64();
                    if (sn > 67_108_864) throw new InvalidDataException("string skip out of bounds");
                    r.Skip((long)sn);
                    return;
                }
                if (t == 9)
                {
                    var elemType = r.ReadUInt32();
                    var count = r.ReadUInt64();
                    if (count > 50_000_000) throw new InvalidDataException("array too large");
                    var elemSz = ScalarSize(elemType);
                    if (elemSz > 0)
                    {
                        var total = (long)count * elemSz;
                        if (total < 0) throw new EndOfStreamException();
                        r.Skip(total);
                        return;
                    }
                    for (ulong j = 0; j < count; j++)
                        SkipValue(r, elemType);
                    return;
                }
                throw new InvalidDataException($"Unknown GGUF type {t}");
            }

            static int ReadIntScalar(FastGgufReader r, uint t) => t switch
            {
                0 => r.ReadByte(),
                1 => (sbyte)r.ReadByte(),
                2 => r.ReadUInt16(),
                3 => r.ReadInt16(),
                4 => checked((int)r.ReadUInt32()),
                5 => r.ReadInt32(),
                10 => checked((int)r.ReadUInt64()),
                11 => checked((int)r.ReadInt64()),
                _ => 0,
            };

            for (ulong i = 0; i < kvCount && r.Position < r.Length; i++)
            {
                var key = r.ReadString();
                var valType = r.ReadUInt32();

                // 遇到词表数组等超长字段且关键架构/维度信息已读全时，直接提前结束（免去几十万次无意义跳过）
                if (key.StartsWith("tokenizer.", StringComparison.Ordinal)
                    && !string.IsNullOrEmpty(arch)
                    && (embLen > 0
                        || projDim > 0
                        || string.Equals(arch, "clip", StringComparison.OrdinalIgnoreCase)
                        || string.Equals(genType, "mmproj", StringComparison.OrdinalIgnoreCase)))
                {
                    break;
                }

                if (valType == 8 && string.Equals(key, "general.architecture", StringComparison.Ordinal))
                    arch = r.ReadString();
                else if (valType == 8 && string.Equals(key, "general.type", StringComparison.Ordinal))
                    genType = r.ReadString();
                else if (valType == 8 && string.Equals(key, "general.name", StringComparison.Ordinal))
                    name = r.ReadString();
                else if (valType == 8 && string.Equals(key, "general.basename", StringComparison.Ordinal))
                    basename = r.ReadString();
                else if (valType == 8 && string.Equals(key, "clip.projector_type", StringComparison.Ordinal))
                    projType = r.ReadString();
                else if (valType == 7 && string.Equals(key, "clip.has_vision_encoder", StringComparison.Ordinal))
                    hasVisionEncoder = r.ReadByte() != 0;
                else if (string.Equals(key, "clip.vision.projection_dim", StringComparison.Ordinal) && ScalarSize(valType) > 0)
                    projDim = ReadIntScalar(r, valType);
                else if (key.EndsWith(".embedding_length", StringComparison.Ordinal)
                         && !key.StartsWith("clip.", StringComparison.Ordinal)
                         && ScalarSize(valType) > 0)
                    embLen = ReadIntScalar(r, valType);
                else
                    SkipValue(r, valType);
            }

            var info = new GgufHeaderInfo(arch, genType, name, basename, projType, hasVisionEncoder, projDim, embLen);
            GgufMetaCache[full] = (ticks, len, info);
            return info;
        }
        catch
        {
            return null;
        }
    }

    /// <summary>纯内存缓冲 GGUF 头部顺序读取器，避免 BinaryReader + Seek 对几十万个词表项触发数十万次系统调用。</summary>
    private sealed class FastGgufReader(FileStream fs)
    {
        private readonly FileStream _fs = fs;
        private readonly byte[] _buf = new byte[65536];
        private int _pos;
        private int _len;

        public long Length { get; } = fs.Length;
        public long Position => _fs.Position - _len + _pos;

        private void Ensure(int needed)
        {
            if (_len - _pos >= needed) return;
            var rem = _len - _pos;
            if (rem > 0 && _pos > 0)
                Buffer.BlockCopy(_buf, _pos, _buf, 0, rem);
            _pos = 0;
            _len = rem;
            while (_len < needed)
            {
                var read = _fs.Read(_buf, _len, _buf.Length - _len);
                if (read <= 0) throw new EndOfStreamException();
                _len += read;
            }
        }

        public byte ReadByte()
        {
            Ensure(1);
            return _buf[_pos++];
        }

        public ushort ReadUInt16()
        {
            Ensure(2);
            var v = System.Buffers.Binary.BinaryPrimitives.ReadUInt16LittleEndian(_buf.AsSpan(_pos, 2));
            _pos += 2;
            return v;
        }

        public short ReadInt16()
        {
            Ensure(2);
            var v = System.Buffers.Binary.BinaryPrimitives.ReadInt16LittleEndian(_buf.AsSpan(_pos, 2));
            _pos += 2;
            return v;
        }

        public uint ReadUInt32()
        {
            Ensure(4);
            var v = System.Buffers.Binary.BinaryPrimitives.ReadUInt32LittleEndian(_buf.AsSpan(_pos, 4));
            _pos += 4;
            return v;
        }

        public int ReadInt32()
        {
            Ensure(4);
            var v = System.Buffers.Binary.BinaryPrimitives.ReadInt32LittleEndian(_buf.AsSpan(_pos, 4));
            _pos += 4;
            return v;
        }

        public ulong ReadUInt64()
        {
            Ensure(8);
            var v = System.Buffers.Binary.BinaryPrimitives.ReadUInt64LittleEndian(_buf.AsSpan(_pos, 8));
            _pos += 8;
            return v;
        }

        public long ReadInt64()
        {
            Ensure(8);
            var v = System.Buffers.Binary.BinaryPrimitives.ReadInt64LittleEndian(_buf.AsSpan(_pos, 8));
            _pos += 8;
            return v;
        }

        public void Skip(long count)
        {
            if (count <= 0) return;
            var rem = _len - _pos;
            if (count <= rem)
            {
                _pos += (int)count;
                return;
            }
            var target = Position + count;
            if (target > Length) throw new EndOfStreamException();
            _pos = 0;
            _len = 0;
            _fs.Seek(target, SeekOrigin.Begin);
        }

        public string ReadString()
        {
            var n = ReadUInt64();
            if (n > 16_777_216) throw new InvalidDataException("string too long");
            if (n == 0) return "";
            var len = (int)n;
            if (len <= _buf.Length)
            {
                Ensure(len);
                var s = Encoding.UTF8.GetString(_buf, _pos, len);
                _pos += len;
                return s;
            }
            var dst = new byte[len];
            var copied = 0;
            var rem = _len - _pos;
            if (rem > 0)
            {
                var take = Math.Min(rem, len);
                Buffer.BlockCopy(_buf, _pos, dst, 0, take);
                _pos += take;
                copied += take;
            }
            while (copied < len)
            {
                var r = _fs.Read(dst, copied, len - copied);
                if (r <= 0) throw new EndOfStreamException();
                copied += r;
            }
            return Encoding.UTF8.GetString(dst);
        }
    }

    /// <summary>校验 mmproj 与主模型是否架构/投影维度兼容。</summary>
    public static bool IsCompatibleMmproj(string mainPath, string mmprojPath, out string? reason)
    {
        reason = null;
        var main = ReadGgufMetadata(mainPath);
        var mm = ReadGgufMetadata(mmprojPath);
        if (main == null || mm == null) return true;

        if (!string.IsNullOrEmpty(mm.GeneralType)
            && !string.Equals(mm.GeneralType, "mmproj", StringComparison.OrdinalIgnoreCase)
            && !string.Equals(mm.Architecture, "clip", StringComparison.OrdinalIgnoreCase))
        {
            reason = $"'{Path.GetFileName(mmprojPath)}' 不是有效的 mmproj 视觉投影文件";
            return false;
        }

        if (mm.ProjectionDim > 0 && main.EmbeddingLength > 0 && mm.ProjectionDim != main.EmbeddingLength)
        {
            reason = $"视觉投影维度 ({mm.ProjectionDim}) 与主模型隐藏层维度 ({main.EmbeddingLength}) 不匹配";
            return false;
        }

        if (!string.IsNullOrEmpty(mm.ProjectorType) && !string.IsNullOrEmpty(main.Architecture))
        {
            var proj = mm.ProjectorType.ToLowerInvariant();
            var arch = main.Architecture.ToLowerInvariant();
            if ((proj.Contains("qwen") && !arch.Contains("qwen"))
                || (proj.Contains("gemma") && !arch.Contains("gemma"))
                || (proj.Contains("hunyuan") && !arch.Contains("hunyuan"))
                || (proj.Contains("paddle") && !arch.Contains("paddle"))
                || (proj.Contains("pixtral") && !arch.Contains("mistral") && !arch.Contains("llama"))
                || (proj.Contains("internvl") && !arch.Contains("intern") && !arch.Contains("qwen"))
                || (proj.Contains("minicpm") && !arch.Contains("minicpm") && !arch.Contains("qwen")))
            {
                reason = $"视觉投影类型 ({mm.ProjectorType}) 与主模型架构 ({main.Architecture}) 不兼容";
                return false;
            }
        }

        return true;
    }

    private static string NormalizeModelId(string? s)
    {
        if (string.IsNullOrWhiteSpace(s)) return "";
        var sb = new StringBuilder(s.Length);
        foreach (var ch in s.ToLowerInvariant())
        {
            if ((ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9') || ch == '.')
                sb.Append(ch);
        }
        return sb.ToString();
    }

    private static readonly string[] QuantSuffixTokens =
    {
        "mmproj", "ud", "q4_k_xl", "q4_k_m", "q4_k_s", "q4_0", "q5_k_m", "q5_k_s",
        "q6_k", "q8_0", "q3_k_m", "q2_k", "iq4_xs", "iq4_nl", "fp16", "bf16", "f16", "f32"
    };

    private static string NormalizeMmprojStem(string mmprojPath)
    {
        var stem = Path.GetFileNameWithoutExtension(mmprojPath).ToLowerInvariant();
        var parts = stem.Split(new[] { '-', '_', ' ' }, StringSplitOptions.RemoveEmptyEntries)
            .Where(p => !QuantSuffixTokens.Contains(p));
        return NormalizeModelId(string.Concat(parts));
    }

    /// <summary>在候选 mmproj 列表中为主模型寻找架构兼容且元数据/文件名最匹配的一项。</summary>
    public static string? FindBestMatchingMmproj(
        string mainPath, IReadOnlyList<string> mmprojCandidates, bool allowSinglePairFallback = false)
    {
        if (mmprojCandidates.Count == 0) return null;

        var mainMeta = ReadGgufMetadata(mainPath);
        var mainFileNorm = NormalizeModelId(Path.GetFileNameWithoutExtension(mainPath));
        var mainNameNorm = NormalizeModelId(mainMeta?.Name);
        var mainBaseNorm = NormalizeModelId(mainMeta?.Basename);

        string? bestPath = null;
        var bestScore = 0;
        var bestStemMatch = false;
        var threshold = allowSinglePairFallback ? 40 : 60;

        foreach (var mm in mmprojCandidates)
        {
            if (!IsCompatibleMmproj(mainPath, mm, out _))
                continue;

            var mmMeta = ReadGgufMetadata(mm);
            var mmNameNorm = NormalizeModelId(mmMeta?.Name);
            var mmBaseNorm = NormalizeModelId(mmMeta?.Basename);
            var mmStemNorm = NormalizeMmprojStem(mm);

            var score = 0;
            var stemMatched = false;

            if ((mmNameNorm.Length >= 3 && (mmNameNorm == mainNameNorm || mmNameNorm == mainBaseNorm))
                || (mmBaseNorm.Length >= 3 && (mmBaseNorm == mainNameNorm || mmBaseNorm == mainBaseNorm)))
            {
                score = 100;
            }
            else if ((mmNameNorm.Length >= 4 && (mainFileNorm.Contains(mmNameNorm, StringComparison.Ordinal)
                                                 || (mainNameNorm.Length >= 4 && mainNameNorm.Contains(mmNameNorm, StringComparison.Ordinal))))
                     || (mmBaseNorm.Length >= 4 && (mainFileNorm.Contains(mmBaseNorm, StringComparison.Ordinal)
                                                    || (mainNameNorm.Length >= 4 && mainNameNorm.Contains(mmBaseNorm, StringComparison.Ordinal)))))
            {
                score = 80;
            }
            else if (mmStemNorm.Length >= 4 && mainFileNorm.Contains(mmStemNorm, StringComparison.Ordinal))
            {
                score = 60;
                stemMatched = true;
            }
            else if (allowSinglePairFallback && mmprojCandidates.Count == 1)
            {
                score = 40;
            }

            if (mmStemNorm.Length >= 4 && mainFileNorm.Contains(mmStemNorm, StringComparison.Ordinal))
                stemMatched = true;

            if (score < threshold) continue;

            if (score > bestScore
                || (score == bestScore && stemMatched && !bestStemMatch)
                || (score == bestScore && stemMatched == bestStemMatch && string.Compare(mm, bestPath, StringComparison.OrdinalIgnoreCase) < 0))
            {
                bestScore = score;
                bestPath = mm;
                bestStemMatch = stemMatched;
            }
        }

        return bestPath;
    }

    private static bool IsPathInsideDirectory(string filePath, string dirPath)
    {
        try
        {
            var fullFile = Path.GetFullPath(filePath);
            var fullDir = Path.GetFullPath(dirPath).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
            return fullFile.StartsWith(fullDir, StringComparison.OrdinalIgnoreCase);
        }
        catch
        {
            return false;
        }
    }

    public ModelInfo? ResolveSelectedModel(AppConfig cfg)
    {
        if (cfg.IsVisionWorkMode)
        {
            var visions = ScanVisionModels(cfg.CustomVisionModels, cfg.HiddenVisionModels);
            if (visions.Count == 0) return null;
            return visions.FirstOrDefault(m =>
                       string.Equals(m.DisplayName, cfg.SelectedVisionModel, StringComparison.OrdinalIgnoreCase))
                   ?? visions[0];
        }

        var texts = ScanTextModels(cfg.CustomModelPaths, cfg.HiddenTextModels);
        if (texts.Count == 0) return null;
        return texts.FirstOrDefault(m =>
                   string.Equals(m.DisplayName, cfg.SelectedModel, StringComparison.OrdinalIgnoreCase))
               ?? texts[0];
    }

    /// <summary>只扫描纯文本翻译模型（text-models 目录及用户自定义纯文本路径）。</summary>
    public List<ModelInfo> ScanTextModels(
        IEnumerable<string>? extraPaths = null,
        IEnumerable<string>? hiddenNames = null)
    {
        var list = new List<ModelInfo>();
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var hidden = hiddenNames != null
            ? new HashSet<string>(hiddenNames, StringComparer.OrdinalIgnoreCase)
            : new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        void TryAddPlain(string full, bool isCustomPath)
        {
            if (IsMmprojOrClipFile(full) || !File.Exists(full)) return;
            var fi = new FileInfo(full);
            var display = Path.GetFileNameWithoutExtension(fi.Name);
            if (!isCustomPath && hidden.Contains(display)) return;
            if (!seen.Add(full)) return;
            list.Add(new ModelInfo(full, display, fi.Length, GuessQuant(fi.Name), isCustomPath));
        }

        try
        {
            if (Directory.Exists(TextModelsDir))
            {
                foreach (var f in Directory.GetFiles(TextModelsDir, "*.gguf", SearchOption.TopDirectoryOnly))
                    TryAddPlain(Path.GetFullPath(f), isCustomPath: false);

                foreach (var sub in Directory.GetDirectories(TextModelsDir))
                {
                    try
                    {
                        foreach (var f in Directory.GetFiles(sub, "*.gguf", SearchOption.TopDirectoryOnly))
                            TryAddPlain(Path.GetFullPath(f), isCustomPath: false);
                    }
                    catch { }
                }
            }
        }
        catch { }

        if (extraPaths != null)
        {
            foreach (var raw in extraPaths)
            {
                try
                {
                    if (string.IsNullOrWhiteSpace(raw)) continue;
                    var full = Path.GetFullPath(raw.Trim());
                    if (!full.EndsWith(".gguf", StringComparison.OrdinalIgnoreCase)) continue;
                    TryAddPlain(full, isCustomPath: true);
                }
                catch { }
            }
        }

        return list.OrderByDescending(m => m.SizeBytes).ToList();
    }

    /// <summary>只扫描视觉一体模型（vision-models 目录内 .gguf + mmproj 自动配对，以及用户手动配对的视觉模型）。</summary>
    public List<ModelInfo> ScanVisionModels(
        IEnumerable<VisionModelEntry>? customVisionModels = null,
        IEnumerable<string>? hiddenNames = null)
    {
        var list = new List<ModelInfo>();
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var hidden = hiddenNames != null
            ? new HashSet<string>(hiddenNames, StringComparer.OrdinalIgnoreCase)
            : new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        void TryAddVision(string mainFull, string mmprojFull, string? displayOverride, bool isCustomPath)
        {
            if (IsMmprojOrClipFile(mainFull) || !File.Exists(mainFull) || !File.Exists(mmprojFull)) return;
            var fiMain = new FileInfo(mainFull);
            var fiMm = new FileInfo(mmprojFull);
            var display = !string.IsNullOrWhiteSpace(displayOverride)
                ? displayOverride.Trim()
                : Path.GetFileNameWithoutExtension(fiMain.Name);
            if (!isCustomPath && hidden.Contains(display)) return;
            if (!seen.Add(mainFull)) return;
            list.Add(new ModelInfo(
                mainFull,
                display,
                fiMain.Length + fiMm.Length,
                GuessQuant(fiMain.Name),
                isCustomPath,
                mmprojFull));
        }

        if (customVisionModels != null)
        {
            foreach (var v in customVisionModels)
            {
                try
                {
                    if (v == null || string.IsNullOrWhiteSpace(v.ModelPath) || string.IsNullOrWhiteSpace(v.MmprojPath))
                        continue;
                    var mainFull = Path.GetFullPath(v.ModelPath.Trim());
                    var mmFull = Path.GetFullPath(v.MmprojPath.Trim());
                    var isCustom = !IsPathInsideDirectory(mainFull, VisionModelsDir);
                    TryAddVision(mainFull, mmFull, v.DisplayName, isCustomPath: isCustom);
                }
                catch { }
            }
        }

        try
        {
            if (Directory.Exists(VisionModelsDir))
            {
                var rootGgufs = Directory.GetFiles(VisionModelsDir, "*.gguf", SearchOption.TopDirectoryOnly)
                    .Select(Path.GetFullPath).ToList();
                var rootMm = rootGgufs.Where(IsMmprojOrClipFile).ToList();
                var rootMains = rootGgufs.Where(f => !IsMmprojOrClipFile(f)).ToList();
                foreach (var main in rootMains)
                {
                    try
                    {
                        var matchedMm = FindBestMatchingMmproj(main, rootMm, allowSinglePairFallback: rootMains.Count == 1);
                        if (matchedMm != null)
                            TryAddVision(main, matchedMm, null, isCustomPath: false);
                    }
                    catch { }
                }

                foreach (var sub in Directory.GetDirectories(VisionModelsDir))
                {
                    try
                    {
                        var subGgufs = Directory.GetFiles(sub, "*.gguf", SearchOption.TopDirectoryOnly)
                            .Select(Path.GetFullPath).ToList();
                        if (subGgufs.Count == 0) continue;
                        var subMm = subGgufs.Where(IsMmprojOrClipFile).ToList();
                        var subMains = subGgufs.Where(f => !IsMmprojOrClipFile(f)).ToList();
                        var singleFolderPair = subMains.Count == 1 && subMm.Count == 1;
                        foreach (var m in subMains)
                        {
                            var matchedMm = FindBestMatchingMmproj(m, subMm, allowSinglePairFallback: singleFolderPair);
                            if (matchedMm != null)
                                TryAddVision(m, matchedMm, null, isCustomPath: false);
                        }
                    }
                    catch { }
                }
            }
        }
        catch { }

        return list.OrderByDescending(m => m.SizeBytes).ToList();
    }

    /// <summary>合并返回纯文本与视觉模型（保留供兼容调用，新代码优先调用 ScanTextModels / ScanVisionModels）。</summary>
    public List<ModelInfo> ScanModels(
        IEnumerable<string>? extraPaths = null,
        IEnumerable<VisionModelEntry>? customVisionModels = null)
    {
        var combined = new List<ModelInfo>();
        combined.AddRange(ScanVisionModels(customVisionModels));
        combined.AddRange(ScanTextModels(extraPaths));
        return combined.OrderByDescending(m => m.SizeBytes).ToList();
    }

    /// <summary>
    /// 按需扫描本机常见本地大模型目录（LM Studio / GPT4All / Jan / llama.cpp / ModelScope / HuggingFace / 下载目录）中的有效 .gguf 文件。
    /// 纯按需执行，零后台轮询与常驻占用。
    /// </summary>
    public static List<string> DiscoverCommonModels(string excludeModelsDir, IEnumerable<string>? existingPaths = null)
    {
        var home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        var localApp = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);

        var roots = new (string Dir, int MaxDepth)[]
        {
            (Path.Combine(home, ".lmstudio", "models"), 4),
            (Path.Combine(home, ".cache", "lm-studio", "models"), 4),
            (Path.Combine(localApp, "nomic.ai", "GPT4All"), 2),
            (Path.Combine(home, "jan", "models"), 3),
            (Path.Combine(localApp, "llama.cpp"), 2),
            (Path.Combine(home, ".cache", "modelscope", "hub"), 4),
            (Path.Combine(home, ".cache", "huggingface", "hub"), 4),
            (Path.Combine(home, "Downloads"), 1),
        };

        var excludePrefix = "";
        try { excludePrefix = Path.GetFullPath(excludeModelsDir).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar; }
        catch { }

        var known = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (existingPaths != null)
        {
            foreach (var p in existingPaths)
            {
                try { if (!string.IsNullOrWhiteSpace(p)) known.Add(Path.GetFullPath(p)); } catch { }
            }
        }

        var found = new List<string>();
        void ScanDir(string dir, int depth)
        {
            if (depth < 0 || !Directory.Exists(dir)) return;
            try
            {
                foreach (var f in Directory.EnumerateFiles(dir, "*.gguf", SearchOption.TopDirectoryOnly))
                {
                    try
                    {
                        var full = Path.GetFullPath(f);
                        if (IsMmprojFile(full)) continue;
                        if (!string.IsNullOrEmpty(excludePrefix) && full.StartsWith(excludePrefix, StringComparison.OrdinalIgnoreCase))
                            continue;
                        if (!known.Add(full)) continue;
                        if (ValidateGgufHeader(full).Ok)
                            found.Add(full);
                    }
                    catch { }
                }
            }
            catch { }

            if (depth == 0) return;
            try
            {
                foreach (var sub in Directory.EnumerateDirectories(dir))
                {
                    try
                    {
                        var attr = File.GetAttributes(sub);
                        if ((attr & FileAttributes.ReparsePoint) != 0) continue; // 跳过符号链接避免死循环
                        ScanDir(sub, depth - 1);
                    }
                    catch { }
                }
            }
            catch { }
        }

        foreach (var (dir, depth) in roots)
            ScanDir(dir, depth);

        return found;
    }

    private static string GuessQuant(string fileName)
    {
        var n = fileName.ToUpperInvariant();
        if (n.Contains("1.25")) return "1.25-bit";
        if (n.Contains("2BIT") || n.Contains("2-BIT") || n.Contains("Q2_K")) return "2-bit";
        if (n.Contains("UD-Q4_K_XL")) return "UD-Q4_K_XL";
        if (n.Contains("Q5KS")) return "Q5_K_S";
        if (n.Contains("Q4KM")) return "Q4_K_M";
        if (n.Contains("FP16") || n.Contains(".F16")) return "FP16";
        if (n.Contains("BF16")) return "BF16";
        foreach (var q in new[] { "Q8_0", "Q6_K", "Q5_K_M", "Q5_K_S", "Q4_K_M", "Q4_K_S", "Q4_0", "IQ4_XS", "IQ4_NL", "Q3_K_M" })
            if (n.Contains(q)) return q;
        return "未知";
    }

    /// <summary>识别需要腾讯专用内核的极限量化格式，这类文件通用 llama.cpp 加载不了。</summary>
    private static bool IsExoticQuant(string path)
    {
        var n = Path.GetFileName(path).ToUpperInvariant();
        return n.Contains("2BIT") || n.Contains("2-BIT") || n.Contains("1.25") || n.Contains("STQ");
    }

    /// <summary>引擎目录是否完整。</summary>
    public bool EngineReady => File.Exists(Path.Combine(EngineDir, "llama-server.exe"));

    private bool? _supportsGpuCache;

    /// <summary>当前引擎目录是否具备 GPU 推理能力（有 GPU 后端且检测到设备）。</summary>
    public bool SupportsGpu => _supportsGpuCache ??= DetectGpu(EngineDir);

    private static readonly Dictionary<string, (long Stamp, bool Ok, string Backend, string Device)> GpuProbeCache =
        new(StringComparer.OrdinalIgnoreCase);

    private static readonly string[] GpuBackendDlls = { "ggml-cuda.dll", "ggml-vulkan.dll", "ggml-rocm.dll" };

    /// <summary>查找引擎目录下的 GPU 后端动态库（CUDA / Vulkan / ROCm），找不到返回 null。</summary>
    private static string? FindGpuBackendDll(string engineDir)
    {
        foreach (var name in GpuBackendDlls)
        {
            var path = Path.Combine(engineDir, name);
            if (File.Exists(path)) return path;
        }
        return null;
    }

    /// <summary>指定引擎目录是否带有 GPU 后端文件（CUDA / Vulkan / ROCm）。</summary>
    public static bool HasGpuBackend(string engineDir) => FindGpuBackendDll(engineDir) != null;

    /// <summary>返回引擎目录内置的 GPU 后端类型：CUDA / Vulkan / ROCm，纯 CPU 版返回空串。</summary>
    public static string GetGpuBackendKind(string engineDir)
    {
        var dll = FindGpuBackendDll(engineDir);
        if (dll == null) return "";
        var name = Path.GetFileName(dll);
        if (name.Contains("cuda", StringComparison.OrdinalIgnoreCase)) return "CUDA";
        if (name.Contains("vulkan", StringComparison.OrdinalIgnoreCase)) return "Vulkan";
        if (name.Contains("rocm", StringComparison.OrdinalIgnoreCase)) return "ROCm";
        return "GPU";
    }

    /// <summary>检测是否真的能用 GPU，用于界面提示。</summary>
    public static bool DetectGpu(string engineDir) => DetectGpuInfo(engineDir).Ok;

    /// <summary>
    /// 检测 GPU 能力并返回主设备名称（如 Vulkan / NVIDIA GeForce RTX 4070 Laptop GPU）。
    /// 结果按“引擎目录 + GPU 后端文件版本”缓存，避免每次打开设置页都拉起 llama-server。
    /// </summary>
    public static (bool Ok, string Backend, string DeviceName) DetectGpuInfo(string engineDir)
    {
        try
        {
            // 先看有没有 GPU 后端文件（CUDA/Vulkan/ROCm），没有就不用费劲起进程了（纯 CPU 版走这条）
            var gpuBackend = FindGpuBackendDll(engineDir);
            if (gpuBackend == null) return (false, "", "");

            var backendKind = GetGpuBackendKind(engineDir);
            var fi = new FileInfo(gpuBackend);
            var stamp = fi.LastWriteTimeUtc.Ticks ^ fi.Length;
            lock (GpuProbeCache)
            {
                if (GpuProbeCache.TryGetValue(engineDir, out var hit) && hit.Stamp == stamp)
                    return (hit.Ok, hit.Backend, hit.Device);
            }

            var psi = new ProcessStartInfo(Path.Combine(engineDir, "llama-server.exe"), "--list-devices")
            {
                WorkingDirectory = engineDir,
                UseShellExecute = false,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                CreateNoWindow = true,
            };
            using var p = Process.Start(psi);
            if (p == null) return (false, backendKind, "");

            // 并发消费 stdout/stderr 再等退出，避免输出超过管道缓冲导致死锁；超时直接杀掉避免僵尸进程
            var stdoutTask = p.StandardOutput.ReadToEndAsync();
            var stderrTask = p.StandardError.ReadToEndAsync();
            if (!p.WaitForExit(4000))
            {
                try { p.Kill(entireProcessTree: true); } catch { /* 可能已退出 */ }
                return (false, backendKind, "");
            }

            var stdout = stdoutTask.Wait(500) ? stdoutTask.Result : "";
            var stderr = stderrTask.Wait(500) ? stderrTask.Result : "";
            var output = stdout + "\n" + stderr;
            var device = ParsePrimaryGpuDevice(output, out var detectedBackend);
            var ok = !string.IsNullOrEmpty(detectedBackend);
            var finalBackend = ok ? detectedBackend : backendKind;

            lock (GpuProbeCache) GpuProbeCache[engineDir] = (stamp, ok, finalBackend, device);
            return (ok, finalBackend, device);
        }
        catch
        {
            return (false, "", "");
        }
    }

    private static string ParsePrimaryGpuDevice(string output, out string backend)
    {
        backend = "";
        foreach (var raw in output.Split('\n'))
        {
            var line = raw.Trim();
            foreach (var tag in new[] { "CUDA", "Vulkan", "ROCm" })
            {
                if (!line.StartsWith(tag, StringComparison.OrdinalIgnoreCase)) continue;
                var colon = line.IndexOf(':');
                if (colon < 0) continue;

                backend = tag;
                var name = line[(colon + 1)..].Trim();
                // 去掉末尾的 "(7948 MiB, 7180 MiB free)" 显存标注，界面展示更清爽
                var paren = name.LastIndexOf(" (", StringComparison.Ordinal);
                if (paren > 0 && name.EndsWith(")", StringComparison.Ordinal))
                    name = name[..paren].Trim();
                return name;
            }
        }
        return "";
    }

    /// <summary>
    /// 基础 GGUF 文件头校验（前 4 字节必须为 "GGUF" 且体积合理）。
    /// 不限制用户自行放置的第三方模型，仅防止损坏/截断/误下成网页的文件导致引擎崩溃。
    /// </summary>
    public static (bool Ok, string Reason) ValidateGgufHeader(string filePath)
    {
        try
        {
            if (!File.Exists(filePath)) return (false, "模型文件不存在");
            var fi = new FileInfo(filePath);
            if (fi.Length < 64 * 1024)
                return (false, "模型文件体积过小，可能未下载完整或已损坏。");

            Span<byte> magic = stackalloc byte[4];
            using var fs = File.OpenRead(filePath);
            if (fs.Read(magic) < 4
                || magic[0] != (byte)'G'
                || magic[1] != (byte)'G'
                || magic[2] != (byte)'U'
                || magic[3] != (byte)'F')
            {
                return (false, "模型文件格式无效（缺少 GGUF 文件头），可能下载损坏或不是有效的 .gguf 模型。");
            }
            return (true, "");
        }
        catch (Exception ex)
        {
            return (false, "无法读取模型文件：" + ex.Message);
        }
    }

    /// <summary>加载指定模型（可选附带多模态 --mmproj）。会先卸掉正在跑的那个。</summary>
    public async Task<(bool Ok, string Message)> LoadAsync(
        string ggufPath, int gpuLayers, int ctx, CancellationToken ct = default, string? mmprojPath = null)
    {
        if (!EngineReady)
            return (false, "引擎文件缺失，engine 目录下找不到 llama-server.exe");

        var check = ValidateGgufHeader(ggufPath);
        if (!check.Ok)
            return (false, check.Reason);

        var normMmproj = string.IsNullOrWhiteSpace(mmprojPath) ? null : mmprojPath.Trim();
        if (normMmproj != null)
        {
            var mmCheck = ValidateGgufHeader(normMmproj);
            if (!mmCheck.Ok)
                return (false, "mmproj 视觉投影文件无效：" + mmCheck.Reason);
        }

        // 串行化加载：别的调用方正在加载时在这里排队，等它加载完直接复用结果
        await _loadGate.WaitAsync(ct);
        try
        {
            if (IsReady
                && string.Equals(LoadedModelPath, ggufPath, StringComparison.OrdinalIgnoreCase)
                && string.Equals(LoadedMmprojPath ?? "", normMmproj ?? "", StringComparison.OrdinalIgnoreCase)
                && LoadedGpuLayers == gpuLayers)
                return (true, "已加载");

            Unload();
            _log.Clear();

            // 加载期间也算“在用”：否则闲置计时用的是上次使用时间，
            // 闲置卸载后重新加载时，定时器会把还没加载完的进程当成闲置进程杀掉。
            _loading = true;
            MarkUsed();

            // 附加参数：-np 1 只开一个槽位（翻译不需要并发），--cache-ram 0 关闭提示词的内存缓存
            // （实测每次翻译会多留约 20MB，连续使用会一路涨到数百 MB，且对划词翻译没有收益）。
            // 万一用户换了不认识这两个参数的老版引擎，自动去掉后重试一次。
            var useExtra = true;

            // 端口探测和实际使用之间有空窗，别的进程可能抢占；万一冲突就换端口重试。
            for (var attempt = 0; attempt < 4; attempt++)
            {
                var result = await LaunchAndWaitAsync(ggufPath, gpuLayers, ctx, useExtra, normMmproj, ct);
                if (result.Ok) return result;

                if (useExtra && IsUnknownArgument(result.Message))
                {
                    useExtra = false;
                    continue;
                }

                if (attempt < 3 && IsPortInUse(result.Message))
                {
                    _port++;   // 从刚冲突的端口的下一个开始找
                    continue;
                }

                return result;
            }

            return (false, "端口持续被占用，请稍后重试");
        }
        finally
        {
            _loading = false;
            _loadGate.Release();
        }
    }

    private static bool IsUnknownArgument(string message) =>
        message.Contains("invalid argument", StringComparison.OrdinalIgnoreCase)
        || message.Contains("unknown argument", StringComparison.OrdinalIgnoreCase)
        || message.Contains("unrecognized", StringComparison.OrdinalIgnoreCase);

    private static bool IsPortInUse(string message) =>
        message.Contains("address already in use", StringComparison.OrdinalIgnoreCase)
        || message.Contains("address in use", StringComparison.OrdinalIgnoreCase);

    private async Task<(bool Ok, string Message)> LaunchAndWaitAsync(
        string ggufPath, int gpuLayers, int ctx, bool useExtraArgs, string? mmprojPath, CancellationToken ct)
    {
        _port = FindFreePort(_port);
        // 线程数降到物理核数的一半（最少 1）：CPU 推理占满核心时会把 UI 线程
        // 挤掉，导致翻译中浮窗拖不动、按钮点不了、切 CPU 引擎无响应。
        // 配合 Idle 优先级，推理只在空闲时跑，交互全程流畅。
        var threads = Math.Max(1, Environment.ProcessorCount / 2);
        // --reasoning off：Qwen3 这类模型默认会先输出一段思考过程，
        // 翻译场景不需要，关掉能让结果更干净也更快。对没有思考模式的模型无副作用。
        var args = $"-m \"{ggufPath}\" --port {_port} -ngl {gpuLayers} -c {ctx} --host 127.0.0.1 -t {threads} --no-webui --reasoning off";
        if (!string.IsNullOrWhiteSpace(mmprojPath))
            args += $" --mmproj \"{mmprojPath}\"";
        if (useExtraArgs)
        {
            args += " -np 1 --cache-ram 0";
            if (!string.IsNullOrWhiteSpace(mmprojPath))
                args += " --reasoning-budget 0";
            // GPU 模式：-sm none 只用主 GPU，避免双显卡笔记本把模型拆到核显拖慢 3 倍；
            // CPU 模式：-dev none 禁用 GPU 后端初始化，实现 Vulkan/CUDA 引擎下 CPU 推理 0MB 显存占用。
            args += gpuLayers > 0 ? " -sm none" : " -dev none";
            if (!string.IsNullOrWhiteSpace(mmprojPath) && gpuLayers <= 0)
                args += " --no-mmproj-offload";
        }

        var psi = new ProcessStartInfo(Path.Combine(EngineDir, "llama-server.exe"), args)
        {
            WorkingDirectory = EngineDir,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };

        // CPU 推理时 llama-server 会用 -t 线程数占满核心，把 UI 线程和鼠标
        // 消息处理全挤掉，表现就是「翻译中浮窗拖不动、设置按钮点不了」。
        // 这里让它以低于正常的优先级运行：翻译慢一点点，但界面始终流畅。
        // 对 GPU 引擎无副作用——GPU 推理主要吃显卡，几乎不占用 CPU。
        try
        {
            psi.Environment["LLAMA_SERVER_PRIORITY_LOW"] = "1";
        }
        catch { /* 环境变量操作失败时忽略 */ }

        try
        {
            psi.Environment["PATH"] = EngineDir + ";" + (Environment.GetEnvironmentVariable("PATH") ?? "");
        }
        catch { /* 环境变量操作失败时依赖同目录 dll 解析 */ }

        try
        {
            _proc = Process.Start(psi);

            if (_proc == null)
            {
                AppendLog("error: Process.Start 返回 null");
                return (false, "启动 llama-server 失败");
            }

            // 把 llama-server 优先级降到 Idle（最低）：
            // 本地 CPU 推理会用满所有核心，把 UI 线程和鼠标消息处理全挤掉，
            // 表现就是「翻译中浮窗拖不动、设置按钮点不了、切 CPU 引擎直接无响应」。
            // Idle 优先级让系统只在完全空闲时才跑推理，界面永远流畅。
            // GPU 推理主要吃显卡，几乎不受影响。
            try { _proc.PriorityClass = ProcessPriorityClass.Idle; } catch { }

            // 把 llama-server 绑到 Job 对象：Job 句柄随主进程释放时，
            // 系统会直接杀掉里面的所有进程。这样即使主进程被任务管理器
            // 强杀、崩溃，也不会留下占着显存的孤儿进程。
            if (_proc != null)
            {
                try { AssignProcessToJobObject(JobHandle, _proc.Handle); }
                catch { /* 绑定失败不影响启动，还有启动时的孤儿清理兜底 */ }
            }
            if (_proc == null) return (false, "无法启动推理引擎");

            _proc.OutputDataReceived += (_, e) => { if (e.Data != null) AppendLog(e.Data); };
            _proc.ErrorDataReceived += (_, e) => { if (e.Data != null) AppendLog(e.Data); };
            _proc.BeginOutputReadLine();
            _proc.BeginErrorReadLine();
            LoadedModelPath = ggufPath;
            LoadedMmprojPath = mmprojPath;
            LoadedGpuLayers = gpuLayers;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return (false, "启动失败：" + ex.Message);
        }

        // 等待模型加载完成（大模型可能要十几秒）
        var proc = _proc;
        try
        {
            for (var i = 0; i < 240; i++)
            {
                ct.ThrowIfCancellationRequested();
                await Task.Delay(250, ct);

                // 等待期间被别处卸载了（切换引擎、退出等）：不要再对着空引用或别的进程轮询
                if (proc == null || !ReferenceEquals(_proc, proc))
                {
                    LastError = "加载被中断";
                    return (false, LastError);
                }

                if (proc.HasExited)
                {
                    var tail = Tail(600);
                    var msg = IsExoticQuant(ggufPath)
                        ? "这个模型用的是腾讯 AngelSlim 的极限量化内核，需要专用推理引擎，通用的 llama.cpp 加载不了。\n\n请换用同目录下的 Q4_K_M 版本，速度和质量都更好。"
                        : "引擎异常退出：" + tail;
                    LastError = msg;
                    Unload();
                    return (false, LastError);
                }

                if (await HealthAsync(ct))
                {
                    _ready = true;
                    MarkUsed();
                    return (true, "加载完成");
                }
            }

            LastError = "加载超时";
            Unload();
            return (false, LastError);
        }
        catch
        {
            // 取消或任何异常都要把已启动的引擎杀掉，否则残留进程一直占着显存
            Unload();
            throw;
        }
    }

    private async Task<bool> HealthAsync(CancellationToken ct)
    {
        try
        {
            using var resp = await _http.GetAsync($"{BaseUrl}/health", ct);
            if (!resp.IsSuccessStatusCode) return false;
            var text = await resp.Content.ReadAsStringAsync(ct);
            return text.Contains("ok", StringComparison.OrdinalIgnoreCase);
        }
        catch
        {
            return false;
        }
    }

    public void Unload()
    {
        _ready = false;
        try
        {
            if (_proc is { HasExited: false })
            {
                _proc.Kill(entireProcessTree: true);
                if (!_proc.WaitForExit(3000))
                {
                    // 3 秒还没退，属于极端情况（进程卡在内核态）。记一笔，
                    // 引用照常置空，残留进程会占着旧端口，新进程会另选端口。
                    AppendLog("warning: llama-server 未在 3 秒内退出");
                }
            }
        }
        catch { /* 进程可能已经没了 */ }
        finally
        {
            try { _proc?.Dispose(); } catch { }
            _proc = null;
            LoadedModelPath = null;
            LoadedMmprojPath = null;
            LoadedGpuLayers = 0;
        }
    }

    private static int FindFreePort(int start)
    {
        for (var p = start; p < start + 40; p++)
        {
            try
            {
                var l = new System.Net.Sockets.TcpListener(System.Net.IPAddress.Loopback, p);
                l.Start();
                l.Stop();
                return p;
            }
            catch { /* 被占用，试下一个 */ }
        }
        return start;
    }

    private void AppendLog(string line)
    {
        lock (_log)
        {
            _log.AppendLine(line);
            if (_log.Length > 24000) _log.Remove(0, _log.Length - 16000);
        }
    }

    private string Tail(int n)
    {
        var s = LogText;
        return s.Length <= n ? s : s[^n..];
    }

    // ---- Job Object：保证 llama-server 随主进程一起退出 ----
    //
    // 不用 Job 的话，主进程被强杀（任务管理器结束任务、崩溃）时 Unload 跑不到，
    // 子进程就成了孤儿，一直占着显存。绑进 Job 后由系统负责回收。

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateJobObject(IntPtr attrs, string? name);

    [DllImport("kernel32.dll")]
    private static extern bool SetInformationJobObject(
        IntPtr job, int infoClass, IntPtr info, uint length);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_BASIC_LIMIT_INFORMATION
    {
        public long PerProcessUserTimeLimit;
        public long PerJobUserTimeLimit;
        public uint LimitFlags;
        public UIntPtr MinimumWorkingSetSize;
        public UIntPtr MaximumWorkingSetSize;
        public uint ActiveProcessLimit;
        public UIntPtr Affinity;
        public uint PriorityClass;
        public uint SchedulingClass;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct IO_COUNTERS
    {
        public ulong ReadOperationCount;
        public ulong WriteOperationCount;
        public ulong OtherOperationCount;
        public ulong ReadTransferCount;
        public ulong WriteTransferCount;
        public ulong OtherTransferCount;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION
    {
        public JOBOBJECT_BASIC_LIMIT_INFORMATION BasicLimitInformation;
        public IO_COUNTERS IoInfo;
        public UIntPtr ProcessMemoryLimit;
        public UIntPtr JobMemoryLimit;
        public UIntPtr PeakProcessMemoryUsed;
        public UIntPtr PeakJobMemoryUsed;
    }

    private const int JobObjectExtendedLimitInformation = 9;
    private const uint JobObjectLimitKillOnJobClose = 0x2000;

    private static readonly IntPtr JobHandle = CreateKillOnCloseJob();

    private static IntPtr CreateKillOnCloseJob()
    {
        try
        {
            var job = CreateJobObject(IntPtr.Zero, null);
            if (job == IntPtr.Zero) return IntPtr.Zero;

            var info = new JOBOBJECT_EXTENDED_LIMIT_INFORMATION();
            info.BasicLimitInformation.LimitFlags = JobObjectLimitKillOnJobClose;

            var length = Marshal.SizeOf<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>();
            var buffer = Marshal.AllocHGlobal(length);
            try
            {
                Marshal.StructureToPtr(info, buffer, false);
                SetInformationJobObject(job, JobObjectExtendedLimitInformation, buffer, (uint)length);
            }
            finally
            {
                Marshal.FreeHGlobal(buffer);
            }

            return job;
        }
        catch
        {
            return IntPtr.Zero;
        }
    }

    public void Dispose()
    {
        Unload();
        _http.Dispose();
    }

    /// <summary>
    /// 清理上次异常退出遗留的 llama-server。
    ///
    /// 主进程被强杀（任务管理器结束任务、崩溃、开发时 taskkill）时，
    /// OnExit 不会执行，Unload 也就没机会跑，子进程会一直占着显存。
    /// 这里在启动时扫一遍：只杀本软件 engine / engine-cpu 目录下的进程，
    /// 不动用户自己跑的其它 llama.cpp 服务。
    /// </summary>
    public static int KillOrphanServers()
    {
        var killed = 0;

        try
        {
            var roots = new[]
            {
                Path.Combine(AppContext.BaseDirectory, "engine"),
                Path.Combine(AppContext.BaseDirectory, "engine-cpu"),
            };

            foreach (var proc in Process.GetProcessesByName("llama-server"))
            {
                try
                {
                    var exePath = proc.MainModule?.FileName;
                    if (string.IsNullOrWhiteSpace(exePath)) continue;

                    var mine = roots.Any(r =>
                        exePath.StartsWith(r, StringComparison.OrdinalIgnoreCase));
                    if (!mine) continue;

                    proc.Kill(entireProcessTree: true);
                    proc.WaitForExit(2000);
                    killed++;
                }
                catch
                {
                    // 进程可能在枚举过程中自己退了，或者没有权限读 MainModule
                }
                finally
                {
                    try { proc.Dispose(); } catch { }
                }
            }
        }
        catch
        {
            // 清理失败不影响主流程
        }

        return killed;
    }
}
