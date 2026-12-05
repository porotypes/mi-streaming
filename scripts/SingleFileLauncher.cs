// C# 5 / .NET Framework 4.x, compiled as x64 winexe. The only payload input is
// the signed/build-produced embedded resource; no download or external ZIP is used.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Forms;

[assembly: AssemblyTitle("Mi Streaming")]
[assembly: AssemblyProduct("Mi Streaming")]
[assembly: AssemblyDescription("Mi Streaming desktop launcher with bundled Windows tools and WebView2")]
[assembly: AssemblyVersion("0.1.0.0")]
[assembly: AssemblyFileVersion("0.1.0.0")]
[assembly: AssemblyInformationalVersion("0.1.0")]

namespace MiStreaming.SingleFile
{
    internal static class Program
    {
        private const string ResourceName = "MiStreaming.Payload.zip";
        private const string ReadyName = ".ready.json";
        private const long MaxExpandedBytes = 8L * 1024 * 1024 * 1024;
        private const int MaxManifestBytes = 16 * 1024 * 1024;
        private static string applicationRoot, packagesRoot, stateRoot, logPath;
        private static readonly JavaScriptSerializer Json = new JavaScriptSerializer
            { MaxJsonLength = MaxManifestBytes, RecursionLimit = 32 };

        public sealed class Manifest
        {
            public string package { get; set; }
            public List<FileRecord> files { get; set; }
        }
        public sealed class FileRecord
        {
            public string path { get; set; }
            public long size { get; set; }
            public string sha256 { get; set; }
        }
        public sealed class ReadyRecord
        {
            public int schema { get; set; }
            public string payload_sha256 { get; set; }
            public string manifest_sha256 { get; set; }
        }
        private sealed class Package : IDisposable
        {
            public Stream Stream;
            public ZipArchive Zip;
            public string Hash, ManifestHash;
            public long CompressedBytes, ExpandedBytes;
            public Dictionary<string, FileRecord> Files;
            public Dictionary<string, ZipArchiveEntry> Entries;
            public void Dispose() { if (Zip != null) Zip.Dispose(); if (Stream != null) Stream.Dispose(); }
        }

        [STAThread]
        private static int Main(string[] args)
        {
            bool prepareOnly = args.Length == 1 && args[0] == "--prepare-only";
            bool packageInfo = args.Length == 1 && args[0] == "--package-info";
            bool headless = prepareOnly || packageInfo;
            LaunchProgress progress = headless ? null : new LaunchProgress();
            try
            {
                if (!Environment.Is64BitOperatingSystem || !Environment.Is64BitProcess)
                    throw new InvalidOperationException("此版本需要 64 位 Windows，请使用 x64 启动程序。");
                applicationRoot = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "MiStreaming");
                packagesRoot = Path.Combine(applicationRoot, "packages");
                stateRoot = Path.Combine(applicationRoot, "state");
                logPath = Path.Combine(stateRoot, "launcher.log");
                Phase(progress, "embedded_verify", "正在校验 EXE 内嵌文件…");
                using (Package package = OpenPackage(progress))
                {
                    string cache = Path.Combine(packagesRoot, package.Hash);
                    if (packageInfo)
                    {
                        Console.WriteLine(Json.Serialize(new {
                            format = 1, payload_sha256 = package.Hash,
                            payload_bytes = package.CompressedBytes, expanded_bytes = package.ExpandedBytes,
                            file_count = package.Files.Count, cache_directory = cache,
                            state_directory = stateRoot, desktop = "mi-stream-desktop.exe",
                            webview2 = "tools/webview2/msedgewebview2.exe"
                        }));
                        return 0;
                    }
                    EnsureDirectory(applicationRoot, applicationRoot);
                    EnsureDirectory(packagesRoot, applicationRoot);
                    EnsureDirectory(stateRoot, applicationRoot);
                    bool reused = Prepare(package, cache, progress);
                    if (prepareOnly)
                    {
                        Console.WriteLine(Json.Serialize(new {
                            ok = true, payload_sha256 = package.Hash, cache_directory = cache,
                            state_directory = stateRoot, cache_reused = reused
                        }));
                        return 0;
                    }
                    if (progress != null) progress.BeforeDesktop();
                    Launch(cache, args);
                    if (progress != null) progress.Report("desktop_process_started");
                }
                return 0;
            }
            catch (OperationCanceledException)
            {
                if (progress != null) progress.Report("cancelled");
                Log("准备已取消。");
                if (headless) Console.Error.WriteLine("Mi Streaming: preparation cancelled");
                return 2;
            }
            catch (Exception error)
            {
                if (progress != null) progress.Report("failed");
                Log(error.ToString());
                string message = "Mi Streaming 无法启动。\r\n\r\n" + error.Message;
                if (!String.IsNullOrEmpty(logPath)) message += "\r\n\r\n诊断日志：" + logPath;
                if (headless) Console.Error.WriteLine(message);
                else MessageBox.Show(message, "Mi Streaming", MessageBoxButtons.OK, MessageBoxIcon.Error);
                return 1;
            }
        }

        private static Stream Resource()
        {
            Stream stream = Assembly.GetExecutingAssembly().GetManifestResourceStream(ResourceName);
            if (stream == null) throw new InvalidDataException("程序缺少内嵌安装文件，请重新获取完整 EXE。");
            return stream;
        }

        private static Package OpenPackage(LaunchProgress progress)
        {
            Package package = new Package();
            try
            {
                using (Stream stream = Resource())
                {
                    package.CompressedBytes = stream.Length;
                    package.Hash = Hash(stream, progress);
                }
                package.Stream = Resource();
                package.Zip = new ZipArchive(package.Stream, ZipArchiveMode.Read, true);
                if (package.Zip.Entries.Count > 100000) throw new InvalidDataException("安装文件条目过多。");
                package.Entries = new Dictionary<string, ZipArchiveEntry>(StringComparer.OrdinalIgnoreCase);
                Dictionary<string, bool> allNames = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase);
                foreach (ZipArchiveEntry entry in package.Zip.Entries)
                {
                    Pulse(progress);
                    bool directory = entry.FullName.EndsWith("/", StringComparison.Ordinal);
                    string name = NormalizeRelative(entry.FullName, directory);
                    if (allNames.ContainsKey(name)) throw new InvalidDataException("安装文件含重复路径：" + name);
                    allNames.Add(name, directory);
                    int unixType = (entry.ExternalAttributes >> 16) & 0xf000;
                    if ((entry.ExternalAttributes & (int)FileAttributes.ReparsePoint) != 0
                        || (unixType != 0 && unixType != 0x8000 && unixType != 0x4000)
                        || (unixType == 0x4000 && !directory))
                        throw new InvalidDataException("安装文件不允许链接或特殊文件：" + name);
                    ValidateDistributionPath(name, directory);
                    if (directory)
                    {
                        if (entry.Length != 0) throw new InvalidDataException("目录条目含有数据：" + name);
                    }
                    else
                    {
                        if (entry.Length < 0 || entry.Length > MaxExpandedBytes)
                            throw new InvalidDataException("安装文件大小异常：" + name);
                        package.ExpandedBytes = checked(package.ExpandedBytes + entry.Length);
                        if (package.ExpandedBytes > MaxExpandedBytes) throw new InvalidDataException("安装内容超过大小限制。");
                        package.Entries.Add(name, entry);
                    }
                }
                foreach (string name in allNames.Keys)
                {
                    Pulse(progress);
                    int slash = name.LastIndexOf('/');
                    while (slash >= 0)
                    {
                        bool isDirectory;
                        if (allNames.TryGetValue(name.Substring(0, slash), out isDirectory) && !isDirectory)
                            throw new InvalidDataException("安装文件的父路径不是目录：" + name);
                        slash = name.LastIndexOf('/', slash - 1);
                    }
                }
                ZipArchiveEntry manifestEntry;
                if (!package.Entries.TryGetValue("manifest.json", out manifestEntry)
                    || manifestEntry.Length > MaxManifestBytes)
                    throw new InvalidDataException("安装清单不存在或大小异常。");
                byte[] manifestBytes;
                using (Stream stream = manifestEntry.Open()) manifestBytes = ReadSmall(stream, MaxManifestBytes, progress);
                using (MemoryStream stream = new MemoryStream(manifestBytes, false)) package.ManifestHash = Hash(stream, progress);
                string manifestText = new UTF8Encoding(false, true).GetString(manifestBytes).TrimStart('\ufeff');
                Manifest manifest = Json.Deserialize<Manifest>(manifestText);
                if (manifest == null || manifest.package != "MiStreaming" || manifest.files == null
                    || manifest.files.Count == 0 || manifest.files.Count > 100000)
                    throw new InvalidDataException("安装清单格式不正确。");
                package.Files = new Dictionary<string, FileRecord>(StringComparer.OrdinalIgnoreCase);
                foreach (FileRecord file in manifest.files)
                {
                    Pulse(progress);
                    if (file == null) throw new InvalidDataException("安装清单含空条目。");
                    string name = NormalizeRelative(file.path, false);
                    ZipArchiveEntry entry;
                    if (name.Equals("manifest.json", StringComparison.OrdinalIgnoreCase)
                        || package.Files.ContainsKey(name) || !package.Entries.TryGetValue(name, out entry)
                        || file.size < 0 || file.size != entry.Length || !IsHash(file.sha256))
                        throw new InvalidDataException("安装清单与文件不一致：" + name);
                    file.path = name;
                    package.Files.Add(name, file);
                }
                if (package.Entries.Count != package.Files.Count + 1)
                    throw new InvalidDataException("安装文件含清单外的内容。");
                foreach (string required in new[] { "mi-stream-desktop.exe", "mi-stream-host.exe",
                    "tools/ffmpeg/bin/ffmpeg.exe", "tools/adb/adb.exe", "artifacts/mi-stream-tv-debug.apk",
                    "tools/webview2/msedgewebview2.exe" })
                    if (!package.Files.ContainsKey(required)) throw new InvalidDataException("安装文件缺少：" + required);
                return package;
            }
            catch { package.Dispose(); throw; }
        }

        private static bool Prepare(Package package, string cache, LaunchProgress progress)
        {
            Phase(progress, "mutex_wait", "正在等待其他启动程序完成准备…");
            string sid = WindowsIdentity.GetCurrent().User.Value;
            // The per-user cache is shared across interactive/RDP sessions.
            // A named mutex (unlike a file mapping) may use Global without elevation.
            using (Mutex mutex = new Mutex(false, @"Global\MiStreaming-Package-" + sid + "-" + package.Hash))
            {
                bool acquired = false;
                string staging = null;
                try
                {
                    while (!acquired)
                    {
                        try { acquired = mutex.WaitOne(100); }
                        catch (AbandonedMutexException) { acquired = true; }
                        if (!acquired) Pulse(progress);
                    }
                    RejectReparseChain(cache, applicationRoot);
                    if (Directory.Exists(cache))
                    {
                        Phase(progress, "cache_verify", "正在校验已缓存的应用文件…");
                        string invalid;
                        if (ValidateCache(package, cache, false, progress, out invalid)) return true;
                        Log("缓存未通过校验，重新准备：" + invalid);
                        // Keep the damaged generated version for inspection, rather than
                        // deleting files which may still be in use by another desktop.
                        CheckTree(cache, package, true, progress);
                        string preserved = cache + ".invalid-" + Guid.NewGuid().ToString("N");
                        Directory.Move(cache, preserved);
                    }
                    else if (File.Exists(cache)) throw new IOException("缓存路径被同名文件占用：" + cache);
                    Phase(progress, "extract", "正在解包应用文件…", 0);
                    staging = Path.Combine(packagesRoot, package.Hash + ".staging-" + Guid.NewGuid().ToString("N"));
                    EnsureDirectory(staging, applicationRoot);
                    long extracted = 0;
                    byte[] buffer = new byte[128 * 1024];
                    foreach (KeyValuePair<string, ZipArchiveEntry> item in package.Entries)
                    {
                        Pulse(progress);
                        string destination = Contained(staging, item.Key);
                        EnsureDirectory(Path.GetDirectoryName(destination), staging);
                        RejectReparseChain(destination, staging);
                        using (Stream input = item.Value.Open())
                        using (FileStream output = new FileStream(destination, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                        {
                            long copied = 0;
                            int count;
                            while ((count = input.Read(buffer, 0, buffer.Length)) != 0)
                            {
                                copied = checked(copied + count);
                                if (copied > item.Value.Length) throw new InvalidDataException("安装文件长度超出清单：" + item.Key);
                                output.Write(buffer, 0, count);
                                extracted += count;
                                Pulse(progress, (int)(extracted * 100 / Math.Max(1, package.ExpandedBytes)));
                            }
                            if (copied != item.Value.Length) throw new InvalidDataException("安装文件不完整：" + item.Key);
                        }
                    }
                    Phase(progress, "extracted_verify", "正在校验新解包的应用文件…");
                    string failure;
                    if (!ValidateCache(package, staging, true, progress, out failure))
                        throw new InvalidDataException("解包校验失败：" + failure);
                    if (progress != null) progress.BeginCommit();
                    ConfigureRuntimeAcl(Contained(staging, "tools/webview2"));
                    // Only a complete, hash-verified and ACL-configured tree is ready.
                    File.WriteAllText(Path.Combine(staging, ReadyName), Json.Serialize(new ReadyRecord {
                        schema = 1, payload_sha256 = package.Hash, manifest_sha256 = package.ManifestHash
                    }), new UTF8Encoding(false));
                    RejectReparseChain(cache, applicationRoot);
                    Directory.Move(staging, cache);
                    staging = null;
                    return false;
                }
                finally
                {
                    if (staging != null)
                    {
                        try { DeleteOwnStaging(staging, package.Hash); }
                        catch (Exception cleanup) { Log("未清理本次暂存目录：" + cleanup.Message); }
                    }
                    if (acquired) mutex.ReleaseMutex();
                }
            }
        }

        private static bool ValidateCache(Package package, string directory, bool full,
            LaunchProgress progress, out string failure)
        {
            failure = null;
            RejectReparseChain(directory, applicationRoot);
            CheckTree(directory, package, true, progress);
            if (!full)
            {
                string ready = Path.Combine(directory, ReadyName);
                if (!File.Exists(ready)) { failure = "缺少完成标记"; return false; }
                if (new FileInfo(ready).Length > 4096) { failure = "完成标记大小异常"; return false; }
                ReadyRecord record;
                try { record = Json.Deserialize<ReadyRecord>(File.ReadAllText(ready, Encoding.UTF8)); }
                catch (ArgumentException) { failure = "完成标记格式错误"; return false; }
                catch (InvalidOperationException) { failure = "完成标记格式错误"; return false; }
                if (record == null || record.schema != 1 || record.payload_sha256 != package.Hash
                    || record.manifest_sha256 != package.ManifestHash)
                { failure = "完成标记不匹配"; return false; }
            }
            string manifest = Path.Combine(directory, "manifest.json");
            if (!File.Exists(manifest) || new FileInfo(manifest).Length != package.Entries["manifest.json"].Length
                || HashFile(manifest, progress) != package.ManifestHash)
            { failure = "安装清单损坏"; return false; }
            foreach (FileRecord file in package.Files.Values)
            {
                Pulse(progress);
                string path = Contained(directory, file.path);
                RejectReparseChain(path, directory);
                if (!File.Exists(path) || new FileInfo(path).Length != file.size)
                { failure = "文件不存在或大小异常：" + file.path; return false; }
                // Browser .pak/.dat/.bin resources are just as important as its
                // executable. Reuse verifies every manifest hash, including
                // same-size resource corruption, before any process is launched.
                if (!HashFile(path, progress).Equals(file.sha256, StringComparison.OrdinalIgnoreCase))
                { failure = "文件校验不一致：" + file.path; return false; }
            }
            if (!full && !RuntimeAclPresent(Contained(directory, "tools/webview2")))
            {
                ConfigureRuntimeAcl(Contained(directory, "tools/webview2"));
            }
            return true;
        }

        private static void CheckTree(string root, Package package, bool allowReady, LaunchProgress progress)
        {
            Stack<string> directories = new Stack<string>();
            directories.Push(root);
            while (directories.Count != 0)
            {
                string directory = directories.Pop();
                RejectReparseChain(directory, root);
                foreach (string entry in Directory.GetFileSystemEntries(directory))
                {
                    Pulse(progress);
                    FileAttributes attrs = File.GetAttributes(entry);
                    if ((attrs & FileAttributes.ReparsePoint) != 0)
                        throw new IOException("缓存包含不安全的链接，请移走该版本缓存后重试：" + entry);
                    if ((attrs & FileAttributes.Directory) != 0) { directories.Push(entry); continue; }
                    string relative = entry.Substring(root.Length + 1).Replace('\\', '/');
                    if (!package.Files.ContainsKey(relative) && !relative.Equals("manifest.json", StringComparison.OrdinalIgnoreCase)
                        && !(allowReady && relative.Equals(ReadyName, StringComparison.OrdinalIgnoreCase)))
                        throw new InvalidDataException("缓存含清单外文件，已停止使用：" + relative);
                }
            }
        }

        private static void ConfigureRuntimeAcl(string runtime)
        {
            RejectReparseChain(runtime, applicationRoot);
            DirectoryInfo directory = new DirectoryInfo(runtime);
            DirectorySecurity acl = directory.GetAccessControl(AccessControlSections.Access);
            foreach (string sid in new[] { "S-1-15-2-1", "S-1-15-2-2" })
            {
                acl.AddAccessRule(new FileSystemAccessRule(new SecurityIdentifier(sid),
                    FileSystemRights.ReadAndExecute, InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit,
                    PropagationFlags.None, AccessControlType.Allow));
            }
            directory.SetAccessControl(acl);
            if (!RuntimeAclPresent(runtime)) throw new IOException("无法为内置 WebView2 配置只读执行权限。");
        }

        private static bool RuntimeAclPresent(string runtime)
        {
            AuthorizationRuleCollection rules = new DirectoryInfo(runtime).GetAccessControl(AccessControlSections.Access)
                .GetAccessRules(true, true, typeof(SecurityIdentifier));
            foreach (string sid in new[] { "S-1-15-2-1", "S-1-15-2-2" })
            {
                bool found = false;
                foreach (FileSystemAccessRule rule in rules)
                    if (rule.IdentityReference.Value == sid && rule.AccessControlType == AccessControlType.Allow
                        && (rule.FileSystemRights & FileSystemRights.ReadAndExecute) == FileSystemRights.ReadAndExecute
                        && (rule.InheritanceFlags & (InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit))
                            == (InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit)
                        && rule.PropagationFlags == PropagationFlags.None) found = true;
                if (!found) return false;
            }
            return true;
        }

        private static void Launch(string cache, string[] args)
        {
            EnsureDirectory(Path.Combine(stateRoot, "webview2"), applicationRoot);
            ProcessStartInfo start = new ProcessStartInfo(Contained(cache, "mi-stream-desktop.exe"));
            start.UseShellExecute = false;
            start.CreateNoWindow = true;
            start.WorkingDirectory = cache;
            StringBuilder commandLine = new StringBuilder();
            foreach (string arg in args)
            {
                if (commandLine.Length != 0) commandLine.Append(' ');
                commandLine.Append(QuoteArgument(arg));
            }
            start.Arguments = commandLine.ToString();
            start.EnvironmentVariables["MI_STREAM_STATE_DIR"] = stateRoot;
            start.EnvironmentVariables["WEBVIEW2_BROWSER_EXECUTABLE_FOLDER"] = Contained(cache, "tools/webview2");
            start.EnvironmentVariables["WEBVIEW2_USER_DATA_FOLDER"] = Path.Combine(stateRoot, "webview2");
            using (Process desktop = Process.Start(start))
                if (desktop == null) throw new IOException("无法启动桌面客户端。");
        }

        // Windows CommandLineToArgvW / CRT quoting. No shell ever sees this text.
        internal static string QuoteArgument(string value)
        {
            StringBuilder result = new StringBuilder("\"");
            int slashes = 0;
            foreach (char c in value)
            {
                if (c == '\\') { slashes++; continue; }
                if (c == '"') { result.Append('\\', slashes * 2 + 1); result.Append('"'); }
                else { result.Append('\\', slashes); result.Append(c); }
                slashes = 0;
            }
            result.Append('\\', slashes * 2);
            result.Append('"');
            return result.ToString();
        }

        private static string NormalizeRelative(string value, bool directory)
        {
            if (String.IsNullOrEmpty(value) || value.IndexOf('\\') >= 0 || value[0] == '/' || Path.IsPathRooted(value))
                throw new InvalidDataException("安装文件路径不是安全相对路径。");
            if (directory) value = value.Substring(0, value.Length - 1);
            string[] parts = value.Split('/');
            foreach (string part in parts)
            {
                if (part.Length == 0 || part == "." || part == ".." || part.EndsWith(".", StringComparison.Ordinal)
                    || part.EndsWith(" ", StringComparison.Ordinal) || part.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
                    throw new InvalidDataException("安装文件路径包含非法片段：" + value);
                string stem = part.Split('.')[0].ToUpperInvariant();
                if (stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL"
                    || stem == "CONIN$" || stem == "CONOUT$"
                    || ((stem.StartsWith("COM", StringComparison.Ordinal) || stem.StartsWith("LPT", StringComparison.Ordinal))
                        && stem.Length == 4 && "123456789¹²³".IndexOf(stem[3]) >= 0))
                    throw new InvalidDataException("安装文件使用 Windows 保留名称：" + value);
                if (part.Equals(".mi-streaming", StringComparison.OrdinalIgnoreCase)
                    || part.Equals(".git", StringComparison.OrdinalIgnoreCase)
                    || part.Equals(".codex", StringComparison.OrdinalIgnoreCase)
                    || part.Equals(".gradle", StringComparison.OrdinalIgnoreCase)
                    || part.Equals("node_modules", StringComparison.OrdinalIgnoreCase)
                    || part.Equals("target", StringComparison.OrdinalIgnoreCase)
                    || part.StartsWith(".env", StringComparison.OrdinalIgnoreCase)
                    || part.Equals("desktop.json", StringComparison.OrdinalIgnoreCase)
                    || part.Equals("token", StringComparison.OrdinalIgnoreCase)
                    || part.Equals("panel-url", StringComparison.OrdinalIgnoreCase)
                    || part.EndsWith(".log", StringComparison.OrdinalIgnoreCase))
                    throw new InvalidDataException("安装文件不允许包含用户或开发状态：" + value);
            }
            return value;
        }

        private static void ValidateDistributionPath(string value, bool directory)
        {
            string lower = value.ToLowerInvariant();
            if (lower.IndexOf('/') < 0)
            {
                if (directory && (lower == "tools" || lower == "docs" || lower == "artifacts")) return;
                if (!directory && new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
                    "mi-stream-desktop.exe", "mi-stream-host.exe", "manifest.json", "LICENSE", "README.md",
                    "THIRD_PARTY.md", "START-HERE.txt", "start.cmd" }.Contains(value)) return;
            }
            if (lower.StartsWith("docs/", StringComparison.Ordinal)
                && (directory || lower.EndsWith(".md", StringComparison.Ordinal))) return;
            if (lower == "artifacts/mi-stream-tv-debug.apk" && !directory) return;
            foreach (string prefix in new[] { "tools/adb", "tools/ffmpeg", "tools/webview2", "tools/rust-licenses", "tools/ui-licenses" })
                if ((directory && lower == prefix) || lower.StartsWith(prefix + "/", StringComparison.Ordinal)) return;
            throw new InvalidDataException("安装文件不在发布内容白名单：" + value);
        }

        private static string Contained(string root, string relative)
        {
            string path = Path.GetFullPath(Path.Combine(root, relative.Replace('/', Path.DirectorySeparatorChar)));
            if (!path.StartsWith(Path.GetFullPath(root).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar,
                StringComparison.OrdinalIgnoreCase)) throw new IOException("拒绝访问缓存目录以外的路径。");
            return path;
        }

        private static void RejectReparseChain(string path, string root)
        {
            string full = Path.GetFullPath(path).TrimEnd(Path.DirectorySeparatorChar);
            string boundary = Path.GetFullPath(root).TrimEnd(Path.DirectorySeparatorChar);
            if (!full.Equals(boundary, StringComparison.OrdinalIgnoreCase)
                && !full.StartsWith(boundary + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
                throw new IOException("路径不在指定应用目录内。");
            while (true)
            {
                try
                {
                    if ((File.GetAttributes(full) & FileAttributes.ReparsePoint) != 0)
                        throw new IOException("应用目录包含不安全的链接：" + full);
                }
                catch (FileNotFoundException) { }
                catch (DirectoryNotFoundException) { }
                if (full.Equals(boundary, StringComparison.OrdinalIgnoreCase)) break;
                full = Path.GetDirectoryName(full);
            }
        }

        private static void EnsureDirectory(string path, string root)
        {
            RejectReparseChain(path, root);
            Directory.CreateDirectory(path);
            RejectReparseChain(path, root);
        }

        private static void DeleteOwnStaging(string staging, string hash)
        {
            string expectedParent = Path.GetFullPath(packagesRoot).TrimEnd(Path.DirectorySeparatorChar);
            string full = Path.GetFullPath(staging);
            if (!String.Equals(Path.GetDirectoryName(full), expectedParent, StringComparison.OrdinalIgnoreCase)
                || !Path.GetFileName(full).StartsWith(hash + ".staging-", StringComparison.Ordinal))
                throw new IOException("拒绝清理非本次暂存目录。");
            RejectReparseChain(full, applicationRoot);
            if (Directory.Exists(full)) DeletePlainTree(full);
        }

        private static void DeletePlainTree(string directory)
        {
            foreach (string path in Directory.GetFileSystemEntries(directory))
            {
                FileAttributes attrs = File.GetAttributes(path);
                if ((attrs & FileAttributes.ReparsePoint) != 0) throw new IOException("暂存目录出现链接，停止清理。");
                if ((attrs & FileAttributes.Directory) != 0) DeletePlainTree(path);
                else File.Delete(path);
            }
            Directory.Delete(directory);
        }

        private static bool IsHash(string value)
        {
            if (value == null || value.Length != 64) return false;
            foreach (char c in value) if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'))) return false;
            return true;
        }

        private static string HashFile(string path, LaunchProgress progress)
        {
            using (FileStream stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read))
                return Hash(stream, progress);
        }

        internal static byte[] ComputeDigest(HashAlgorithm algorithm, Stream stream, byte[] buffer, Action pulse)
        {
            int count;
            while ((count = stream.Read(buffer, 0, buffer.Length)) != 0)
            {
                algorithm.TransformBlock(buffer, 0, count, buffer, 0);
                pulse();
            }
            algorithm.TransformFinalBlock(buffer, 0, 0);
            pulse();
            return algorithm.Hash;
        }

        private static string Hash(Stream stream, LaunchProgress progress)
        {
            using (SHA256 algorithm = new SHA256Cng())
            {
                // Same digest and same bytes as the existing headless path.
                // Chunking allows the UI thread to handle Cancel during large file reads.
                byte[] digest = progress == null ? algorithm.ComputeHash(stream)
                    : ComputeDigest(algorithm, stream, progress.HashBuffer, progress.HashPulse);
                return BitConverter.ToString(digest).Replace("-", "").ToLowerInvariant();
            }
        }

        private static byte[] ReadSmall(Stream stream, int maximum, LaunchProgress progress)
        {
            using (MemoryStream output = new MemoryStream())
            {
                byte[] buffer = new byte[8192];
                int count;
                while ((count = stream.Read(buffer, 0, buffer.Length)) != 0)
                {
                    if (output.Length + count > maximum) throw new InvalidDataException("安装清单过大。");
                    output.Write(buffer, 0, count);
                    Pulse(progress);
                }
                return output.ToArray();
            }
        }

        private static void Phase(LaunchProgress progress, string key, string text, int percent = -1)
        {
            if (progress != null) progress.Phase(key, text, percent);
        }

        private static void Pulse(LaunchProgress progress, int percent = -1)
        {
            if (progress != null) progress.Pulse(percent);
        }

        internal sealed class ProgressGate
        {
            private long nextMs = 500;
            public bool Due(long elapsedMs, bool phaseChanged)
            {
                if (elapsedMs < 500 || (!phaseChanged && elapsedMs < nextMs)) return false;
                nextMs = elapsedMs + 50;
                return true;
            }
        }

        private sealed class LaunchProgress
        {
            private readonly Stopwatch clock = Stopwatch.StartNew();
            private readonly ProgressGate gate = new ProgressGate();
            private readonly StringBuilder timings = new StringBuilder();
            private PreparationWindow window;
            private string phase, text;
            private long phaseStart;
            private int percent = -1;
            private bool committing, shown;
            public readonly byte[] HashBuffer = new byte[128 * 1024];
            public readonly Action HashPulse;

            public LaunchProgress() { HashPulse = delegate { Pulse(-1); }; }

            public void Phase(string key, string label, int initialPercent)
            {
                Track(key);
                text = label;
                percent = initialPercent;
                // If a dialog already exists, show the new phase immediately;
                // never create a dialog just because a phase boundary was reached.
                if (window != null) Update(true);
            }

            public void Pulse(int latestPercent)
            {
                if (latestPercent >= 0) percent = latestPercent;
                Update(false);
            }

            public void BeginCommit()
            {
                // Honor already pending clicks, then disable cancellation while
                // permissions, the marker, and the final rename are committed.
                Phase("finalize", "正在完成应用准备…", -1);
                committing = true;
                if (window != null) window.CanCancel = false;
            }

            public void BeforeDesktop()
            {
                if (window != null && !committing)
                    window.UpdateProgress(text, percent);
                CloseWindow();
                Track("desktop_process_start");
            }

            public void Report(string outcome)
            {
                Track(null);
                CloseWindow();
                Log("startup " + outcome + " total_ms=" + clock.ElapsedMilliseconds.ToString(CultureInfo.InvariantCulture)
                    + " dialog=" + (shown ? "shown" : "not_shown") + timings);
            }

            private void Update(bool phaseChanged)
            {
                if (!gate.Due(clock.ElapsedMilliseconds, phaseChanged)) return;
                if (window == null)
                {
                    Application.EnableVisualStyles();
                    window = new PreparationWindow();
                    shown = true;
                }
                window.UpdateProgress(text, percent);
            }

            private void Track(string next)
            {
                long now = clock.ElapsedMilliseconds;
                if (phase != null)
                    timings.Append(' ').Append(phase).Append("_ms=")
                        .Append((now - phaseStart).ToString(CultureInfo.InvariantCulture));
                phaseStart = now;
                phase = next;
            }

            private void CloseWindow()
            {
                if (window == null) return;
                window.Dispose();
                window = null;
            }
        }

        private static void Log(string message)
        {
            try
            {
                if (String.IsNullOrEmpty(applicationRoot))
                    applicationRoot = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "MiStreaming");
                if (String.IsNullOrEmpty(stateRoot)) stateRoot = Path.Combine(applicationRoot, "state");
                if (String.IsNullOrEmpty(logPath)) logPath = Path.Combine(stateRoot, "launcher.log");
                EnsureDirectory(stateRoot, applicationRoot);
                RejectReparseChain(logPath, applicationRoot);
                File.AppendAllText(logPath, DateTimeOffset.Now.ToString("o", CultureInfo.InvariantCulture) + " " + message + Environment.NewLine,
                    new UTF8Encoding(false));
            }
            catch { /* Never follow an unsafe path just to report an earlier failure. */ }
        }

        private sealed class PreparationWindow : Form
        {
            private readonly Label message = new Label();
            private readonly ProgressBar bar = new ProgressBar();
            private readonly Button cancel;
            private bool cancelled;
            public bool CanCancel { set { cancel.Enabled = value; } }
            public PreparationWindow()
            {
                Text = "Mi Streaming";
                ClientSize = new Size(420, 125);
                FormBorderStyle = FormBorderStyle.FixedDialog;
                StartPosition = FormStartPosition.CenterScreen;
                MaximizeBox = false; MinimizeBox = false;
                Font = SystemFonts.MessageBoxFont;
                message.SetBounds(22, 20, 376, 25);
                bar.SetBounds(22, 58, 376, 16);
                cancel = new Button { Text = "取消", DialogResult = DialogResult.None };
                cancel.SetBounds(316, 86, 82, 26);
                cancel.Click += delegate { cancelled = true; };
                FormClosing += delegate(object sender, FormClosingEventArgs e) {
                    if (e.CloseReason != CloseReason.UserClosing) return;
                    if (cancel.Enabled) cancelled = true;
                    e.Cancel = true;
                };
                Controls.Add(message); Controls.Add(bar); Controls.Add(cancel);
            }
            public void UpdateProgress(string text, int percent)
            {
                if (cancelled) throw new OperationCanceledException();
                if (message.Text != text) message.Text = text;
                ProgressBarStyle style = percent < 0 ? ProgressBarStyle.Marquee : ProgressBarStyle.Continuous;
                if (bar.Style != style) bar.Style = style;
                if (percent >= 0) bar.Value = Math.Min(100, percent);
                if (!Visible) Show();
                Application.DoEvents();
                if (cancelled) throw new OperationCanceledException();
            }
        }
    }
}
