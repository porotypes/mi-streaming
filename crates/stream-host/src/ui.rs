//! Loopback-only desktop control panel. ADB actions never accept arbitrary commands.
use crate::{config::Cli, random_u64, session_slot::SessionSlot};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};
include!(concat!(env!("OUT_DIR"), "/ui_assets.rs"));

#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    tv_ip: String,
    #[serde(default = "default_adb_port")]
    adb_port: u16,
    pc_ip: String,
    port: u16,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    audio: bool,
    #[serde(default = "default_stats_visible", rename = "statsVisible")]
    stats_visible: bool,
    #[serde(default = "default_stats_corner", rename = "statsCorner")]
    stats_corner: String,
}
fn default_stats_corner() -> String {
    "top-left".into()
}
fn default_stats_visible() -> bool {
    true
}
fn default_adb_port() -> u16 {
    5555
}
impl Settings {
    fn validate(&self, port: u16) -> Result<()> {
        anyhow::ensure!(self.adb_port != 0, "电视 ADB 连接端口必须为 1–65535");
        for address in [&self.tv_ip, &self.pc_ip] {
            let ip: Ipv4Addr = address.parse().context("请输入有效的 IPv4 地址")?;
            anyhow::ensure!(
                !ip.is_unspecified()
                    && !ip.is_multicast()
                    && !ip.is_broadcast()
                    && !ip.is_loopback(),
                "请输入有效的局域网 IPv4 地址"
            );
        }
        anyhow::ensure!(
            self.port == port,
            "控制端口与 PC 服务不一致；请用 --port 参数重启 PC 客户端"
        );
        anyhow::ensure!(
            [(2560, 1440), (1920, 1080)].contains(&(self.width, self.height)) && self.fps == 60,
            "请选择 1440p60 或 1080p60"
        );
        anyhow::ensure!(
            [20, 30, 40, 50].contains(&self.bitrate_mbps),
            "请选择 20、30、40 或 50 Mbps"
        );
        anyhow::ensure!(
            ["top-left", "top-right", "bottom-left", "bottom-right"]
                .contains(&self.stats_corner.as_str()),
            "请选择有效的推流信息显示位置"
        );
        Ok(())
    }
}
#[derive(Clone, Serialize)]
struct Device {
    state: String,
    model: String,
    api: String,
}
struct State {
    settings: Settings,
    device: Option<Device>,
    busy: bool,
    activity: String,
    error: Option<String>,
}
struct Panel {
    state: Mutex<State>,
    token: Arc<String>,
    api_token: String,
    state_dir: PathBuf,
    adb: PathBuf,
    apk: PathBuf,
    streaming: Arc<SessionSlot>,
    shutdown: Arc<AtomicBool>,
    port: u16,
    control_port: u16,
    capture_source: crate::display::CaptureSource,
}

pub fn spawn(
    cli: &Cli,
    token: Arc<String>,
    streaming: Arc<SessionSlot>,
    shutdown: Arc<AtomicBool>,
) -> Result<thread::JoinHandle<()>> {
    let state_dir = crate::state_dir::current()?;
    let server = Arc::new(
        Server::http((Ipv4Addr::LOCALHOST, cli.ui_port))
            .map_err(|e| anyhow::anyhow!("本地控制台端口 {} 被占用: {e}", cli.ui_port))?,
    );
    let mut settings: Settings = fs::read(state_dir.join("desktop.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| Settings {
            tv_ip: String::new(),
            adb_port: default_adb_port(),
            pc_ip: String::new(),
            port: cli.port,
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_mbps: 30,
            audio: true,
            stats_visible: true,
            stats_corner: default_stats_corner(),
        });
    settings.port = cli.port;
    if settings.validate(cli.port).is_err() {
        settings.tv_ip = String::new();
        settings.adb_port = default_adb_port();
        settings.pc_ip.clear();
        settings.width = 2560;
        settings.height = 1440;
        settings.fps = 60;
        settings.bitrate_mbps = 30;
        settings.stats_corner = default_stats_corner();
    }
    let api_token = format!("{:016x}{:016x}", random_u64()?, random_u64()?);
    let url = format!("http://127.0.0.1:{}/#token={api_token}", cli.ui_port);
    fs::create_dir_all(&state_dir)?;
    let panel_url = state_dir.join("panel-url");
    fs::write(&panel_url, &url)?;
    if let Some(ready) = std::env::var_os("MI_STREAM_READY_FILE") {
        fs::write(ready, &url).context("写入桌面窗口连接信息")?;
    }
    let panel = Arc::new(Panel {
        state: Mutex::new(State {
            settings,
            device: None,
            busy: false,
            activity: "等待连接电视".into(),
            error: None,
        }),
        token,
        api_token,
        state_dir,
        adb: adb_path(),
        apk: PathBuf::from("artifacts/mi-stream-tv-debug.apk"),
        streaming,
        shutdown: shutdown.clone(),
        port: cli.ui_port,
        control_port: cli.port,
        capture_source: cli.into(),
    });
    println!(
        "PC 控制台: http://127.0.0.1:{} (授权链接保存在 {})",
        cli.ui_port,
        panel_url.display()
    );
    if !cli.no_browser {
        let mut c = Command::new("explorer.exe");
        c.arg(&url);
        hide(&mut c);
        let _ = c.spawn();
    }
    let count = Arc::new(AtomicUsize::new(0));
    Ok(thread::spawn(move || {
        while !shutdown.load(Ordering::Relaxed) {
            if let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(100)) {
                if count.load(Ordering::Relaxed) >= 16 {
                    let _ = request.respond(Response::empty(503));
                    continue;
                }
                count.fetch_add(1, Ordering::Relaxed);
                let p = panel.clone();
                let count = count.clone();
                thread::spawn(move || {
                    let _guard = crate::CountGuard(count);
                    p.handle(request);
                });
            }
        }
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PcAddressRequest {
    tv_ip: String,
}

fn lan_unicast(ip: Ipv4Addr) -> bool {
    // Allow routed and link-local IPv4, but not current-network, loopback, or multicast/reserved.
    let first = ip.octets()[0];
    first != 0 && !ip.is_loopback() && first < 224
}

fn source_for_tv(tv: Ipv4Addr) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // UDP connect selects a local source. No application packet is sent, no DNS
    // is used, and a result does not mean the TV can connect back to this PC.
    socket.connect((tv, 5555)).ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(address) => Some(*address.ip()),
        SocketAddr::V6(_) => None,
    }
}

fn suggest_pc_address(
    value: Value,
    lookup: impl FnOnce(Ipv4Addr) -> Option<Ipv4Addr>,
) -> Result<Ipv4Addr> {
    let request: PcAddressRequest = serde_json::from_value(value).context("缺少电视 IPv4 地址")?;
    let tv = request
        .tv_ip
        .trim()
        .parse::<Ipv4Addr>()
        .ok()
        .filter(|ip| lan_unicast(*ip))
        .context("请填写电视的单播 IPv4 地址（例如 192.168.31.184）")?;
    lookup(tv)
        .filter(|ip| lan_unicast(*ip) && *ip != tv)
        .context("电脑没有找到可用于这个电视地址的 IPv4。请检查网络，或手动填写电脑地址。")
}

fn adb_path() -> PathBuf {
    let mut candidates = vec![PathBuf::from("tools/adb/adb.exe")];
    for name in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(p) = std::env::var_os(name) {
            candidates.push(PathBuf::from(p).join("platform-tools/adb.exe"));
        }
    }
    if let Some(p) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(p).join("Android/Sdk/platform-tools/adb.exe"));
    }
    candidates
        .into_iter()
        .find(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("tools/adb/adb.exe"))
}
fn hide(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    #[cfg(not(windows))]
    let _ = c;
}

impl Panel {
    fn status(&self) -> Value {
        let capture_display = self.capture_source.describe();
        let s = self.state.lock().unwrap();
        let encoder = crate::encoder::status();
        let encoder_id = encoder.selected.map(|e| e.as_str());
        json!({"version":env!("CARGO_PKG_VERSION"),"settings":s.settings,"adb_available":self.adb.exists(),"apk_available":self.apk.exists(),"busy":s.busy,"activity":s.activity,"device":s.device,"error":s.error,"streaming":self.streaming.is_active(),"encoder":encoder.selected.map(|e| e.label()),"encoder_error":encoder.error,"encoder_id":encoder_id,"capture_display":capture_display})
    }
    fn handle(&self, mut request: Request) {
        let path = request.url().split('?').next().unwrap_or("/").to_owned();
        let expected_host = format!("127.0.0.1:{}", self.port);
        let host = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("Host"))
            .map(|h| h.value.as_str());
        if host != Some(&expected_host) {
            respond_json(request, 403, json!({"error":"Invalid Host"}));
            return;
        }
        if path.starts_with("/api/") {
            let supplied = request
                .headers()
                .iter()
                .find(|h| h.field.equiv("X-Mi-Token"))
                .map(|h| h.value.as_str())
                .unwrap_or("");
            if !crate::config::token_matches(&self.api_token, supplied) {
                respond_json(
                    request,
                    401,
                    json!({"error":"控制台会话已失效，请重新打开 PC 客户端的授权链接"}),
                );
                return;
            }
            let origin = request
                .headers()
                .iter()
                .find(|h| h.field.equiv("Origin"))
                .map(|h| h.value.as_str());
            if origin.is_some_and(|o| o != format!("http://{expected_host}")) {
                respond_json(request, 403, json!({"error":"Invalid Origin"}));
                return;
            }
            if request.method() == &Method::Get && path == "/api/status" {
                respond_json(request, 200, self.status());
                return;
            }
            if request.method() != &Method::Post {
                respond_json(request, 405, json!({"error":"Method not allowed"}));
                return;
            }
            if path == "/api/shutdown" {
                self.shutdown.store(true, Ordering::Release);
                respond_json(request, 200, json!({"ok":true}));
                return;
            }
            if ![
                "/api/pc-address",
                "/api/settings",
                "/api/connect",
                "/api/install",
                "/api/start",
                "/api/stop",
            ]
            .contains(&path.as_str())
            {
                respond_json(request, 404, json!({"error":"Not found"}));
                return;
            }
            let mut body = String::new();
            if request
                .as_reader()
                .take(16385)
                .read_to_string(&mut body)
                .is_err()
                || body.len() > 16384
            {
                respond_json(request, 400, json!({"error":"请求内容无效或过长"}));
                return;
            }
            let value = match serde_json::from_str::<Value>(&body) {
                Ok(v) => v,
                Err(_) => {
                    respond_json(request, 400, json!({"error":"Invalid JSON"}));
                    return;
                }
            };
            if path == "/api/pc-address" {
                match suggest_pc_address(value, source_for_tv) {
                    Ok(ip) => respond_json(request, 200, json!({"pc_ip": ip.to_string()})),
                    Err(e) => respond_json(request, 400, json!({"error": e.to_string()})),
                }
                return;
            }
            {
                let mut state = self.state.lock().unwrap();
                if state.busy {
                    drop(state);
                    respond_json(request, 409, json!({"error":"正在操作电视，请稍候"}));
                    return;
                }
                state.busy = true;
                state.error = None;
                state.activity = match path.as_str() {
                    "/api/install" => "正在安装电视接收端…",
                    "/api/start" => "正在配置并启动电视串流…",
                    "/api/stop" => "正在停止电视串流…",
                    "/api/connect" => "正在连接电视 ADB…",
                    _ => "正在保存设置…",
                }
                .into();
            }
            let result = self.action(&path, value);
            {
                let mut state = self.state.lock().unwrap();
                state.busy = false;
                if let Err(e) = &result {
                    state.error = Some(format!("{e:#}"));
                    state.activity = "操作未完成".into();
                }
            }
            match result {
                Ok(()) => respond_json(request, 200, self.status()),
                Err(e) => respond_json(request, 400, json!({"error":format!("{e:#}")})),
            }
        } else {
            if request.method() != &Method::Get {
                let _ = request.respond(Response::empty(405));
                return;
            }
            let name = if path == "/" {
                "index.html"
            } else {
                path.trim_start_matches('/')
            };
            if let Some((_, data)) = UI_ASSETS.iter().find(|(n, _)| *n == name) {
                let mime = if name.ends_with(".html") {
                    "text/html; charset=utf-8"
                } else if name.ends_with(".js") {
                    "text/javascript; charset=utf-8"
                } else if name.ends_with(".css") {
                    "text/css; charset=utf-8"
                } else if name.ends_with(".svg") {
                    "image/svg+xml"
                } else {
                    "application/octet-stream"
                };
                let response = Response::from_data(*data)
                    .with_header(header("Content-Type", mime))
                    .with_header(header("Cache-Control", "no-store"))
                    .with_header(header("X-Content-Type-Options", "nosniff"))
                    .with_header(header("Referrer-Policy", "no-referrer"));
                let _ = request.respond(response);
            } else {
                let _=request.respond(Response::from_string("PC UI not built. Run npm ci && npm run build in desktop-ui, then rebuild the Rust host.").with_status_code(404));
            }
        }
    }
    fn action(&self, path: &str, value: Value) -> Result<()> {
        if path == "/api/settings" {
            let settings: Settings = serde_json::from_value(value).context("设置格式无效")?;
            settings.validate(self.control_port)?;
            anyhow::ensure!(!self.streaming.is_active(), "请先停止串流再修改设置");
            fs::write(
                self.state_dir.join("desktop.json"),
                serde_json::to_vec_pretty(&settings)?,
            )?;
            let mut state = self.state.lock().unwrap();
            if serial(&state.settings) != serial(&settings) {
                state.device = None;
            }
            state.settings = settings;
            state.activity = "设置已保存".into();
            return Ok(());
        }
        // Stopping is a local host operation, regardless of whether the
        // session started on the TV or via desktop provisioning.
        if path == "/api/stop" {
            let requested = self.streaming.request_stop();
            self.state.lock().unwrap().activity = if requested {
                "已请求停止电脑端串流"
            } else {
                "当前没有串流会话"
            }
            .into();
            return Ok(());
        }
        let settings = self.state.lock().unwrap().settings.clone();
        settings.validate(self.control_port)?;
        if path == "/api/connect" {
            self.connect(&settings)?;
            self.state.lock().unwrap().activity = "电视 ADB 已连接，可安装或开始串流".into();
            return Ok(());
        }

        // Neither desktop-driven action should connect to ADB, install, or
        // request TV authorization until all local prerequisites pass.
        let starting = path == "/api/start";
        if starting {
            anyhow::ensure!(
                self.token.len() == 32 && self.token.bytes().all(|b| b.is_ascii_hexdigit()),
                "PC 一键配置需要 32 位十六进制口令；请移除自定义 MI_STREAM_TOKEN/--token 后重新启动"
            );
        }
        self.require_idle()?;
        anyhow::ensure!(self.apk.is_file(), "缺少电视 APK，请运行 scripts/build.ps1");
        let apk = self.apk.canonicalize().context("无法读取电视 APK")?;

        self.connect(&settings)?;
        // A directly connected TV may have started during the ADB checks.
        self.require_idle()?;
        self.install_receiver(&settings, &apk)?;
        if !starting {
            self.state.lock().unwrap().activity =
                "电视接收端已安装 / 更新，点击开始串流即可".into();
            return Ok(());
        }
        let device_serial = serial(&settings);
        let args = vec![
            "am".into(),
            "start".into(),
            "-n".into(),
            "dev.mistream.tv/.MainActivity".into(),
            "--es".into(),
            "host".into(),
            settings.pc_ip,
            "--ei".into(),
            "port".into(),
            settings.port.to_string(),
            "--es".into(),
            "token".into(),
            self.token.to_string(),
            "--ei".into(),
            "width".into(),
            settings.width.to_string(),
            "--ei".into(),
            "height".into(),
            settings.height.to_string(),
            "--ei".into(),
            "bitrate_mbps".into(),
            settings.bitrate_mbps.to_string(),
            "--ez".into(),
            "audio".into(),
            settings.audio.to_string(),
            "--ez".into(),
            "statsVisible".into(),
            settings.stats_visible.to_string(),
            "--es".into(),
            "statsCorner".into(),
            settings.stats_corner,
            "--ez".into(),
            "autostart".into(),
            "true".into(),
        ];
        let command = args
            .iter()
            .map(|s| shell_quote(s))
            .collect::<Vec<_>>()
            .join(" ");
        let output = self.run_adb(
            &["-s".into(), device_serial, "shell".into(), command],
            Duration::from_secs(15),
        )?;
        anyhow::ensure!(
            !output.contains("Error:"),
            "无法打开电视接收端：{}",
            clean_output(&output)
        );
        self.state.lock().unwrap().activity = "已向电视发送配置并启动，请查看电视画面".into();
        Ok(())
    }
    fn require_idle(&self) -> Result<()> {
        anyhow::ensure!(
            !self.streaming.is_active(),
            "请先停止串流再安装或启动电视接收端"
        );
        Ok(())
    }

    fn install_receiver(&self, settings: &Settings, apk: &std::path::Path) -> Result<()> {
        let result = self.run_adb(
            &[
                "-s".into(),
                serial(settings),
                "install".into(),
                "-r".into(),
                apk.to_string_lossy().into_owned(),
            ],
            Duration::from_secs(120),
        );
        match result {
            Ok(output) if output.lines().any(|line| line.trim() == "Success") => Ok(()),
            Ok(output) => Err(receiver_install_error(&output)
                .unwrap_or_else(|| anyhow::anyhow!("电视安装未成功：{}", clean_output(&output)))),
            Err(error) => Err(receiver_install_error(&error.to_string()).unwrap_or(error)),
        }
    }

    fn connect(&self, s: &Settings) -> Result<()> {
        let target = serial(s);
        self.run_adb(&["connect".into(), target.clone()], Duration::from_secs(15))?;
        let state = self.run_adb(
            &["-s".into(), target.clone(), "get-state".into()],
            Duration::from_secs(5),
        );
        if !state.as_ref().is_ok_and(|s| s.trim() == "device") {
            self.state.lock().unwrap().device = Some(Device {
                state: "unauthorized".into(),
                model: String::new(),
                api: String::new(),
            });
            bail!(
                "电视 {target} 未授权或离线。请确认电视 IP 和 ADB 连接端口、开启调试并授权这台电脑。无线调试需先完成配对，连接端口不是配对端口。"
            );
        }
        let model = self.run_adb(
            &[
                "-s".into(),
                serial(s),
                "shell".into(),
                "getprop ro.product.model".into(),
            ],
            Duration::from_secs(5),
        )?;
        let api = self.run_adb(
            &[
                "-s".into(),
                serial(s),
                "shell".into(),
                "getprop ro.build.version.sdk".into(),
            ],
            Duration::from_secs(5),
        )?;
        self.state.lock().unwrap().device = Some(Device {
            state: "device".into(),
            model: model.trim().into(),
            api: api.trim().into(),
        });
        Ok(())
    }
    fn run_adb(&self, args: &[String], timeout: Duration) -> Result<String> {
        anyhow::ensure!(self.adb.exists(), "缺少 ADB，请运行 scripts/setup-adb.ps1");
        let mut command = Command::new(&self.adb);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide(&mut command);
        let mut child = command.spawn().context("无法启动 ADB")?;
        let began = Instant::now();
        loop {
            if child.try_wait()?.is_some() {
                break;
            }
            if began.elapsed() > timeout || self.shutdown.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("ADB 操作超时，请检查电视和网络");
            }
            thread::sleep(Duration::from_millis(50));
        }
        let output = child.wait_with_output()?;
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        anyhow::ensure!(
            output.status.success(),
            "ADB 操作失败：{}",
            clean_output(&text)
        );
        Ok(text)
    }
}
fn receiver_install_error(output: &str) -> Option<anyhow::Error> {
    if output.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") {
        return Some(anyhow::anyhow!(
            "电视拒绝覆盖安装：应用签名不兼容。未卸载原应用，也未清除其配置；请使用与电视已装版本签名兼容的 APK"
        ));
    }
    if output.contains("INSTALL_FAILED_VERSION_DOWNGRADE") {
        return Some(anyhow::anyhow!(
            "电视拒绝覆盖安装：此 APK 版本低于电视已装版本。未强制降级；请使用同版或更新的兼容 APK"
        ));
    }
    None
}

fn serial(s: &Settings) -> String {
    format!("{}:{}", s.tv_ip, s.adb_port)
}
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
fn clean_output(s: &str) -> String {
    s.chars().take(800).collect()
}
fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}
fn respond_json(request: Request, status: u16, value: Value) {
    let _ = request.respond(
        Response::from_string(value.to_string())
            .with_status_code(StatusCode(status))
            .with_header(header("Content-Type", "application/json; charset=utf-8"))
            .with_header(header("Cache-Control", "no-store")),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adb_connection_port_is_independent_of_stream_control_port() {
        let old = json!({"tv_ip":"192.168.1.2","pc_ip":"192.168.1.3","port":47990,
            "width":2560,"height":1440,"fps":60,"bitrate_mbps":30,"audio":true});
        let mut settings: Settings = serde_json::from_value(old).unwrap();
        assert!(settings.validate(47990).is_ok());
        assert_eq!(serial(&settings), "192.168.1.2:5555");
        settings.adb_port = 37127;
        assert!(settings.validate(47990).is_ok());
        assert_eq!(serial(&settings), "192.168.1.2:37127");
        assert_eq!(settings.port, 47990);
        let mut value = serde_json::to_value(settings).unwrap();
        for invalid in [json!(-1), json!(65536), json!("5555"), json!(null)] {
            value["adb_port"] = invalid;
            assert!(serde_json::from_value::<Settings>(value.clone()).is_err());
        }
        value["adb_port"] = json!(0);
        assert!(
            serde_json::from_value::<Settings>(value)
                .unwrap()
                .validate(47990)
                .is_err()
        );
    }
    #[test]
    fn pc_address_comes_from_route_for_the_actual_tv() {
        for (tv, expected) in [
            ("192.168.31.184", "192.168.31.24"),
            ("10.0.8.51", "10.0.8.10"),
        ] {
            let expected: Ipv4Addr = expected.parse().unwrap();
            let result = suggest_pc_address(json!({"tv_ip": format!(" {tv} ")}), |target| {
                assert_eq!(target.to_string(), tv);
                Some(expected)
            })
            .unwrap();
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn pc_address_rejects_non_unicast_and_never_guesses_a_source() {
        for value in [
            json!({}),
            json!({"tv_ip":123}),
            json!({"tv_ip":"192.168.1.2", "port":80}),
            json!({"tv_ip":""}),
            json!({"tv_ip":"tv.local"}),
            json!({"tv_ip":"192.168.1.2:5555"}),
            json!({"tv_ip":"0.0.0.0"}),
            json!({"tv_ip":"127.0.0.1"}),
            json!({"tv_ip":"224.1.2.3"}),
            json!({"tv_ip":"255.255.255.255"}),
        ] {
            assert!(
                suggest_pc_address(value, |_| panic!("invalid input reached route lookup"))
                    .is_err()
            );
        }
        for source in [
            None,
            Some(Ipv4Addr::UNSPECIFIED),
            Some(Ipv4Addr::LOCALHOST),
            Some(Ipv4Addr::new(192, 168, 1, 2)),
        ] {
            assert!(suggest_pc_address(json!({"tv_ip":"192.168.1.2"}), |_| source).is_err());
        }
    }

    #[test]
    fn rejects_shell_or_uri_ip_and_bad_profiles() {
        let mut s = Settings {
            tv_ip: "192.168.31.184".into(),
            adb_port: default_adb_port(),
            pc_ip: "192.168.31.241".into(),
            port: 47990,
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_mbps: 30,
            audio: true,
            stats_visible: true,
            stats_corner: default_stats_corner(),
        };
        assert!(s.validate(47990).is_ok());
        s.tv_ip = "1.2.3.4;reboot".into();
        assert!(s.validate(47990).is_err());
        s.tv_ip = "http://192.168.31.184".into();
        assert!(s.validate(47990).is_err());
        s.tv_ip = "192.168.31.184".into();
        s.width = 16384;
        assert!(s.validate(47990).is_err());
    }
    #[test]
    fn remote_shell_values_are_quoted() {
        assert_eq!(shell_quote("a'b;reboot"), "'a'\\''b;reboot'");
    }
    #[test]
    fn overlay_settings_are_backward_compatible_and_validated() {
        let old = json!({"tv_ip":"192.168.1.2","pc_ip":"192.168.1.3","port":47990,
            "width":2560,"height":1440,"fps":60,"bitrate_mbps":30,"audio":true});
        let mut settings: Settings = serde_json::from_value(old).unwrap();
        assert!(settings.stats_visible);
        assert_eq!(settings.stats_corner, "top-left");
        for corner in ["top-left", "top-right", "bottom-left", "bottom-right"] {
            settings.stats_corner = corner.into();
            settings.stats_visible = true;
            assert!(settings.validate(47990).is_ok());
            let encoded = serde_json::to_value(&settings).unwrap();
            assert_eq!(encoded["statsCorner"], corner);
            assert_eq!(encoded["statsVisible"], true);
        }
        settings.stats_corner = "center;reboot".into();
        assert!(settings.validate(47990).is_err());
    }

    #[cfg(unix)]
    mod adb_preflight {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        struct Fixture(PathBuf);
        impl Fixture {
            fn new() -> Self {
                let dir = std::env::temp_dir()
                    .join(format!("mi-adb-test-{:016x}", random_u64().unwrap()));
                fs::create_dir(&dir).unwrap();
                Self(dir)
            }

            fn panel(&self, token: &str, apk_present: bool) -> Panel {
                let adb = self.0.join("adb");
                fs::write(
                    &adb,
                    r#"#!/bin/sh
if [ "$1" = connect ]; then
    printf '%s\n' connect >> "$0.calls"
    printf '%s\n' connected
    exit 0
fi
case "$3" in
    get-state) printf '%s\n' get-state >> "$0.calls"; printf '%s\n' device ;;
    install)
        printf 'install %s\n' "$4" >> "$0.calls"
        if [ -f "$0.error" ]; then
            cat "$0.error" >&2
            exit 1
        fi
        printf '%s\n' Success ;;
    shell)
        case "$4" in
            'getprop ro.product.model') printf '%s\n' model >> "$0.calls"; printf '%s\n' Fixture ;;
            'getprop ro.build.version.sdk') printf '%s\n' api >> "$0.calls"; printf '%s\n' 29 ;;
            "'am' 'start'"*) printf '%s\n' launch >> "$0.calls"; printf '%s\n' Started ;;
            *) exit 2 ;;
        esac ;;
    *) printf '%s\n' unexpected >> "$0.calls"; exit 2 ;;
esac
"#,
                )
                .unwrap();
                fs::set_permissions(&adb, fs::Permissions::from_mode(0o700)).unwrap();
                let apk = self.0.join("receiver.apk");
                if apk_present {
                    fs::write(&apk, b"fixture only").unwrap();
                }
                Panel {
                    state: Mutex::new(State {
                        settings: serde_json::from_value(json!({
                            "tv_ip":"192.0.2.10","pc_ip":"192.0.2.11","port":47990,
                            "width":2560,"height":1440,"fps":60,"bitrate_mbps":30,"audio":false
                        }))
                        .unwrap(),
                        device: None,
                        busy: false,
                        activity: String::new(),
                        error: None,
                    }),
                    token: Arc::new(token.into()),
                    api_token: String::new(),
                    state_dir: self.0.clone(),
                    adb,
                    apk,
                    streaming: Arc::new(SessionSlot::default()),
                    shutdown: Arc::new(AtomicBool::new(false)),
                    port: 47989,
                    control_port: 47990,
                    capture_source: (&<Cli as clap::Parser>::parse_from([
                        "host",
                        "--test-pattern",
                    ]))
                        .into(),
                }
            }

            fn calls(&self) -> Vec<String> {
                fs::read_to_string(self.0.join("adb.calls"))
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_owned)
                    .collect()
            }
        }
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        const VALID: &str = "0123456789abcdef0123456789ABCDEF";

        #[test]
        fn invalid_start_token_never_touches_adb_but_explicit_install_does() {
            let fixture = Fixture::new();
            let panel = fixture.panel("manual-test-token-okay", true);
            let error = panel
                .action("/api/start", json!({}))
                .unwrap_err()
                .to_string();
            assert!(error.contains("32 位十六进制"));
            assert!(!error.contains("manual-test-token-okay"));
            assert!(fixture.calls().is_empty());
            panel.action("/api/install", json!({})).unwrap();
            assert_eq!(
                fixture.calls(),
                ["connect", "get-state", "model", "api", "install -r"]
            );
        }

        #[test]
        fn missing_apk_leaves_adb_untouched_for_both_actions() {
            let fixture = Fixture::new();
            let panel = fixture.panel(VALID, false);
            for path in ["/api/start", "/api/install"] {
                let error = panel.action(path, json!({})).unwrap_err().to_string();
                assert!(error.contains("缺少电视 APK"));
            }
            assert!(fixture.calls().is_empty());
        }

        #[test]
        fn normal_start_installs_then_launches() {
            let fixture = Fixture::new();
            let panel = fixture.panel(VALID, true);
            panel.action("/api/start", json!({})).unwrap();
            assert_eq!(
                fixture.calls(),
                [
                    "connect",
                    "get-state",
                    "model",
                    "api",
                    "install -r",
                    "launch"
                ]
            );
        }

        #[test]
        fn incompatible_install_never_launches_or_tries_a_destructive_fallback() {
            for (code, message) in [
                ("INSTALL_FAILED_UPDATE_INCOMPATIBLE", "签名不兼容"),
                ("INSTALL_FAILED_VERSION_DOWNGRADE", "未强制降级"),
            ] {
                let fixture = Fixture::new();
                let panel = fixture.panel(VALID, true);
                fs::write(fixture.0.join("adb.error"), code).unwrap();
                let error = panel
                    .action("/api/start", json!({}))
                    .unwrap_err()
                    .to_string();
                assert!(error.contains(message), "{error}");
                assert_eq!(
                    fixture.calls(),
                    ["connect", "get-state", "model", "api", "install -r"]
                );
            }
        }
    }
}
