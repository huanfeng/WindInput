// UIAccess + Band spike 探针。判据与测试矩阵见 docs/design/uiaccess-band-spike.md。
//
// 用法：uia_probe.exe [--pos x,y|center]（窗口可用鼠标左键拖动，适配不同分辨率） [--secs N] [--tag 名字]
// 日志：%TEMP%\uia_probe_<tag>.log（每个 tag 一个文件，追加，每行一条，首行 `start` 即自报）。
#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Security::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCSTR, PCWSTR, w};

const W: i32 = 300;
const H: i32 = 130;
const TIMER_TICK: usize = 1;
// 在 Win32_UI_Controls 里，不值得为一个常量多开 feature。
const WM_MOUSELEAVE: u32 = 0x02A3;

struct State {
    tag: String,
    secs_left: i32,
    band_self: Option<u32>,
    uiaccess: i32,
    il: u32,
    appcontainer: i32,
    color: u32, // 0xRRGGBB
    moves: u32,
    clicks: u32,
    wheels: u32,
    tracking: bool,
    // 拖动：按下时的 (光标, 窗口左上角)；移动超过阈值后才算拖动，避免吞掉单击。
    press: Option<((i32, i32), (i32, i32))>,
    dragging: bool,
    last_fg: (isize, u32), // (hwnd, band)
}

thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
}

static LOG_TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn log(line: &str) {
    let dir = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
    let tag = LOG_TAG.get().map(String::as_str).unwrap_or("untagged");
    let path = format!("{dir}\\uia_probe_{tag}.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "{t} {line}");
    }
}

type GetWindowBandFn = unsafe extern "system" fn(HWND, *mut u32) -> BOOL;

fn get_band(hwnd: HWND) -> Option<u32> {
    unsafe {
        let m = GetModuleHandleW(w!("user32.dll")).ok()?;
        let p = GetProcAddress(m, PCSTR(b"GetWindowBand\0".as_ptr()))?;
        let f: GetWindowBandFn = std::mem::transmute(p);
        let mut b = 0u32;
        if f(hwnd, &mut b).as_bool() {
            Some(b)
        } else {
            None
        }
    }
}

fn token_u32(class: TOKEN_INFORMATION_CLASS) -> i32 {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return -1;
        }
        let mut v = 0u32;
        let mut n = 0u32;
        let r = GetTokenInformation(tok, class, Some(&mut v as *mut _ as *mut c_void), 4, &mut n);
        let _ = CloseHandle(tok);
        if r.is_ok() { v as i32 } else { -1 }
    }
}

fn integrity_rid() -> u32 {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return 0;
        }
        let mut need = 0u32;
        let _ = GetTokenInformation(tok, TokenIntegrityLevel, None, 0, &mut need);
        let mut buf = vec![0u8; need.max(64) as usize];
        let ok = GetTokenInformation(
            tok,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut c_void),
            buf.len() as u32,
            &mut need,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        if !ok {
            return 0;
        }
        let tml = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = tml.Label.Sid;
        let cnt = *GetSidSubAuthorityCount(sid) as u32;
        if cnt == 0 {
            return 0;
        }
        *GetSidSubAuthority(sid, cnt - 1)
    }
}

fn wstr(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// (父进程 PID, 父进程名)
fn parent_info() -> (u32, String) {
    unsafe {
        let me = GetCurrentProcessId();
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return (0, "?".into());
        };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut all: Vec<(u32, u32, String)> = Vec::new();
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                all.push((e.th32ProcessID, e.th32ParentProcessID, wstr(&e.szExeFile)));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        let ppid = all.iter().find(|p| p.0 == me).map(|p| p.1).unwrap_or(0);
        let pname = all
            .iter()
            .find(|p| p.0 == ppid)
            .map(|p| p.2.clone())
            .unwrap_or_else(|| "(已退出)".into());
        (ppid, pname)
    }
}

fn class_and_pid(hwnd: HWND) -> (String, u32) {
    unsafe {
        let mut b = [0u16; 128];
        let n = GetClassNameW(hwnd, &mut b);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (String::from_utf16_lossy(&b[..n.max(0) as usize]), pid)
    }
}

fn paint(hwnd: HWND, lines: &[String], color: u32) {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(screen);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: W,
                biHeight: -H,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return;
        };
        let old = SelectObject(mem, bmp);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (W * H) as usize);
        px.fill(0xFF00_0000 | color);
        SetBkMode(mem, TRANSPARENT);
        SetTextColor(mem, COLORREF(0x00FF_FFFF));
        for (i, l) in lines.iter().enumerate() {
            let v: Vec<u16> = l.encode_utf16().collect();
            let _ = TextOutW(mem, 8, 6 + i as i32 * 18, &v);
        }
        // GDI 写文字会把 alpha 写成 0，统一补成不透明。
        for p in px.iter_mut() {
            *p |= 0xFF00_0000;
        }
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        let dst = POINT {
            x: rc.left,
            y: rc.top,
        };
        let size = SIZE { cx: W, cy: H };
        let src = POINT { x: 0, y: 0 };
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            screen,
            Some(&dst),
            Some(&size),
            mem,
            Some(&src),
            COLORREF(0),
            Some(&bf),
            ULW_ALPHA,
        );
        SelectObject(mem, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}

fn redraw(hwnd: HWND) {
    let (lines, color) = ST.with(|s| {
        let s = s.borrow();
        let s = s.as_ref().unwrap();
        let band = s.band_self.map(|b| b.to_string()).unwrap_or("?".into());
        (
            vec![
                format!("[{}] band={} uiaccess={}", s.tag, band, s.uiaccess),
                format!("IL=0x{:X} appcontainer={}", s.il, s.appcontainer),
                format!("move={} click={} wheel={}", s.moves, s.clicks, s.wheels),
                format!("exit in {}s", s.secs_left),
            ],
            s.color,
        )
    });
    paint(hwnd, &lines, color);
}

fn set_color(c: u32) {
    ST.with(|s| s.borrow_mut().as_mut().unwrap().color = c);
}

/// 前台窗口（类名/PID/Band）变化时记一行，用来判断点击后开始菜单是否还开着、焦点有没有被抢。
fn check_foreground() {
    unsafe {
        let fg = GetForegroundWindow();
        let band = get_band(fg).unwrap_or(0);
        let changed = ST.with(|s| {
            let mut s = s.borrow_mut();
            let s = s.as_mut().unwrap();
            let k = (fg.0 as isize, band);
            if s.last_fg != k {
                s.last_fg = k;
                true
            } else {
                false
            }
        });
        if changed {
            let (cls, pid) = class_and_pid(fg);
            log(&format!("fg-change class={cls} pid={pid} band={band}"));
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => return LRESULT(HTCLIENT as isize),
        WM_MOUSEMOVE => {
            if (wp.0 & 1) != 0 {
                let mut cur = POINT::default();
                let _ = GetCursorPos(&mut cur);
                let moved = ST.with(|s| {
                    let mut s = s.borrow_mut();
                    let s = s.as_mut().unwrap();
                    let (c0, w0) = s.press?;
                    let (dx, dy) = (cur.x - c0.0, cur.y - c0.1);
                    if !s.dragging && dx.abs() + dy.abs() < 6 {
                        return None;
                    }
                    let first = !s.dragging;
                    s.dragging = true;
                    Some((w0.0 + dx, w0.1 + dy, first))
                });
                if let Some((nx, ny, first)) = moved {
                    if first {
                        log("drag-start");
                    }
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    return LRESULT(0);
                }
            }
            let first = ST.with(|s| {
                let mut s = s.borrow_mut();
                let s = s.as_mut().unwrap();
                s.moves += 1;
                let f = !s.tracking;
                s.tracking = true;
                f
            });
            if first {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
                log("mouse-enter");
                set_color(0x2060C0);
                redraw(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            ST.with(|s| s.borrow_mut().as_mut().unwrap().tracking = false);
            log("mouse-leave");
            set_color(0x606060);
            redraw(hwnd);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            ST.with(|s| s.borrow_mut().as_mut().unwrap().clicks += 1);
            let (cls, pid) = class_and_pid(GetForegroundWindow());
            log(&format!("click fg-at-click class={cls} pid={pid}"));
            let mut cur = POINT::default();
            let _ = GetCursorPos(&mut cur);
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            ST.with(|s| {
                let mut s = s.borrow_mut();
                let s = s.as_mut().unwrap();
                s.press = Some(((cur.x, cur.y), (rc.left, rc.top)));
                s.dragging = false;
            });
            SetCapture(hwnd);
            set_color(0x108040);
            redraw(hwnd);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let was_drag = ST.with(|s| {
                let mut s = s.borrow_mut();
                let s = s.as_mut().unwrap();
                s.press = None;
                std::mem::replace(&mut s.dragging, false)
            });
            let _ = ReleaseCapture();
            if was_drag {
                let mut rc = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rc);
                log(&format!("drag-end pos={},{}", rc.left, rc.top));
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16;
            ST.with(|s| s.borrow_mut().as_mut().unwrap().wheels += 1);
            log(&format!("wheel delta={delta}"));
            set_color(0x805010);
            redraw(hwnd);
            return LRESULT(0);
        }
        WM_TIMER => {
            let left = ST.with(|s| {
                let mut s = s.borrow_mut();
                let s = s.as_mut().unwrap();
                s.secs_left -= 1;
                s.secs_left
            });
            check_foreground();
            redraw(hwnd);
            if left <= 0 {
                log("exit timeout");
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let tag = arg(&args, "--tag").unwrap_or_else(|| "probe".into());
    let _ = LOG_TAG.set(tag.clone());
    let secs: i32 = arg(&args, "--secs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    // --pos x,y 或 --pos center（屏幕中心：开始菜单居中弹出，中心点必被它盖住）。
    let center = unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN) / 2 - W / 2,
            GetSystemMetrics(SM_CYSCREEN) / 2 - H / 2,
        )
    };
    let (x, y) = match arg(&args, "--pos").as_deref() {
        None | Some("center") => center,
        Some(s) => s
            .split_once(',')
            .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))
            .unwrap_or(center),
    };

    let uiaccess = token_u32(TokenUIAccess);
    let il = integrity_rid();
    let appc = token_u32(TokenIsAppContainer);
    let (ppid, pname) = parent_info();
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    log(&format!(
        "start tag={tag} pid={} uiaccess={uiaccess} il=0x{il:X} appcontainer={appc} parent={ppid}:{pname} exe={exe}",
        std::process::id()
    ));

    // --spawn <exe>：不建窗，按服务 spawn_detached_self 同样的标志（DETACHED_PROCESS |
    // CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB，失败回退不带 breakaway）拉起另一个
    // 探针，然后停留 --hold 秒（默认 20）再退出，让子进程的 parent= 字段能解析出父进程名。
    // 用 uiAccess=false 的 D 变体（中完整性，与服务同级）当「服务」，验证渲染进程由服务拉起可行。
    if let Some(child) = arg(&args, "--spawn") {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let child_tag = arg(&args, "--child-tag").unwrap_or_else(|| "spawned".into());
        let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        let try_spawn = |flags: u32| {
            std::process::Command::new(&child)
                .args(["--tag", &child_tag, "--secs", "120", "--pos", "center"])
                .creation_flags(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        let child_args = format!("--tag {child_tag} --secs 120 --pos center");
        match try_spawn(base | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| try_spawn(base)) {
            Ok(c) => log(&format!(
                "spawn via CreateProcess ok pid={} exe={child}",
                c.id()
            )),
            Err(e) => {
                // 740 = ERROR_ELEVATION_REQUIRED：uiAccess=true 的 exe 不能直接 CreateProcess，
                // 要经 ShellExecute（AppInfo 服务代为授予 UIAccess）。
                log(&format!(
                    "spawn via CreateProcess FAIL os_error={:?} err={e}",
                    e.raw_os_error()
                ));
                use windows::Win32::UI::Shell::{
                    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                    ShellExecuteExW,
                };
                let file: Vec<u16> = child.encode_utf16().chain([0]).collect();
                let params: Vec<u16> = child_args.encode_utf16().chain([0]).collect();
                let mut sei = SHELLEXECUTEINFOW {
                    cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                    fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
                    lpFile: PCWSTR(file.as_ptr()),
                    lpParameters: PCWSTR(params.as_ptr()),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                match unsafe { ShellExecuteExW(&mut sei) } {
                    Ok(()) => {
                        let pid = unsafe { GetProcessId(sei.hProcess) };
                        log(&format!(
                            "spawn via ShellExecuteEx ok pid={pid} exe={child}"
                        ));
                    }
                    Err(e2) => log(&format!("spawn via ShellExecuteEx FAIL err={e2}")),
                }
            }
        }
        let hold: u64 = arg(&args, "--hold")
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        std::thread::sleep(std::time::Duration::from_secs(hold));
        log("exit spawner");
        return;
    }

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        let class = w!("WindInputUiaProbe");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            log(&format!("FAIL RegisterClassExW err={}", GetLastError().0));
            return;
        }
        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            W,
            H,
            None,
            None,
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log(&format!("FAIL CreateWindowExW err={e}"));
                return;
            }
        };
        let band = get_band(hwnd);
        ST.with(|s| {
            *s.borrow_mut() = Some(State {
                tag: tag.clone(),
                secs_left: secs,
                band_self: band,
                uiaccess,
                il,
                appcontainer: appc,
                color: 0x606060,
                moves: 0,
                clicks: 0,
                wheels: 0,
                tracking: false,
                press: None,
                dragging: false,
                last_fg: (0, 0),
            })
        });
        redraw(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // 显示后再复核一次：建窗时的 band 与显示后可能不同。
        log(&format!(
            "window band-at-create={:?} band-after-show={:?} pos={x},{y} size={W}x{H}",
            band,
            get_band(hwnd)
        ));
        check_foreground();
        SetTimer(hwnd, TIMER_TICK, 1000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    log("exit");
}
