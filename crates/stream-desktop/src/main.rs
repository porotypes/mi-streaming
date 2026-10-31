#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[path = "../../common/state_dir.rs"]
mod state_dir;

use anyhow::{Context, Result, bail};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::run_return::EventLoopExtRunReturn,
    window::{ResizeDirection, WindowBuilder},
};
use wry::{WebContext, WebViewBuilder};

fn main() {
    if let Err(error) = run() {
        let message = format!("Mi Stream 无法启动\n\n{error:#}");
        #[cfg(windows)]
        unsafe {
            use windows::{
                Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
                core::HSTRING,
            };
            MessageBoxW(
                None,
                &HSTRING::from(message),
                &HSTRING::from("Mi Stream"),
                MB_ICONERROR | MB_OK,
            );
        }
        #[cfg(not(windows))]
        eprintln!("{message}");
    }
}

fn root_dir(exe: &Path) -> Result<PathBuf> {
    let parent = exe.parent().context("无法定位程序目录")?;
    // Portable package, workspace artifacts/, and cargo target/{debug,release}/.
    for candidate in [
        parent.to_path_buf(),
        parent.join(".."),
        parent.join("../.."),
        parent.join("../../.."),
    ] {
        if candidate.join("tools/ffmpeg/bin/ffmpeg.exe").exists()
            && candidate.join("artifacts/mi-stream-tv-debug.apk").exists()
        {
            return candidate.canonicalize().context("无法读取程序目录");
        }
    }
    bail!("缺少 FFmpeg 或电视安装包，请完整解压 MiStreaming 便携包后运行。")
}

struct Host {
    child: Child,
    url: String,
    ready_file: PathBuf,
    gate_file: PathBuf,
    #[cfg(windows)]
    _job: Job,
}
impl Host {
    fn start(root: &Path, executable: &Path, state: &Path) -> Result<Self> {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("{e}"))?;
        fs::create_dir_all(state)?;
        let ready_file = state.join(format!("desktop-{:016x}.ready", u64::from_le_bytes(random)));
        let gate_file = ready_file.with_extension("gate");
        let log_path = state.join(format!(
            "desktop-host-{:016x}.log",
            u64::from_le_bytes(random)
        ));
        let log = fs::File::create(&log_path)?;
        let mut command = Command::new(executable);
        command
            .current_dir(root)
            .args(std::env::args_os().skip(1))
            .arg("--no-browser")
            .env(state_dir::ENV, state)
            .env("MI_STREAM_READY_FILE", &ready_file)
            .env("MI_STREAM_DESKTOP_GATE", &gate_file)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().context("无法启动串流服务")?;
        #[cfg(windows)]
        let job = match Job::attach(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let mut host = Self {
            child,
            url: String::new(),
            ready_file,
            gate_file,
            #[cfg(windows)]
            _job: job,
        };
        fs::write(&host.gate_file, b"ready")?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(code) = host.child.try_wait()? {
                bail!(
                    "串流服务退出 ({code})。可能已有 Mi Stream 在运行，或端口被占用。详情：{}",
                    log_path.display()
                );
            }
            if let Ok(url) = fs::read_to_string(&host.ready_file) {
                if valid_panel_url(&url) {
                    host.url = url;
                    break;
                }
            }
            if Instant::now() >= deadline {
                bail!("串流服务启动超时，请查看 {}", log_path.display());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(host)
    }
}
fn valid_panel_url(url: &str) -> bool {
    let Some((address, token)) = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.split_once("/#token="))
    else {
        return false;
    };
    address.parse::<u16>().is_ok_and(|port| port > 0)
        && token.len() == 32
        && token.bytes().all(|b| b.is_ascii_hexdigit())
}
impl Drop for Host {
    fn drop(&mut self) {
        if let Some((address, token)) = self
            .url
            .strip_prefix("http://")
            .and_then(|s| s.split_once("/#token="))
        {
            if let Ok(address_parsed) = address.parse() {
                if let Ok(mut stream) =
                    TcpStream::connect_timeout(&address_parsed, Duration::from_millis(300))
                {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
                    let _ = write!(
                        stream,
                        "POST /api/shutdown HTTP/1.1\r\nHost: {address}\r\nX-Mi-Token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.read(&mut [0u8; 256]);
                }
            }
        }
        // Give capture teardown and display-mode restoration time to finish.
        let deadline = Instant::now() + Duration::from_secs(8);
        while self.child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.ready_file);
        let _ = fs::remove_file(&self.gate_file);
    }
}

#[derive(Debug, PartialEq)]
enum WindowCommand {
    Minimize,
    Maximize,
    Drag,
    Close,
    Resize(ResizeDirection),
}

fn window_command(message: &str) -> Option<WindowCommand> {
    Some(match message {
        "minimize" => WindowCommand::Minimize,
        "maximize" => WindowCommand::Maximize,
        "drag" => WindowCommand::Drag,
        "close" => WindowCommand::Close,
        "resize:n" => WindowCommand::Resize(ResizeDirection::North),
        "resize:s" => WindowCommand::Resize(ResizeDirection::South),
        "resize:e" => WindowCommand::Resize(ResizeDirection::East),
        "resize:w" => WindowCommand::Resize(ResizeDirection::West),
        "resize:ne" => WindowCommand::Resize(ResizeDirection::NorthEast),
        "resize:nw" => WindowCommand::Resize(ResizeDirection::NorthWest),
        "resize:se" => WindowCommand::Resize(ResizeDirection::SouthEast),
        "resize:sw" => WindowCommand::Resize(ResizeDirection::SouthWest),
        _ => return None,
    })
}

fn run() -> Result<()> {
    let executable = std::env::current_exe()?;
    let root = root_dir(&executable)?;
    let state = state_dir::resolve(&root)?;
    let host_exe = executable.with_file_name("mi-stream-host.exe");
    anyhow::ensure!(
        host_exe.exists(),
        "缺少 mi-stream-host.exe，请完整解压程序包。"
    );
    let mut host = Host::start(&root, &host_exe, &state)?;
    let mut events = EventLoopBuilder::<WindowCommand>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Mi Stream")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1180.0, 820.0))
        .with_min_inner_size(LogicalSize::new(860.0, 640.0))
        .build(&events)?;
    let mut context = WebContext::new(Some(state.join("webview")));
    let origin = host.url.split("/#").next().unwrap().to_owned();
    let ipc_origin = origin.clone();
    let proxy = events.create_proxy();
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(&host.url)
        .with_devtools(false)
        .with_initialization_script("window.__MI_DESKTOP__ = true;")
        .with_ipc_handler(move |request| {
            // Only the bundled local panel may control its containing window.
            if request.uri().to_string().trim_end_matches('/') != ipc_origin {
                return;
            }
            if let Some(command) = window_command(request.body()) {
                let _ = proxy.send_event(command);
            }
        })
        .with_navigation_handler(move |url| url == origin || url.starts_with(&format!("{origin}/")))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .build(&window)
        .context("无法创建桌面窗口，请安装 Microsoft Edge WebView2 Runtime")?;
    let mut failed = false;
    events.run_return(|event, _, control| {
        *control = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(1));
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
            | Event::UserEvent(WindowCommand::Close) => *control = ControlFlow::Exit,
            Event::UserEvent(command) => match command {
                WindowCommand::Minimize => window.set_minimized(true),
                WindowCommand::Maximize => window.set_maximized(!window.is_maximized()),
                WindowCommand::Drag => { let _ = window.drag_window(); }
                WindowCommand::Resize(direction) if !window.is_maximized() => {
                    let _ = window.drag_resize_window(direction);
                }
                _ => {}
            },
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                let _ = webview.evaluate_script(&format!(
                    "window.__MI_MAXIMIZED__ = {}; window.dispatchEvent(new Event('mi-window-state'));",
                    window.is_maximized()
                ));
            }
            Event::MainEventsCleared => match host.child.try_wait() {
                Ok(None) => {}
                Ok(Some(status)) => {
                    failed = !status.success();
                    *control = ControlFlow::Exit;
                }
                Err(_) => {
                    failed = true;
                    *control = ControlFlow::Exit;
                }
            },
            _ => {}
        }
    });
    drop(webview);
    drop(host);
    anyhow::ensure!(
        !failed,
        "串流服务意外退出，请查看 {} 中的 desktop-host-*.log",
        state.display()
    );
    Ok(())
}

#[cfg(windows)]
struct Job(windows::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl Job {
    fn attach(child: &Child) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::JobObjects::*};
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as _,
                std::mem::size_of_val(&limits) as u32,
            )?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle()))?;
            Ok(job)
        }
    }
}
#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_window_commands_are_accepted() {
        assert_eq!(window_command("close"), Some(WindowCommand::Close));
        assert_eq!(
            window_command("resize:nw"),
            Some(WindowCommand::Resize(ResizeDirection::NorthWest))
        );
        assert_eq!(window_command("resize:invalid"), None);
        assert_eq!(window_command("close\n"), None);
    }
    #[test]
    fn desktop_only_accepts_local_authenticated_ready_url() {
        assert!(valid_panel_url(
            "http://127.0.0.1:47989/#token=0123456789abcdef0123456789abcdef"
        ));
        for url in [
            "https://example.com/",
            "http://127.0.0.1:0/#token=0123456789abcdef0123456789abcdef",
            "http://127.0.0.1:47989/#token=bad\r\n",
            "http://127.0.0.1:47989.evil/#token=0123456789abcdef0123456789abcdef",
        ] {
            assert!(!valid_panel_url(url));
        }
    }
}
