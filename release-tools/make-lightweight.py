"""Create a dependency-light Windows distribution from a verified v0.1.0 build."""
import argparse
import hashlib
import io
import json
import pathlib
import re
import zipfile

SRC = "3ade1cfce579ad509a1b8b50c4853bdf6ed3b55d"
TRACKED_PROFILE = "porotypes/mi-streaming@"+SRC
PORTABLE = "MiStreaming"
KEEP_DIRECT = {"mi-stream-host.exe","mi-stream-desktop.exe","LICENSE","README.md","THIRD_PARTY.md",
               "artifacts/mi-stream-tv-debug.apk"}
KEEP_PREFIX = ("docs/","tools/rust-licenses/","tools/ui-licenses/")
REQUIRED = KEEP_DIRECT | {"tools/rust-licenses/manifest.json","tools/ui-licenses/manifest.json"}
START = r"""@echo off
setlocal
cd /d "%~dp0"
if not exist "tools\ffmpeg\bin\ffmpeg.exe" goto needs_deps
if not exist "tools\ffmpeg\bin\ffprobe.exe" goto needs_deps
start "" "%~dp0mi-stream-desktop.exe" %*
exit /b 0
:needs_deps
echo Mi Streaming requires ffmpeg.exe and ffprobe.exe in tools\ffmpeg\bin.
echo See START-HERE.txt for the official downloads and folder layout.
start "" "%~dp0START-HERE.txt"
exit /b 2
"""
GUIDE = """Mi Streaming v0.1.0 | Windows 10/11 x64 便携版

1. 先将 ZIP 整包解压。PC 应用、电视调试 APK 及项目授权说明已经放在包里。
2. 从原发布方获取 FFmpeg 9.0.2 Essentials（Windows 64 位），将包含 bin、LICENSE 的整个目录放到
   MiStreaming/tools/ffmpeg。完成后应能找到 tools/ffmpeg/bin/ffmpeg.exe 和 ffprobe.exe。
   页面：https://www.gyan.dev/ffmpeg/builds/
   精确 ZIP：https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.0.2-essentials_build.zip
   ZIP SHA-256：60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba
3. 如果电脑没有 Microsoft Edge WebView2 Evergreen Runtime，从 Microsoft 官方安装 x64 版。
   https://developer.microsoft.com/microsoft-edge/webview2/
4. 双击 start.cmd 打开电脑端。根据电视的安装方式选择一条路线：

  · 手动安装 / 配对：不需要 ADB。用 U 盘等电视支持的方式安装
    artifacts/mi-stream-tv-debug.apk，打开电视端，填写电脑的局域网地址、串流端口和配对口令。
    如果电视已装好接收端，可跳过安装。电视与电脑需在同一局域网。
  · 电脑端自动安装 / 启动：需要 Android SDK Platform-Tools 和电视网络 ADB 调试。
    从 https://developer.android.com/tools/releases/platform-tools/ 下载官方 Windows 包。
    将解出的 platform-tools 整个目录放到 MiStreaming/tools/adb，应有 adb.exe 和两个
    AdbWin*.dll。已安装 Android SDK 也可使用其中的 platform-tools。填写电视的局域网
    IP，并按电视提示授权电脑。如果自动操作报告缺少 ADB，按这里安装，或改用手动路线。

电视 APK 使用 Android 调试签名，不能保证覆盖不同签名的旧包，不要为升级而自动卸载旧包。

这份下载不分发 FFmpeg、Google Platform-Tools 或 WebView2 二进制。
原项目资料可能描述内置依赖的开发包；请以本页的发行版布局为准。
请使用 Release 的 SHA256SUMS.txt 核对下载文件。仓库的 scripts/verify-package.py
适用于内置依赖的构建 ZIP，不用于这份外置依赖的便携版。
构建来源：SOURCE_COMMIT。项目 Windows 可执行文件未附带发行者签名；请核对 Release 的 SHA-256。
"""
def sha(data):
    return hashlib.sha256(data).hexdigest()
def checked(path):
    parts=path.split("/")
    if any(not s or s in (".","..") or re.search(r'[:\\\x00-\x1f]',s) or s.endswith((" ",".")) for s in parts):
        raise ValueError("unsafe path: "+repr(path))
    return path
def portable(zip_path, out):
    records={}
    base = PORTABLE+"/"
    with zipfile.ZipFile(zip_path) as old:
        seen=set()
        for obj in old.infolist():
            p=checked(obj.filename.replace("\\","/").rstrip("/"))
            if p.casefold() in seen:
                raise ValueError("duplicate path "+p)
            seen.add(p.casefold())
            if p==PORTABLE and obj.filename.endswith(('/', '\\')): continue
            if not p.startswith(base): raise ValueError("unexpected bundle root "+p)
            p=p[len(base):]
            if obj.filename.endswith(('/', '\\')): continue
            if p=="manifest.json":
                manifest_obj = obj
            if p in KEEP_DIRECT or p.startswith(KEEP_PREFIX):
                if obj.file_size > 32*1024*1024: raise ValueError("file larger than expected: "+p)
                records[p]=old.read(obj)
        src_manifest=json.loads(old.read(manifest_obj).decode("utf-8-sig"))
    if REQUIRED-records.keys(): raise ValueError("missing required files "+str(REQUIRED-records.keys()))
    original={e["path"]:e for e in src_manifest["files"]}
    for p,b in records.items():
        if len(b)!=original[p]["size"] or sha(b)!=original[p]["sha256"].lower(): raise ValueError("bad build hash: "+p)
    records["START-HERE.txt"]=GUIDE.replace("SOURCE_COMMIT",TRACKED_PROFILE).encode("utf-8-sig")
    records["start.cmd"]=START.replace("\n","\r\n").encode("ascii")
    entries=[{"path":p,"size":len(b),"sha256":sha(b)} for p,b in sorted(records.items())]
    records["manifest.json"]=json.dumps({"package":PORTABLE,"edition":"external-dependencies","source":SRC,"files":entries},indent=2).encode()
    with zipfile.ZipFile(out,"x",compression=zipfile.ZIP_DEFLATED) as z:
        for p,b in sorted(records.items()): z.writestr(base+p,b)
    with zipfile.ZipFile(out) as z:
        assert z.testzip() is None
        assert set(z.namelist())=={base+p for p in records}
        assert all(sha(z.read(base+p))==sha(b) for p,b in records.items())
    return len(records)
if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("source",type=pathlib.Path)
    parser.add_argument("output",type=pathlib.Path)
    a=parser.parse_args()
    print("Verified dependency-light package:",portable(a.source,a.output),"files")
