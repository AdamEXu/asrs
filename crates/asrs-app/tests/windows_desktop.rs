#![allow(clippy::disallowed_methods)]

//! The Windows window and menu checks on a real desktop, beside the oracle's Electron: the content
//! size, bounds, track sizes, `WS_EX_TOPMOST` and DWM backdrop of every window `main.ts` opens,
//! satellites' aspect ratios in a live resize, `isVisible()`, wheel deltas as Chromium's DOM
//! events carry them, native menus driven by real pointer and key events, tooltips beside
//! Electron's, select lists beside Chromium's list picker, touch and pen beside Chromium's, and the
//! hub's own window against the capture scenario mode makes of it.
//!
//! Needs the logged-in desktop at scale 1 and the oracle's Electron (`ASRS_ELECTRON` or
//! `cargo xtask oracle setup`); skipped under `ASRS_CI=1` and off Windows. It moves the pointer.
//! `ASRS_DESKTOP_ONLY=touch` runs the touch and pen checks alone, `list-look` the select lists',
//! `tooltips` the tooltips'.

#[cfg(windows)]
#[path = "windows_desktop/touch.rs"]
mod touch;

#[cfg(windows)]
#[path = "support/list_look.rs"]
mod list_look;

#[cfg(windows)]
mod desktop {
    #![allow(unsafe_code)]

    use std::cell::{Cell, RefCell};
    use std::ffi::{OsStr, OsString};
    use std::io::{BufRead, BufReader, Write as _};
    use std::mem::size_of;
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::panic::AssertUnwindSafe;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::mpsc;
    use std::time::Duration;

    use ::windows::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
    };
    use ::windows::Win32::Security::SECURITY_ATTRIBUTES;
    use ::windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        SearchPathW,
    };
    use ::windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use ::windows::Win32::System::Threading::{
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
        STARTUPINFOEXW, STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
        WaitForSingleObject,
    };
    use ::windows::core::{Error, PCWSTR, PWSTR, w};
    use asrs_app::main_process;
    use asrs_app::menus::accelerator::Accelerator;
    use asrs_app::scenario;
    use asrs_app::views::hub_host::{HubEntityHost, boot_messages};
    use asrs_app::windows::{self, Rect, SatellitePlacement, WindowId, WindowKind, Windows};
    use asrs_model::messages::{MainToHub, NamedMessage};
    use asrs_parity::json::{self, Json};
    use asrs_parity::pixel::{self, Rgb, Rgba};
    use asrs_parity::vectors;
    use asrs_services::fs::RealFs;
    use asrs_services::lifecycle::{AppPaths, MainState};
    use asrs_services::path::PathStyle;
    use asrs_services::window_manager::{OptionValue, Platform, WindowOptions};
    use asrs_services::windows::WindowSystem;
    use asrs_ui::gpui::{
        AnyWindowHandle, App, AppContext, AsyncApp, Context, Entity, InteractiveElement,
        IntoElement, MouseButton, Render, ScrollEvent, Styled, Window, div, px, rgb, size,
    };
    use asrs_ui::platform::probe::{self, MouseAction, TopLevel, WheelSample, WindowImage};
    use asrs_ui::platform::{
        self, MenuPath, PopupEntry, PopupMenu, SelectMenu, SelectMenuItem, SelectMenuItemKind,
    };
    use asrs_ui::selection::colors::ForcedActive;
    use asrs_ui::theme::ThemeSource;
    use asrs_ui::tooltip;
    use futures_util::FutureExt as _;

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_CAPTION: u32 = 0x00c0_0000;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    const ELECTRON_MAIN: &str = r##"
const { app, BrowserWindow, Menu, nativeTheme } = require("electron");
const readline = require("readline");
// The main process has no readable stdin on Windows.
const socket = require("net").connect(Number(process.argv.at(-1)), "127.0.0.1");
const out = (line) => socket.write(line + "\n");
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const id = (win) => win.getNativeWindowHandle().readUInt32LE(0);
app.whenReady().then(() => {
  Menu.setApplicationMenu(Menu.buildFromTemplate([{ label: "App", submenu: [{ label: "Item" }] }]));
  const parent = new BrowserWindow({ x: 60, y: 420, width: 1100, height: 650 });
  let win = null;
  let list = null;
  let blurs = 0;
  out("ready " + process.versions.electron);
  readline.createInterface({ input: socket }).on("line", async (line) => {
    const request = JSON.parse(line);
    if (request.op === "open") {
      const options = { ...request.options };
      if (options.parent) options.parent = parent;
      if (request.hub) Object.assign(options, { backgroundMaterial: "acrylic", titleBarStyle: "hidden", titleBarOverlay: { color: "#00000000", symbolColor: "#000000", height: 38 } });
      win = new BrowserWindow({ ...options, show: false });
      if (!request.hub) win.setMenu(null);
      win.setMenuBarVisibility(false);
      win.once("ready-to-show", () => win.show());
      await win.loadURL("data:text/html,<body style='margin:0;background:white" + (request.hub ? "" : ";height:5000px") + "'>");
      await wait(900);
      out("open " + JSON.stringify([id(win), ...win.getContentSize(), ...Object.values(win.getBounds())]));
    } else if (request.op === "aspect") {
      const [ratio, lock, width, height] = request.step;
      win.setAspectRatio(lock ? ratio : 0);
      if (ratio !== 0) win.setContentSize(width, height);
      await wait(500);
      out("aspect " + JSON.stringify(win.getContentSize()));
    } else if (request.op === "visible") {
      const seen = [win.isVisible()];
      win.minimize();
      await wait(1200);
      seen.push(win.isVisible());
      out("visible " + JSON.stringify(seen));
    } else if (request.op === "state") {
      win[request.to](...(request.args ?? []));
      await wait(1500);
      out("state " + JSON.stringify([...win.getContentSize(), ...Object.values(win.getBounds())]));
    } else if (request.op === "wheel") {
      await win.webContents.executeJavaScript(
        "window.__wheel = []; window.addEventListener('wheel', (e) => window.__wheel.push([e.deltaX, e.deltaY, e.deltaMode])); true"
      );
      win.focus();
      await wait(300);
      out("wheel ready");
    } else if (request.op === "wheels") {
      out("wheels " + JSON.stringify(await win.webContents.executeJavaScript("window.__wheel")));
    } else if (request.op === "focus") {
      win.setAlwaysOnTop(true);
      win.focus();
      await wait(600);
      out("focused");
    } else if (request.op === "select") {
      win = new BrowserWindow({ x: 300, y: 300, width: 400, height: 300, show: false });
      win.setMenu(null);
      blurs = 0;
      win.on("blur", () => blurs++);
      win.once("ready-to-show", () => win.show());
      const page = "<body style='margin:0'><select style='position:absolute;left:20px;top:20px;width:200px;height:22px'><option>A</option><option>B</option><option>C</option></select>";
      await win.loadURL("data:text/html," + encodeURIComponent(page));
      await wait(900);
      win.focus();
      await wait(600);
      out("select " + JSON.stringify([id(win)]));
    } else if (request.op === "listSelect") {
      list = new BrowserWindow({ x: request.x, y: request.y, width: 700, height: 300, show: false });
      list.setMenu(null);
      await list.loadURL("data:text/html," + encodeURIComponent(request.html));
      list.show();
      await wait(900);
      list.focus();
      await wait(600);
      const rect = await list.webContents.executeJavaScript(
        "(() => { const s = document.querySelector('select'); s.focus(); const r = s.getBoundingClientRect(); return [r.left, r.top, r.width, r.height]; })()"
      );
      await wait(600);
      const content = list.getContentBounds();
      out("listSelect " + JSON.stringify([content.x + rect[0], content.y + rect[1], rect[2], rect[3]]));
    } else if (request.op === "listKey") {
      for (const type of ["keyDown", "keyUp"]) {
        list.webContents.sendInputEvent({ type, keyCode: request.key, modifiers: request.modifiers });
      }
      await wait(3000);
      out("listKey");
    } else if (request.op === "closeSelect") {
      list.destroy();
      await wait(300);
      out("closeSelect");
    } else if (request.op === "blurs") {
      out("blurs " + JSON.stringify([blurs]));
    } else if (request.op === "tooltip") {
      nativeTheme.themeSource = request.dark ? "dark" : "light";
      win = new BrowserWindow({ x: 300, y: 300, width: 400, height: 300, show: false });
      win.setMenu(null);
      win.once("ready-to-show", () => win.show());
      const page = "<body style='margin:0'><div title='" + request.title + "' style='height:100vh'></div>";
      await win.loadURL("data:text/html," + encodeURIComponent(page));
      await wait(900);
      win.focus();
      await wait(600);
      out("tooltip " + JSON.stringify([id(win), ...Object.values(win.getContentBounds())]));
    } else if (request.op === "touch") {
      win = new BrowserWindow({ x: 1300, y: 300, width: 700, height: 420, useContentSize: true, show: false });
      win.setMenu(null);
      win.once("ready-to-show", () => win.show());
      await win.loadURL("data:text/html," + encodeURIComponent(request.page));
      await wait(900);
      win.focus();
      await wait(600);
      const bounds = win.getContentBounds();
      out("touch " + JSON.stringify([id(win), bounds.x, bounds.y]));
    } else if (request.op === "touchstate") {
      out("touchstate " + JSON.stringify(await win.webContents.executeJavaScript("window.state()")));
    } else if (request.op === "close") {
      win.destroy();
      await wait(300);
      out("closed");
    } else {
      app.quit();
    }
  });
});
"##;

    fn electron_binary() -> PathBuf {
        if let Some(path) = std::env::var_os("ASRS_ELECTRON") {
            return PathBuf::from(path);
        }
        let package =
            vectors::workspace_root().join("target/oracle/upstream/node_modules/electron");
        let rel = std::fs::read_to_string(package.join("path.txt")).expect(
            "Electron is not installed; run `cargo xtask oracle setup` or set ASRS_ELECTRON",
        );
        package.join("dist").join(rel.trim())
    }

    struct KernelHandle(HANDLE);

    impl Drop for KernelHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    struct ExitStatus(u32);

    impl ExitStatus {
        fn success(&self) -> bool {
            self.0 == 0
        }
    }

    impl std::fmt::Display for ExitStatus {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "exit status: {}", self.0)
        }
    }

    struct ChildProcess {
        process: KernelHandle,
        thread: KernelHandle,
        job: KernelHandle,
        id: u32,
        exit_code: Option<u32>,
    }

    impl ChildProcess {
        fn id(&self) -> u32 {
            self.id
        }

        fn kill(&mut self) -> ::windows::core::Result<()> {
            unsafe { TerminateJobObject(self.job.0, 1) }
        }

        fn wait(&mut self) -> ::windows::core::Result<ExitStatus> {
            if let Some(code) = self.exit_code {
                return Ok(ExitStatus(code));
            }
            let waited = unsafe { WaitForSingleObject(self.process.0, INFINITE) };
            if waited != WAIT_OBJECT_0 {
                return Err(Error::from_thread());
            }
            let mut code = 0;
            unsafe { GetExitCodeProcess(self.process.0, &mut code)? };
            self.exit_code = Some(code);
            Ok(ExitStatus(code))
        }
    }

    impl Drop for ChildProcess {
        fn drop(&mut self) {
            unsafe {
                let _ = TerminateJobObject(self.job.0, 1);
                if self.exit_code.is_none() {
                    let _ = WaitForSingleObject(self.process.0, 5000);
                }
            }
        }
    }

    fn job_object() -> ::windows::core::Result<KernelHandle> {
        let job = unsafe { CreateJobObjectW(None, PCWSTR::null())? };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
        }
        Ok(KernelHandle(job))
    }

    fn inheritable_nul(access: u32) -> ::windows::core::Result<KernelHandle> {
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            bInheritHandle: true.into(),
            ..Default::default()
        };
        let handle = unsafe {
            CreateFileW(
                w!("\\\\.\\NUL"),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                Some(&raw const security),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )?
        };
        Ok(KernelHandle(handle))
    }

    struct AttributeList {
        _buffer: Vec<u8>,
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
    }

    impl AttributeList {
        fn handle_list(handles: &[HANDLE]) -> ::windows::core::Result<Self> {
            let mut size = 0;
            unsafe {
                let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
            }
            let mut buffer = vec![0; size];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
            unsafe {
                InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)?;
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(handles.as_ptr().cast()),
                    size_of_val(handles),
                    None,
                    None,
                )?;
            }
            Ok(Self {
                _buffer: buffer,
                list,
            })
        }
    }

    impl Drop for AttributeList {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.list);
            }
        }
    }

    fn push_quoted(line: &mut Vec<u16>, argument: &OsStr) {
        const BACKSLASH: u16 = b'\\' as u16;
        const QUOTE: u16 = b'"' as u16;
        line.push(QUOTE);
        let mut slashes = 0;
        for unit in argument.encode_wide() {
            if unit == BACKSLASH {
                slashes += 1;
                continue;
            }
            let count = if unit == QUOTE {
                slashes * 2 + 1
            } else {
                slashes
            };
            line.extend(std::iter::repeat_n(BACKSLASH, count));
            slashes = 0;
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(BACKSLASH, slashes * 2));
        line.push(QUOTE);
    }

    fn command_line(program: &OsStr, arguments: &[OsString]) -> Vec<u16> {
        let mut line = Vec::new();
        push_quoted(&mut line, program);
        for argument in arguments {
            line.push(b' ' as u16);
            push_quoted(&mut line, argument);
        }
        line.push(0);
        line
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain([0]).collect()
    }

    fn resolve_program(program: &OsStr) -> OsString {
        if Path::new(program).components().count() != 1 {
            return program.to_os_string();
        }
        let file = wide(program);
        let extension = wide(OsStr::new(".exe"));
        unsafe {
            let needed = SearchPathW(
                PCWSTR::null(),
                PCWSTR(file.as_ptr()),
                PCWSTR(extension.as_ptr()),
                None,
                None,
            );
            if needed == 0 {
                return program.to_os_string();
            }
            let mut found = vec![0; needed as usize];
            let length = SearchPathW(
                PCWSTR::null(),
                PCWSTR(file.as_ptr()),
                PCWSTR(extension.as_ptr()),
                Some(&mut found),
                None,
            ) as usize;
            if length == 0 || length >= found.len() {
                return program.to_os_string();
            }
            found.truncate(length);
            OsString::from_wide(&found)
        }
    }

    fn environment_without(names: &[&str]) -> Vec<u16> {
        let mut variables: Vec<_> = std::env::vars_os()
            .filter(|(key, _)| {
                !names
                    .iter()
                    .any(|name| key.to_string_lossy().eq_ignore_ascii_case(name))
            })
            .collect();
        variables.sort_by_key(|(key, _)| key.to_string_lossy().to_lowercase());
        let mut block = Vec::new();
        for (key, value) in variables {
            block.extend(key.encode_wide());
            block.push(b'=' as u16);
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    fn spawn_isolated(
        program: &OsStr,
        arguments: &[OsString],
        env_remove: &[&str],
    ) -> ::windows::core::Result<ChildProcess> {
        let job = job_object()?;
        let input = inheritable_nul(GENERIC_READ.0)?;
        let output = inheritable_nul(GENERIC_WRITE.0)?;
        let error = inheritable_nul(GENERIC_WRITE.0)?;
        let inherited = [input.0, output.0, error.0];
        let attributes = AttributeList::handle_list(&inherited)?;
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: input.0,
                hStdOutput: output.0,
                hStdError: error.0,
                ..Default::default()
            },
            lpAttributeList: attributes.list,
        };
        let program = resolve_program(program);
        let application = wide(&program);
        let mut command = command_line(&program, arguments);
        let environment = environment_without(env_remove);
        let mut information = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                true,
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                Some(environment.as_ptr().cast()),
                PCWSTR::null(),
                (&raw const startup).cast::<STARTUPINFOW>(),
                &raw mut information,
            )?;
        }
        let process = KernelHandle(information.hProcess);
        let thread = KernelHandle(information.hThread);
        if let Err(error) = unsafe { AssignProcessToJobObject(job.0, process.0) } {
            unsafe {
                let _ = TerminateProcess(process.0, 1);
                let _ = WaitForSingleObject(process.0, 5000);
            }
            return Err(error);
        }
        let child = ChildProcess {
            process,
            thread,
            job,
            id: information.dwProcessId,
            exit_code: None,
        };
        if unsafe { ResumeThread(child.thread.0) } == u32::MAX {
            return Err(Error::from_thread());
        }
        Ok(child)
    }

    pub(crate) struct Electron {
        child: RefCell<ChildProcess>,
        socket: RefCell<TcpStream>,
        lines: mpsc::Receiver<String>,
    }

    impl Electron {
        fn start() -> Self {
            let dir =
                std::env::temp_dir().join(format!("asrs-windows-desktop-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            std::fs::write(dir.join("main.js"), ELECTRON_MAIN).expect("main.js");
            let listener = TcpListener::bind("127.0.0.1:0").expect("port");
            let port = listener.local_addr().expect("port").port();
            let program = electron_binary();
            let mut user_data = OsString::from("--user-data-dir=");
            user_data.push(dir.join("data"));
            let arguments = [
                OsString::from("--force-device-scale-factor=1"),
                user_data,
                dir.join("main.js").into_os_string(),
                OsString::from(port.to_string()),
            ];
            let child = spawn_isolated(program.as_os_str(), &arguments, &["ELECTRON_RUN_AS_NODE"])
                .expect("Electron");
            let (socket, _) = listener.accept().expect("Electron's connection");
            let replies = BufReader::new(socket.try_clone().expect("socket"));
            let (send, lines) = mpsc::channel();
            std::thread::spawn(move || {
                for line in replies.lines().map_while(Result::ok) {
                    if send.send(line).is_err() {
                        return;
                    }
                }
            });
            Electron {
                child: RefCell::new(child),
                socket: RefCell::new(socket),
                lines,
            }
        }

        async fn reply(&self, cx: &mut AsyncApp, prefix: &str) -> String {
            for _ in 0..600 {
                while let Ok(line) = self.lines.try_recv() {
                    if let Some(rest) = line.strip_prefix(prefix) {
                        return rest.to_owned();
                    }
                }
                sleep(cx, 50).await;
            }
            panic!("Electron did not answer {prefix:?}");
        }

        pub(crate) async fn request(
            &self,
            cx: &mut AsyncApp,
            request: &str,
            prefix: &str,
        ) -> String {
            writeln!(self.socket.borrow_mut(), "{request}").expect("request");
            self.reply(cx, prefix).await
        }

        pub(crate) async fn numbers(
            &self,
            cx: &mut AsyncApp,
            request: &str,
            prefix: &str,
        ) -> Vec<f64> {
            let reply = self.request(cx, request, prefix).await;
            let values = json::parse(&reply).expect("json");
            let values = values.as_array().expect("array").iter();
            values.map(|v| v.as_f64().expect("number")).collect()
        }
    }

    impl Drop for Electron {
        fn drop(&mut self) {
            let child = self.child.get_mut();
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub(crate) async fn sleep(cx: &mut AsyncApp, ms: u64) {
        cx.background_executor()
            .timer(Duration::from_millis(ms))
            .await;
    }

    type WheelLog = Rc<RefCell<Vec<(f64, f64)>>>;

    #[derive(Default)]
    struct Blank {
        wheel: WheelLog,
        presses: Rc<Cell<usize>>,
        replacement_enabled: Rc<Cell<bool>>,
        replacement: Rc<RefCell<Vec<Option<usize>>>>,
    }

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            let wheel = self.wheel.clone();
            let presses = self.presses.clone();
            let replacement_enabled = self.replacement_enabled.clone();
            let replacement = self.replacement.clone();
            div()
                .size_full()
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    presses.set(presses.get() + 1);
                    let [x, y] = [event.position.x, event.position.y].map(f32::from);
                    if replacement_enabled.get()
                        && (400.0..600.0).contains(&x)
                        && (120.0..142.0).contains(&y)
                    {
                        open_list_now(window, cx, [400.0, 120.0, 200.0, 22.0], &replacement);
                    }
                })
                .on_scroll(move |event: &ScrollEvent, _, _| {
                    let delta = platform::wheel_delta(event);
                    wheel
                        .borrow_mut()
                        .push((-f64::from(delta.x), -f64::from(delta.y)));
                })
        }
    }

    #[derive(Default)]
    pub(crate) struct Report {
        failed: Vec<String>,
        passed: usize,
        skipped: usize,
    }

    impl Report {
        pub(crate) fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Display) {
            println!("{} {name}: {detail}", if ok { "PASS" } else { "FAIL" });
            if ok {
                self.passed += 1;
            } else {
                self.failed.push(name.to_owned());
            }
        }

        pub(crate) fn skip(&mut self, name: &str, detail: impl std::fmt::Display) {
            println!("SKIP {name}: {detail}");
            self.skipped += 1;
        }

        fn summary(&self) {
            println!(
                "windows desktop: {} passed, {} failed, {} skipped, failures {:?}",
                self.passed,
                self.failed.len(),
                self.skipped,
                self.failed
            );
        }
    }

    fn blank(_: &mut Window, cx: &mut App) -> Entity<Blank> {
        cx.new(|_| Blank::default())
    }

    pub(crate) fn with_window<R>(
        cx: &mut AsyncApp,
        handle: AnyWindowHandle,
        f: impl FnOnce(&mut Window) -> R,
    ) -> R {
        cx.update(|cx| handle.update(cx, |_, window, _| f(window)))
            .expect("window")
    }

    pub(crate) fn handle_of(cx: &mut AsyncApp, id: WindowId) -> AnyWindowHandle {
        cx.update(|cx| Windows::handle(cx, id)).expect("handle")
    }

    fn electron_options(kind: WindowKind, options: &WindowOptions) -> String {
        let entries = options.electron_entries().into_iter().filter_map(|(k, v)| {
            let json = match v {
                OptionValue::Undefined => return None,
                OptionValue::Bool(b) => Json::Bool(b),
                OptionValue::Number(n) => Json::Number(n),
                OptionValue::String(s) => Json::string(s),
                OptionValue::Window(_) => Json::Bool(true),
            };
            Some((k, json))
        });
        Json::object([
            ("op", Json::string("open")),
            ("hub", Json::Bool(kind == WindowKind::Hub)),
            ("options", Json::object(entries)),
        ])
        .to_compact()
    }

    const KINDS: [WindowKind; 11] = [
        WindowKind::Hub,
        WindowKind::Satellite,
        WindowKind::EditRange,
        WindowKind::EditFov,
        WindowKind::UnitConversion,
        WindowKind::RenameTab,
        WindowKind::Export,
        WindowKind::SourceListHelp,
        WindowKind::Preferences,
        WindowKind::Download,
        WindowKind::Licenses,
    ];

    /// Where Electron's parent window is, which is as large as ours.
    const PARENT: (f64, f64) = (60.0, 420.0);

    const SATELLITE: Rect = Rect {
        x: 160.0,
        y: 160.0,
        width: 900.0,
        height: 500.0,
    };

    fn open_kind(cx: &mut App, kind: WindowKind, parent: WindowId) -> (WindowId, WindowOptions) {
        let mut manager = asrs_services::window_manager::WindowManager::new();
        let (model_parent, _) = manager.create_hub(None);
        if let Some(bounds) = Windows::manager(cx).bounds(parent) {
            manager.set_bounds(model_parent, bounds);
            manager.focus(model_parent);
        }
        let new = |opened| match opened {
            asrs_services::window_manager::Opened::New(_, options) => options,
            asrs_services::window_manager::Opened::Focus(_) => panic!("already open"),
        };
        let only = |opened: asrs_ui::gpui::Result<Option<(WindowId, Entity<Blank>)>>| {
            opened.expect("open").expect("new").0
        };
        match kind {
            WindowKind::Hub => (
                windows::open_hub(cx, None, blank).expect("open").0,
                manager.create_hub(None).1,
            ),
            WindowKind::Satellite => (
                windows::open_satellite(cx, "s", SatellitePlacement::Saved(SATELLITE), blank)
                    .expect("open")
                    .0,
                manager
                    .create_satellite("s", SatellitePlacement::Saved(SATELLITE))
                    .1,
            ),
            WindowKind::SourceListHelp => (
                windows::open_source_list_help(cx, parent, blank)
                    .expect("open")
                    .0,
                manager.open_source_list_help(model_parent).1,
            ),
            WindowKind::Preferences => (
                only(windows::open_preferences(cx, parent, blank)),
                new(manager.open_preferences(model_parent)),
            ),
            WindowKind::Download => (
                only(windows::open_download(cx, parent, blank)),
                new(manager.open_download(model_parent)),
            ),
            WindowKind::Licenses => (
                only(windows::open_licenses(cx, parent, blank)),
                new(manager.open_licenses(model_parent)),
            ),
            kind => (
                windows::open_modal(cx, kind, parent, blank)
                    .expect("open")
                    .0,
                manager.create_modal(kind, model_parent).1,
            ),
        }
    }

    async fn sizes(cx: &mut AsyncApp, electron: &Electron, report: &mut Report, parent: WindowId) {
        for kind in KINDS {
            let (id, options) = cx.update(|cx| open_kind(cx, kind, parent));
            let name = format!("{kind:?} {}x{}", options.width, options.height);
            let handle = handle_of(cx, id);
            sleep(cx, 1200).await;
            let ours = with_window(cx, handle, |w| probe::content_size(w)).expect("content size");
            let bounds = with_window(cx, handle, |w| platform::window_bounds(w)).expect("bounds");
            let number = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
            let hints = with_window(cx, handle, |w| probe::size_hints(w, number)).expect("hints");
            let backdrop = probe::backdrop_type(number);
            let theirs = electron
                .numbers(cx, &electron_options(kind, &options), "open ")
                .await;
            let number = theirs[0] as u32;
            let their_hints =
                with_window(cx, handle, |w| probe::size_hints(w, number)).expect("hints");
            report.check(
                &format!("{name} content size"),
                ours == (theirs[1], theirs[2]),
                format!("ours {ours:?}, Electron {:?}", &theirs[1..3]),
            );
            let mut bounds = [bounds.0, bounds.1, bounds.2, bounds.3];
            if options.modal {
                let parent = cx.update(|cx| Windows::manager(cx).bounds(parent));
                let parent = parent.expect("the parent's bounds");
                bounds[0] += PARENT.0 - parent.x;
                bounds[1] += PARENT.1 - parent.y;
            }
            report.check(
                &format!("{name} bounds"),
                bounds == theirs[3..7],
                format!("ours {bounds:?}, Electron {:?}", &theirs[3..7]),
            );
            let frame = |window: u32| {
                let [window, client] = probe::rects(window).expect("rects");
                let side = |r: [i32; 4], i: usize| r[i + 2] - r[i];
                [0, 1].map(|i| side(window, i) - side(client, i))
            };
            let ours = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
            let content = |min: Option<(i32, i32)>, frame: [i32; 2]| {
                min.map(|(w, h)| (w - frame[0], h - frame[1]))
            };
            let limited = options.min_width.is_some() || options.max_width.is_some();
            if limited {
                let mine = content(hints.min, frame(ours));
                let other = content(their_hints.min, frame(number));
                report.check(
                    &format!("{name} minimum content size"),
                    mine == other,
                    format!("ours {mine:?}, Electron {other:?}"),
                );
            }
            report.check(
                &format!("{name} WS_EX_TOPMOST"),
                hints.above == their_hints.above && hints.above == options.always_on_top,
                format!("ours {}, Electron {}", hints.above, their_hints.above),
            );
            if kind == WindowKind::Hub {
                report.check(
                    "the hub's backdrop type",
                    backdrop == Some(3),
                    format!("{backdrop:?}"),
                );
            }
            electron.request(cx, r#"{"op":"close"}"#, "closed").await;
            cx.update(|cx| windows::close(cx, id));
            sleep(cx, 400).await;
        }
    }

    async fn aspects(cx: &mut AsyncApp, electron: &Electron, report: &mut Report) {
        const RATIOS: [(f64, bool); 7] = [
            (1.0, true),
            (5.0, true),
            (0.5, true),
            (16.0 / 9.0, true),
            (16.0 / 9.0, false),
            (0.0, false),
            (1.3333, true),
        ];
        let rect = Rect {
            x: 160.0,
            y: 160.0,
            width: 300.0,
            height: 160.0,
        };
        let opened = cx
            .update(|cx| windows::open_satellite(cx, "a", SatellitePlacement::Saved(rect), blank));
        let (id, _) = opened.expect("open window");
        let handle = handle_of(cx, id);
        sleep(cx, 800).await;
        let number = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
        let request = r#"{"op":"open","options":{"x":160,"y":160,"width":300,"height":160,"minWidth":200,"minHeight":100,"resizable":true}}"#;
        let theirs = electron.numbers(cx, request, "open ").await[0] as u32;
        for (ratio, lock) in RATIOS {
            let content =
                with_window(cx, handle, |w| probe::content_size(w)).expect("content size");
            let (width, height) = match ratio {
                0.0 => (0.0, 0.0),
                _ => main_process::content_size(content, ratio).expect("a size"),
            };
            let message = (ratio != 0.0).then_some(ratio);
            cx.update(|cx| main_process::set_aspect_ratio(cx, id, message, lock));
            let request = format!(r#"{{"op":"aspect","step":[{ratio},{lock},{width},{height}]}}"#);
            let size = electron.numbers(cx, &request, "aspect ").await;
            sleep(cx, 500).await;
            let ours = with_window(cx, handle, |w| probe::content_size(w)).expect("content size");
            report.check(
                &format!("satellite ratio {ratio} lock {lock} content"),
                [ours.0, ours.1] == size[..],
                format!("ours {ours:?}, Electron {size:?}"),
            );
            let mut answers = Vec::new();
            for edge in 1..=8 {
                let dragged = [160, 160, 160 + 431, 160 + 277];
                answers.push((
                    edge,
                    probe::sizing(number, edge, dragged),
                    probe::sizing(theirs, edge, dragged),
                ));
            }
            let differing: Vec<_> = answers.iter().filter(|(_, a, b)| a != b).collect();
            report.check(
                &format!("satellite ratio {ratio} lock {lock} live resize"),
                differing.is_empty(),
                format!("(edge, ours, Electron) {differing:?}"),
            );
        }
        let mut ours = vec![cx.update(|cx| Windows::is_visible(cx, id))];
        with_window(cx, handle, |w| w.minimize_window());
        sleep(cx, 1200).await;
        ours.push(cx.update(|cx| Windows::is_visible(cx, id)));
        let reply = electron
            .request(cx, r#"{"op":"visible"}"#, "visible ")
            .await;
        report.check(
            "isVisible() shown and minimized",
            reply == format!("[{},{}]", ours[0], ours[1]),
            format!("ours {ours:?}, Electron {reply}"),
        );
        electron.request(cx, r#"{"op":"close"}"#, "closed").await;
        cx.update(|cx| windows::close(cx, id));
        sleep(cx, 400).await;
    }

    /// `getContentSize()` and `getBounds()` through every window state, which `state.json` gets.
    async fn states(cx: &mut AsyncApp, electron: &Electron, report: &mut Report) {
        const STEPS: [&str; 8] = [
            "minimize",
            "restore",
            "maximize",
            "minimize",
            "restore",
            "unmaximize",
            "minimize",
            "restore",
        ];
        for kind in [WindowKind::Hub, WindowKind::Satellite] {
            let hub = kind == WindowKind::Hub;
            let rect = Rect {
                x: 160.0,
                y: 160.0,
                width: if hub { 800.0 } else { 200.0 },
                height: if hub { 400.0 } else { 100.0 },
            };
            let opened = cx.update(|cx| match kind {
                WindowKind::Hub => windows::open_hub(cx, Some(rect), blank),
                _ => windows::open_satellite(cx, "m", SatellitePlacement::Saved(rect), blank),
            });
            let id = opened.expect("open window").0;
            let handle = handle_of(cx, id);
            sleep(cx, 1200).await;
            let number = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
            let request = format!(
                r#"{{"op":"open","hub":{hub},"options":{{"x":160,"y":160,"width":{},"height":{},"minWidth":{},"minHeight":{},"resizable":true}}}}"#,
                rect.width, rect.height, rect.width, rect.height
            );
            electron.numbers(cx, &request, "open ").await;
            for (step, to) in STEPS.into_iter().enumerate() {
                probe::show_window(number, to);
                let request = format!(r#"{{"op":"state","to":"{to}"}}"#);
                let theirs = electron.numbers(cx, &request, "state ").await;
                let content =
                    with_window(cx, handle, |w| probe::content_size(w)).expect("content size");
                let bounds = cx
                    .update(|cx| Windows::manager(cx).bounds(id))
                    .expect("bounds");
                let ours = [
                    content.0,
                    content.1,
                    bounds.x,
                    bounds.y,
                    bounds.width,
                    bounds.height,
                ];
                report.check(
                    &format!("{kind:?} state {step} {to}"),
                    ours == theirs[..],
                    format!("ours {ours:?}, Electron {theirs:?}"),
                );
            }
            electron.request(cx, r#"{"op":"close"}"#, "closed").await;
            cx.update(|cx| windows::close(cx, id));
            sleep(cx, 400).await;
        }
    }

    async fn wheel(cx: &mut AsyncApp, electron: &Electron, report: &mut Report) {
        const UNITS: [[i32; 2]; 9] = [
            [120, 0],
            [-120, 0],
            [-360, 0],
            [40, 0],
            [-40, 0],
            [-80, 0],
            [0, 120],
            [0, -120],
            [0, 40],
        ];
        let rect = Rect {
            x: 2200.0,
            y: 200.0,
            width: 400.0,
            height: 300.0,
        };
        let opened = cx
            .update(|cx| windows::open_satellite(cx, "w", SatellitePlacement::Saved(rect), blank));
        let (id, view) = opened.expect("open window");
        let handle = handle_of(cx, id);
        let log = cx.update(|cx| view.read(cx).wheel.clone());
        let request = r#"{"op":"open","options":{"x":2200,"y":700,"width":400,"height":300}}"#;
        let opened = electron.numbers(cx, request, "open ").await;
        let theirs = (opened[3] + 200.0, opened[4] + 150.0);
        electron
            .request(cx, r#"{"op":"wheel"}"#, "wheel ready")
            .await;
        let (x, y, w, h) = with_window(cx, handle, |w| platform::window_bounds(w)).expect("bounds");
        for (x, y) in [(x + w / 2.0, y + h / 2.0), theirs] {
            probe::post_mouse(MouseAction::Drag, x - 3.0, y);
            sleep(cx, 200).await;
            for delta in UNITS {
                probe::post_wheel_at(
                    x,
                    y,
                    &WheelSample {
                        delta,
                        ..WheelSample::default()
                    },
                );
                sleep(cx, 700).await;
            }
        }
        let reply = electron.request(cx, r#"{"op":"wheels"}"#, "wheels ").await;
        let dom = json::parse(&reply).expect("json");
        let number = |v: &Json, i: usize| v.as_array().expect("event")[i].as_f64().expect("number");
        let ours = log.borrow().clone();
        let events: Vec<(f64, f64)> = dom
            .as_array()
            .expect("events")
            .iter()
            .map(|e| (number(e, 0) + 0.0, number(e, 1) + 0.0))
            .collect();
        let plain: Vec<(f64, f64)> = ours.iter().map(|(x, y)| (x + 0.0, y + 0.0)).collect();
        report.check(
            "wheel notches and 40 units",
            !plain.is_empty() && plain == events,
            format!("ours {plain:?}, Chromium {events:?}"),
        );
        electron.request(cx, r#"{"op":"close"}"#, "closed").await;
        cx.update(|cx| windows::close(cx, id));
        sleep(cx, 400).await;
    }

    fn menu() -> PopupMenu {
        let inner = PopupMenu::new()
            .entry(PopupEntry::new("Inner"))
            .entry(PopupEntry::new("Inner two"));
        PopupMenu::new()
            .entry(PopupEntry::new("First"))
            .entry(PopupEntry::new("Disabled").enabled(false))
            .separator()
            .entry(PopupEntry::new("More").submenu(inner))
            .entry(PopupEntry::new("Last"))
    }

    const ESCAPE: u32 = 0x1b;
    const DOWN: u32 = 0x28;
    const RETURN: u32 = 0x0d;
    const CONTROL: u32 = 0x11;
    const SHIFT: u32 = 0x10;
    const LETTER: u32 = 0x41;

    fn rich_menu() -> PopupMenu {
        menu()
            .entry(
                PopupEntry::new("&Open\u{2026}")
                    .shortcut("Ctrl+O")
                    .checked(true),
            )
            .entry(PopupEntry::new("Red").swatch([0xd0, 0x20, 0x18]))
    }

    async fn menus(cx: &mut AsyncApp, report: &mut Report, hub: WindowId) {
        let rich = rich_menu();
        let read = probe::native_menu_roundtrip(&rich);
        report.check(
            "the native menu reads back as it was built",
            read.as_ref() == Some(&rich),
            format!("{read:?}"),
        );
        let handle = handle_of(cx, hub);
        with_window(cx, handle, |w| w.activate_window());
        sleep(cx, 800).await;
        let number = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
        let [_, client] = probe::rects(number).expect("rects");
        let (x, y) = (f64::from(client[0]), f64::from(client[1]));
        let closed: Rc<RefCell<Vec<Option<MenuPath>>>> = Rc::default();
        let names = [
            "a click chooses an entry",
            "a click on a disabled entry chooses nothing until Escape closes the menu",
            "a click outside closes the menu",
            "keys drive the menu",
            "a submenu takes keys",
            "closePopup",
        ];
        for (index, name) in names.into_iter().enumerate() {
            let sink = closed.clone();
            cx.update(|cx| {
                handle.update(cx, |_, window, cx| {
                    platform::popup_menu(window, cx, menu(), 100, 120, move |path, _| {
                        sink.borrow_mut().push(path);
                    });
                })
            })
            .expect("window");
            sleep(cx, 900).await;
            let frames = probe::menu_window_frames();
            let Some(frame) = frames.first().copied() else {
                report.check(&format!("{name}: opens"), false, "no menu window");
                continue;
            };
            let at = frame.x == x + 100.0 && frame.y == y + 120.0;
            report.check(
                &format!("{name}: opens at its position"),
                at,
                format!("{frame:?}"),
            );
            let row = frame.height / 5.0;
            let want = match index {
                0 => {
                    click(cx, (frame.x + 40.0, frame.y + row / 2.0)).await;
                    Some(vec![0])
                }
                1 => {
                    click(cx, (frame.x + 40.0, frame.y + 1.6 * row)).await;
                    let open = !probe::menu_window_frames().is_empty();
                    report.check("a disabled entry keeps the menu open", open, "");
                    probe::post_keys(&[ESCAPE]);
                    None
                }
                2 => {
                    click(cx, (x + 700.0, y + 450.0)).await;
                    None
                }
                3 => {
                    for key in [DOWN, DOWN, DOWN, DOWN, RETURN] {
                        probe::post_keys(&[key]);
                        sleep(cx, 200).await;
                    }
                    Some(vec![4])
                }
                4 => {
                    for key in [DOWN, DOWN, DOWN, RETURN, DOWN, RETURN] {
                        probe::post_keys(&[key]);
                        sleep(cx, 300).await;
                    }
                    Some(vec![3, 1])
                }
                _ => {
                    with_window(cx, handle, |w| platform::close_popup_menu(w));
                    None
                }
            };
            sleep(cx, 900).await;
            let left = probe::menu_window_frames().len();
            let got = closed.take();
            report.check(
                name,
                got == [want] && left == 0,
                format!("{got:?}, {left} menus left"),
            );
        }
    }

    /// The accelerator table of the hidden menu bar, on real keys.
    async fn accelerators(cx: &mut AsyncApp, report: &mut Report, hub: WindowId) {
        let cases: [(&str, &[u32]); 4] = [
            ("CommandOrControl+Plus", &[CONTROL, SHIFT, 0xbb]),
            ("CmdOrCtrl+Shift+O", &[CONTROL, SHIFT, 'O' as u32]),
            ("CmdOrCtrl+,", &[CONTROL, 0xbc]),
            ("F11", &[0x7a]),
        ];
        let table = cases
            .iter()
            .enumerate()
            .map(|(i, (accelerator, _))| {
                let parsed =
                    Accelerator::parse(accelerator, Platform::Windows).expect("accelerator");
                (parsed.gpui_keystroke().expect("keystroke"), vec![i])
            })
            .collect();
        let seen: Rc<RefCell<Vec<MenuPath>>> = Rc::default();
        let sink = seen.clone();
        cx.update(|cx| {
            asrs_ui::menu::install_accelerators(cx, table, move |path, _, _| {
                sink.borrow_mut().push(path);
            });
        });
        let handle = handle_of(cx, hub);
        with_window(cx, handle, |w| w.activate_window());
        sleep(cx, 600).await;
        for (i, (accelerator, keys)) in cases.iter().enumerate() {
            probe::post_keys(keys);
            sleep(cx, 400).await;
            let got = seen.take();
            report.check(
                &format!("accelerator {accelerator}"),
                got == [vec![i]],
                format!("{got:?}"),
            );
        }
    }

    async fn click(cx: &mut AsyncApp, (x, y): (f64, f64)) {
        for action in [MouseAction::Drag, MouseAction::Down, MouseAction::Up] {
            probe::post_mouse(action, x, y);
            sleep(cx, 250).await;
        }
    }

    /// The window's premultiplied pixels as a capture has them.
    fn straight(width: u32, height: u32, pixels: &[u8]) -> Rgba {
        let mut data = pixels.to_vec();
        for pixel in data.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            if alpha != 0 && alpha != 255 {
                for c in &mut pixel[..3] {
                    *c = ((u32::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Rgba {
            width,
            height,
            data,
        }
    }

    /// Leaves two differing images in the temp folder as PPM, for whoever looks at them.
    fn dump(name: &str, mine: &Rgb, other: &Rgb) {
        let dir = std::env::temp_dir().join("asrs-captions");
        std::fs::create_dir_all(&dir).expect("temp dir");
        for (side, image) in [("ours", mine), ("other", other)] {
            let mut ppm = format!("P6 {} {} 255\n", image.width, image.height).into_bytes();
            ppm.extend(image.data.iter().flatten());
            let name = name.replace([' ', ','], "-");
            std::fs::write(dir.join(format!("{name}-{side}.ppm")), ppm).expect("ppm");
        }
    }

    const STRIP: (i32, i32) = (140, 38);

    /// The screen's pixels over the caption buttons of a window's content, less the row and
    /// column of the border DWM draws around a window that is not maximized.
    fn strip(number: u32, maximized: bool) -> Rgb {
        let [_, client] = probe::rects(number).expect("rects");
        let border = i32::from(!maximized);
        let (width, height) = (STRIP.0 - border, STRIP.1 - border);
        let x = client[2] - STRIP.0;
        let image = probe::screen_image(x, client[1] + border, width, height).expect("screen");
        let image = Rgba {
            width: image.width,
            height: image.height,
            data: image.rgba,
        };
        pixel::composite(&image, [0, 0, 0])
    }

    /// The hub's caption buttons on screen, under the real pointer, beside Electron's.
    async fn captions(cx: &mut AsyncApp, electron: &Electron, report: &mut Report) {
        let rect =
            r#"{"op":"open","hub":true,"options":{"x":200,"y":150,"width":1100,"height":650}}"#;
        let theirs = electron.numbers(cx, rect, "open ").await[0] as u32;
        let dir = std::env::temp_dir().join(format!("asrs-captions-{}", std::process::id()));
        cx.update(|cx| cx.set_global(ThemeSource::Light));
        let opened = cx.update(|cx| {
            windows::open_hub(cx, None, |window, cx| {
                let boot = fresh_boot(&dir);
                HubEntityHost::open_with(window, false, boot, None, cx)
            })
        });
        let id = opened.expect("hub").0;
        let handle = handle_of(cx, id);
        let ours = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
        sleep(cx, 4000).await;
        let mut shots: Vec<Vec<(String, Rgb)>> = Vec::new();
        for (window, mine) in [(ours, true), (theirs, false)] {
            if mine {
                with_window(cx, handle, |w| w.activate_window());
            } else {
                electron.request(cx, r#"{"op":"focus"}"#, "focused").await;
            }
            sleep(cx, 1000).await;
            let mut list = Vec::new();
            for maximized in [false, true] {
                // WARP takes over a second for a maximized frame in a debug build.
                let settle = if maximized { 4000 } else { 900 };
                if maximized {
                    let [_, client] = probe::rects(window).expect("rects");
                    click(cx, (f64::from(client[2] - 70), f64::from(client[1] + 32))).await;
                    sleep(cx, 4000).await;
                }
                let [_, client] = probe::rects(window).expect("rects");
                let at = |dx: i32, y: i32| (f64::from(client[2] - dx), f64::from(client[1] + y));
                let away = at(400, 300);
                for (name, dx) in [
                    ("rest", 0),
                    ("minimize", 115),
                    ("maximize", 70),
                    ("close", 24),
                ] {
                    if dx == 0 {
                        probe::post_mouse(MouseAction::Drag, away.0, away.1);
                        sleep(cx, settle).await;
                        list.push((
                            format!("{name}, maximized {maximized}"),
                            strip(window, maximized),
                        ));
                        continue;
                    }
                    let (x, y) = at(dx, 32);
                    probe::post_mouse(MouseAction::Drag, x, y);
                    sleep(cx, settle).await;
                    list.push((
                        format!("{name} hovered, maximized {maximized}"),
                        strip(window, maximized),
                    ));
                    probe::post_mouse(MouseAction::Down, x, y);
                    sleep(cx, settle).await;
                    list.push((
                        format!("{name} pressed, maximized {maximized}"),
                        strip(window, maximized),
                    ));
                    probe::post_mouse(MouseAction::Drag, away.0, away.1);
                    sleep(cx, settle).await;
                    let dragged = format!("{name} dragged off, maximized {maximized}");
                    list.push((dragged, strip(window, maximized)));
                    probe::post_mouse(MouseAction::Up, away.0, away.1);
                    sleep(cx, 400).await;
                }
            }
            if mine {
                with_window(cx, handle, |w| w.minimize_window());
                sleep(cx, 1500).await;
            }
            shots.push(list);
        }
        electron.request(cx, r#"{"op":"close"}"#, "closed").await;
        for ((name, mine), (_, other)) in shots[0].iter().zip(&shots[1]) {
            let compared = pixel::compare(mine, other, [0, 0, 0]);
            let (width, height) = (mine.width as usize, mine.height as usize);
            let (ok, detail) = match compared {
                Ok(compared) => {
                    let differing = compared.mask.iter().filter(|d| **d).count();
                    let blob = pixel::max_blob(&compared.mask, width, height);
                    if blob > 0 {
                        dump(name, mine, other);
                    }
                    let rate = 100.0 * differing as f64 / compared.mask.len() as f64;
                    let detail = format!("{differing} px differ ({rate:.3} %), blob {blob}");
                    (rate <= 0.2 && blob <= 64, detail)
                }
                Err(e) => (false, e),
            };
            report.check(&format!("caption buttons, {name}"), ok, detail);
        }
        with_window(cx, handle, |w| w.activate_window());
        sleep(cx, 4000).await;
        let [_, client] = probe::rects(ours).expect("rects");
        let at = |dx: i32| (f64::from(client[2] - dx), f64::from(client[1] + 32));
        let maximized = with_window(cx, handle, |w| w.is_maximized());
        report.check("the maximize button maximizes", maximized, "");
        click(cx, at(70)).await;
        sleep(cx, 1500).await;
        let restored = !with_window(cx, handle, |w| w.is_maximized());
        report.check("the maximize button restores", restored, "");
        let [_, client] = probe::rects(ours).expect("rects");
        let at = |dx: i32| (f64::from(client[2] - dx), f64::from(client[1] + 32));
        let dragged = at(500);
        for (action, (x, y)) in [
            (MouseAction::Drag, dragged),
            (MouseAction::Down, dragged),
            (MouseAction::Drag, (dragged.0 + 20.0, dragged.1 + 20.0)),
            (MouseAction::Drag, (dragged.0 + 60.0, dragged.1 + 40.0)),
            (MouseAction::Up, (dragged.0 + 60.0, dragged.1 + 40.0)),
        ] {
            probe::post_mouse(action, x, y);
            sleep(cx, 400).await;
        }
        let [_, moved] = probe::rects(ours).expect("rects");
        report.check(
            "the title bar drags the window",
            [moved[0] - client[0], moved[1] - client[1]] == [60, 40],
            format!("{client:?} to {moved:?}"),
        );
        let at = |dx: i32| (f64::from(moved[2] - dx), f64::from(moved[1] + 32));
        click(cx, at(115)).await;
        sleep(cx, 1500).await;
        let hidden = !cx.update(|cx| Windows::is_visible(cx, id));
        report.check("the minimize button minimizes", hidden, "");
        with_window(cx, handle, |w| w.activate_window());
        sleep(cx, 1500).await;
        let [_, client] = probe::rects(ours).expect("rects");
        click(cx, (f64::from(client[2] - 24), f64::from(client[1] + 32))).await;
        sleep(cx, 1500).await;
        let closed = cx.update(|cx| Windows::handle(cx, id).is_none());
        report.check("the close button closes", closed, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn list_menu() -> SelectMenu {
        let items = (0..30).map(|i| SelectMenuItem {
            label: format!("Option {i}"),
            kind: SelectMenuItemKind::Option,
            enabled: true,
            tool_tip: String::new(),
        });
        SelectMenu {
            items: items.collect(),
            font_size: 13.0,
            font: asrs_ui::input::style::CONTROL_FONT,
            selected: Some(10),
            right_aligned: false,
        }
    }

    fn open_list_now(
        window: &mut Window,
        cx: &mut App,
        at: [f64; 4],
        chosen: &Rc<RefCell<Vec<Option<usize>>>>,
    ) {
        let sink = chosen.clone();
        platform::select_popup(window, cx, list_menu(), at, move |row, _| {
            sink.borrow_mut().push(row);
        });
    }

    fn open_list(
        cx: &mut AsyncApp,
        handle: AnyWindowHandle,
        chosen: &Rc<RefCell<Vec<Option<usize>>>>,
    ) {
        let chosen = chosen.clone();
        cx.update(|cx| {
            handle.update(cx, |_, window, cx| {
                open_list_now(window, cx, [100.0, 120.0, 200.0, 22.0], &chosen);
            })
        })
        .expect("window");
    }

    /// Whether Electron's window keeps the activation, and is never blurred, while its select's
    /// list is open.
    async fn electron_list(cx: &mut AsyncApp, electron: &Electron) -> (bool, usize) {
        let opened = electron.numbers(cx, r#"{"op":"select"}"#, "select ").await;
        let number = opened[0] as u32;
        let [_, client] = probe::rects(number).expect("rects");
        click(
            cx,
            (f64::from(client[0]) + 120.0, f64::from(client[1]) + 31.0),
        )
        .await;
        sleep(cx, 1000).await;
        let kept = probe::foreground_window() == Some(number);
        let blurs = electron.numbers(cx, r#"{"op":"blurs"}"#, "blurs ").await;
        probe::post_keys(&[ESCAPE]);
        sleep(cx, 400).await;
        electron.request(cx, r#"{"op":"close"}"#, "closed").await;
        (kept, blurs[0] as usize)
    }

    /// The drawn select list: below its control, with keys, closed by a press outside, which the
    /// window still gets, and the window keeping the activation while it is open, as Electron's
    /// does.
    async fn lists(
        cx: &mut AsyncApp,
        electron: &Electron,
        report: &mut Report,
        (hub, view): (WindowId, &Entity<Blank>),
    ) {
        let (electron_kept, electron_blurs) = electron_list(cx, electron).await;
        report.check(
            "select list: Electron's window keeps the activation",
            electron_kept && electron_blurs == 0,
            format!("foreground {electron_kept}, {electron_blurs} blur events"),
        );
        let handle = handle_of(cx, hub);
        with_window(cx, handle, |w| w.activate_window());
        sleep(cx, 800).await;
        let others = cx.update(|cx| cx.windows().len());
        let number = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
        let [_, client] = probe::rects(number).expect("rects");
        let (x, y) = (f64::from(client[0]), f64::from(client[1]));
        let chosen = cx.update(|cx| view.read(cx).replacement.clone());
        for (name, keys, want) in [
            ("keys choose an option", &[DOWN, DOWN, RETURN][..], Some(12)),
            (
                "Escape keeps what keys chose",
                &[DOWN, ESCAPE][..],
                Some(11),
            ),
            ("a press outside chooses nothing", &[][..], None),
        ] {
            open_list(cx, handle, &chosen);
            sleep(cx, 1500).await;
            let windows = cx.update(|cx| cx.windows());
            let list = windows.into_iter().find(|w| *w != handle);
            let open = cx.update(|cx| cx.windows().len()) == others + 1;
            report.check(&format!("select list, {name}: opens"), open, "");
            let active = with_window(cx, handle, |w| w.is_window_active());
            let kept = probe::foreground_window() == Some(number);
            report.check(
                &format!("select list, {name}: the window keeps the activation"),
                active && kept,
                format!("active {active}, foreground {kept}"),
            );
            if let Some(list) = list.filter(|_| others == 1) {
                let bounds = with_window(cx, list, |w| platform::window_bounds(w));
                let placed =
                    bounds.is_some_and(|b| (b.0, b.1, b.2) == (x + 100.0, y + 142.0, 200.0));
                report.check(
                    &format!("select list, {name}: opens below its control"),
                    placed,
                    format!("{bounds:?}"),
                );
            }
            for key in keys {
                probe::post_keys(&[*key]);
                sleep(cx, 400).await;
            }
            let presses = cx.update(|cx| view.read(cx).presses.get());
            if keys.is_empty() {
                click(cx, (x + 700.0, y + 500.0)).await;
            }
            sleep(cx, 1000).await;
            let got = chosen.take();
            let left = cx.update(|cx| cx.windows().len());
            if keys.is_empty() {
                let pressed = cx.update(|cx| view.read(cx).presses.get()) - presses;
                report.check(
                    "select list, a press outside: the window gets it too",
                    pressed == 1,
                    format!("{pressed} presses"),
                );
            }
            report.check(
                &format!("select list, {name}"),
                got == [want] && left == others,
                format!("{got:?}, {left} windows left of {others}"),
            );
        }
        cx.update(|cx| view.update(cx, |view, _| view.replacement_enabled.set(true)));
        open_list(cx, handle, &chosen);
        sleep(cx, 1500).await;
        click(cx, (x + 410.0, y + 131.0)).await;
        sleep(cx, 1000).await;
        cx.update(|cx| view.update(cx, |view, _| view.replacement_enabled.set(false)));
        let left = cx.update(|cx| cx.windows().len());
        report.check(
            "select list, a press on another select leaves the new list open",
            left == others + 1,
            format!("{left} windows left of {}", others + 1),
        );
        probe::post_keys(&[ESCAPE]);
        sleep(cx, 1000).await;
        let got = chosen.take();
        let left = cx.update(|cx| cx.windows().len());
        report.check(
            "select list, a press on another select cancels the replaced list",
            got == [None, None] && left == others,
            format!("{got:?}, {left} windows left of {others}"),
        );
        let rect = Rect {
            x: 2200.0,
            y: 200.0,
            width: 400.0,
            height: 300.0,
        };
        let opened = cx
            .update(|cx| windows::open_satellite(cx, "l", SatellitePlacement::Saved(rect), blank));
        let other = opened.expect("open window").0;
        let satellite = handle_of(cx, other);
        sleep(cx, 1200).await;
        with_window(cx, handle, |w| w.activate_window());
        sleep(cx, 800).await;
        open_list(cx, handle, &chosen);
        sleep(cx, 1500).await;
        click(cx, (rect.x + 200.0, rect.y + 150.0)).await;
        sleep(cx, 1000).await;
        let got = chosen.take();
        let active = [satellite, handle].map(|h| with_window(cx, h, |w| w.is_window_active()));
        report.check(
            "select list, a press in another window leaves the focus there",
            got == [None] && active == [true, false],
            format!("{got:?}, satellite and hub active {active:?}"),
        );
        cx.update(|cx| windows::close(cx, other));
        sleep(cx, 400).await;
    }

    const TOOLTIP_TITLE: &str = "Close tab";

    struct Titled;

    impl Render for Titled {
        fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            tooltip::titled(TOOLTIP_TITLE, div().size_full().bg(rgb(0x000000)))
        }
    }

    /// Moves the pointer from left of a window's content into its middle, as a hover does.
    async fn hover(cx: &mut AsyncApp, [left, top, right, bottom]: [i32; 4]) -> (f64, f64) {
        let at = (f64::from(left + right) / 2.0, f64::from(top + bottom) / 2.0);
        let start = f64::from(left) - 40.0;
        for step in 0..=10 {
            let x = start + (at.0 - start) * f64::from(step) / 10.0;
            probe::post_mouse(MouseAction::Drag, x, at.1);
            sleep(cx, 40).await;
        }
        at
    }

    async fn new_top_level(
        cx: &mut AsyncApp,
        process: u32,
        before: &[TopLevel],
    ) -> Option<TopLevel> {
        for _ in 0..80 {
            let found = probe::top_levels(process)
                .into_iter()
                .find(|w| before.iter().all(|b| b.number != w.number));
            if found.is_some() {
                return found;
            }
            sleep(cx, 50).await;
        }
        None
    }

    /// The share of a tooltip's inside, within its 1 px border, that is its white background, and
    /// whether any of it is darker, as its text is.
    fn tooltip_pixels(image: &WindowImage) -> (f64, bool) {
        let (mut white, mut dark, mut all) = (0usize, false, 0usize);
        for y in 2..image.height.saturating_sub(2) {
            for x in 2..image.width.saturating_sub(2) {
                let [r, g, b, _] = image.pixel(x, y);
                let level = (u32::from(r) + u32::from(g) + u32::from(b)) / 3;
                all += 1;
                if level >= 250 {
                    white += 1;
                } else if level < 200 {
                    dark = true;
                }
            }
        }
        (white as f64 / all.max(1) as f64, dark)
    }

    /// A hovered window's tooltip: its window, its pixels once it has settled, the window with the
    /// activation while it shows, and whether a tooltip shows after a Shift press, after the
    /// pointer then moves on, after an A, after another move, and after the pointer leaves.
    struct Seen {
        tip: TopLevel,
        image: Option<WindowImage>,
        foreground: Option<u32>,
        after: Vec<bool>,
    }

    fn tip_shown(process: u32, before: &[TopLevel]) -> bool {
        probe::top_levels(process)
            .iter()
            .any(|w| before.iter().all(|b| b.number != w.number))
    }

    async fn seen(
        cx: &mut AsyncApp,
        process: u32,
        before: &[TopLevel],
        tip: TopLevel,
        (x, y): (f64, f64),
        left: i32,
    ) -> Seen {
        sleep(cx, 400).await;
        let [l, t, r, b] = tip.rects[0];
        let image = probe::screen_image(l, t, r - l, b - t);
        let foreground = probe::foreground_window();
        let mut after = Vec::new();
        for (i, key) in [SHIFT, LETTER].into_iter().enumerate() {
            probe::post_keys(&[key]);
            sleep(cx, 700).await;
            after.push(tip_shown(process, before));
            probe::post_mouse(MouseAction::Drag, x + 3.0 * (i + 1) as f64, y);
            sleep(cx, 1500).await;
            after.push(tip_shown(process, before));
        }
        let from = x + 6.0;
        let out = f64::from(left) - 30.0;
        for step in 1..=5 {
            let at = from + (out - from) * f64::from(step) / 5.0;
            probe::post_mouse(MouseAction::Drag, at, y);
            sleep(cx, 40).await;
        }
        sleep(cx, 700).await;
        after.push(tip_shown(process, before));
        Seen {
            tip,
            image,
            foreground,
            after,
        }
    }

    fn write_ppm(dir: &Path, name: &str, image: &WindowImage) {
        let mut ppm = format!("P6 {} {} 255\n", image.width, image.height).into_bytes();
        for pixel in image.rgba.as_chunks::<4>().0 {
            ppm.extend(&pixel[..3]);
        }
        std::fs::write(dir.join(format!("{name}.ppm")), ppm).expect("ppm");
    }

    /// `TooltipAura` beside Electron's: a frameless `WS_POPUP` window the size of its text, as far
    /// from the pointer, with its text from the first frame it shows, in Electron's pixels, that
    /// leaves the activation where it was and goes away when Electron's does.
    async fn tooltips(cx: &mut AsyncApp, electron: &Electron, report: &mut Report, dark: bool) {
        const SHAPE: u32 = WS_POPUP | WS_CAPTION | WS_THICKFRAME;
        const INPUT: u32 = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST;
        let request = format!(r#"{{"op":"tooltip","title":"{TOOLTIP_TITLE}","dark":{dark}}}"#);
        let theme = if dark { "dark" } else { "light" };
        let opened = electron.numbers(cx, &request, "tooltip ").await;
        let electron_window = opened[0] as u32;
        probe::set_foreground_window(electron_window);
        sleep(cx, 300).await;
        let pid = electron.child.borrow().id();
        let before = probe::top_levels(pid);
        let [_, client] = probe::rects(electron_window).expect("rects");
        let pointer = hover(cx, client).await;
        let theirs = match new_top_level(cx, pid, &before).await {
            Some(tip) => Some(seen(cx, pid, &before, tip, pointer, client[0]).await),
            None => None,
        };
        electron.request(cx, r#"{"op":"close"}"#, "closed").await;
        let Some(theirs) = theirs else {
            report.check(&format!("Electron shows a {theme} tooltip"), false, "");
            return;
        };
        let rect = Rect {
            x: 300.0,
            y: 300.0,
            width: 400.0,
            height: 300.0,
        };
        cx.update(|cx| {
            cx.set_global(if dark {
                ThemeSource::Dark
            } else {
                ThemeSource::Light
            })
        });
        let opened = cx.update(|cx| {
            windows::open_satellite(cx, "t", SatellitePlacement::Saved(rect), |_, cx| {
                cx.new(|_| Titled)
            })
        });
        let id = opened.expect("open window").0;
        let handle = handle_of(cx, id);
        sleep(cx, 1200).await;
        with_window(cx, handle, |w| w.activate_window());
        sleep(cx, 800).await;
        let number = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
        let [_, client] = probe::rects(number).expect("rects");
        let own = std::process::id();
        let before = probe::top_levels(own);
        let ours_pointer = hover(cx, client).await;
        let mut ours = None;
        let mut frames = Vec::new();
        for _ in 0..2000 {
            if ours.is_none() {
                ours = probe::top_levels(own)
                    .into_iter()
                    .find(|w| before.iter().all(|b| b.number != w.number));
            }
            if let Some(ours) = &ours {
                let [left, top, right, bottom] = ours.rects[1];
                let image = probe::screen_image(left, top, right - left, bottom - top);
                frames.extend(image.as_ref().map(tooltip_pixels));
                if frames.len() == 30 {
                    break;
                }
            }
            sleep(cx, 2).await;
        }
        let active = with_window(cx, handle, |w| w.is_window_active());
        let shown = cx
            .update(|cx| handle.update(cx, |_, w, cx| tooltip::shown(w, cx).is_some()))
            .unwrap_or(false);
        let gpui_windows = cx.update(|cx| cx.windows().len());
        let ours = match ours {
            Some(tip) => Some(seen(cx, own, &before, tip, ours_pointer, client[0]).await),
            None => None,
        };
        cx.update(|cx| windows::close(cx, id));
        cx.update(|cx| cx.set_global(ThemeSource::System));
        sleep(cx, 400).await;
        let Some(ours) = ours else {
            report.check(
                &format!("asrs shows a {theme} tooltip"),
                false,
                format!("active {active}, shown {shown}, {gpui_windows} windows"),
            );
            return;
        };
        let size = |r: [i32; 4]| (r[2] - r[0], r[3] - r[1]);
        let offset = |r: [i32; 4], (x, y): (f64, f64)| (r[0] - x as i32, r[1] - y as i32);
        let (mine, other) = (&ours.tip, &theirs.tip);
        report.check(
            &format!("tooltip, {theme}: a frameless popup, as Electron's"),
            mine.style & SHAPE == other.style & SHAPE && mine.rects[0] == mine.rects[1],
            format!(
                "style {:#x} with window {:?} and client {:?}, Electron's {:#x}",
                mine.style, mine.rects[0], mine.rects[1], other.style
            ),
        );
        report.check(
            &format!("tooltip, {theme}: Electron's size"),
            size(mine.rects[0]) == size(other.rects[0]),
            format!(
                "{:?}, Electron's {:?}",
                size(mine.rects[0]),
                size(other.rects[0])
            ),
        );
        report.check(
            &format!("tooltip, {theme}: as far from the pointer as Electron's"),
            offset(mine.rects[0], ours_pointer) == offset(other.rects[0], pointer),
            format!(
                "{:?}, Electron's {:?}",
                offset(mine.rects[0], ours_pointer),
                offset(other.rects[0], pointer)
            ),
        );
        if !dark {
            let first = frames.iter().position(|(white, _)| *white > 0.5);
            report.check(
                &format!("tooltip, {theme}: its first frame on screen has its text"),
                first.is_some_and(|i| frames[i].1),
                format!("first shown at capture {first:?} of {frames:?}"),
            );
        }
        report.check(
            &format!("tooltip, {theme}: takes no input and no activation, as Electron's"),
            mine.ex_style & INPUT == other.ex_style & INPUT
                && ours.foreground == Some(number)
                && theirs.foreground == Some(electron_window),
            format!(
                "extended style {:#x}, Electron's {:#x}; foreground {:?} of {number}, Electron's {:?} of {electron_window}",
                mine.ex_style, other.ex_style, ours.foreground, theirs.foreground
            ),
        );
        report.check(
            &format!(
                "tooltip, {theme}: shows after Shift, a move, A, a move and leaving as Electron's"
            ),
            ours.after == theirs.after,
            format!("{:?}, Electron's {:?}", ours.after, theirs.after),
        );
        let (Some(a), Some(b)) = (&ours.image, &theirs.image) else {
            report.check(&format!("tooltip, {theme}: both captured"), false, "");
            return;
        };
        let same_size = (a.width, a.height) == (b.width, b.height);
        let differ = |level: u8| {
            (a.rgba.as_chunks::<4>().0.iter())
                .zip(b.rgba.as_chunks::<4>().0)
                .filter(|(p, q)| (0..3).any(|c| p[c].abs_diff(q[c]) > level))
                .count()
        };
        let (any, far) = (differ(0), differ(32));
        if !same_size || any > 0 {
            let dir = std::env::temp_dir().join("asrs-tooltips");
            std::fs::create_dir_all(&dir).expect("temp dir");
            write_ppm(&dir, &format!("ours-{theme}"), a);
            write_ppm(&dir, &format!("electron-{theme}"), b);
        }
        report.check(
            &format!("tooltip, {theme}: Electron's pixels"),
            same_size && any == 0,
            format!(
                "{any} of {} pixels differ, {far} by more than 32",
                a.width * a.height
            ),
        );
    }

    struct NoScreen;

    impl WindowSystem for NoScreen {
        fn window_bounds(&self, _: f64) -> Option<Rect> {
            None
        }

        fn displays(&self) -> Vec<Rect> {
            vec![self.primary_display()]
        }

        fn primary_display(&self) -> Rect {
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1280.0,
                height: 800.0,
            }
        }
    }

    /// What main sends the hub of a first launch in the light theme.
    pub(crate) fn fresh_boot(user_data: &Path) -> Vec<NamedMessage<MainToHub>> {
        std::fs::create_dir_all(user_data).expect("userData");
        std::fs::write(user_data.join("prefs.json"), r#"{"theme":"light"}"#).expect("prefs.json");
        let path = |path: &Path| path.to_str().expect("path").to_owned();
        let assets = vectors::workspace_root().join("reference/AdvantageScope/bundledAssets");
        let paths = AppPaths {
            style: PathStyle::host(),
            user_data: path(user_data),
            temp: path(&user_data.join("temp")),
            bundled_assets: path(&assets),
            packaged: false,
        };
        let started = MainState::start(&RealFs, &NoScreen, paths, main_process::process_platform());
        let (main, _) = started.unwrap_or_else(|e| panic!("{e:?}"));
        let preferences = main
            .preferences(&RealFs)
            .unwrap_or_else(|e| panic!("{e:?}"));
        boot_messages(main.assets.set_assets_data(), true, preferences, Vec::new())
    }

    /// The hub as `windows::open_hub` opens it, drawn by GPUI in its own window, against the capture
    /// scenario mode makes of the same page.
    async fn own_window(cx: &mut AsyncApp, report: &mut Report) {
        let out = std::env::temp_dir().join(format!("asrs-own-window-{}", std::process::id()));
        let program = std::env::current_exe().expect("test binary");
        let arguments = [OsString::from("--capture"), out.clone().into_os_string()];
        let mut capture =
            spawn_isolated(program.as_os_str(), &arguments, &[]).expect("the capture process");
        let status = capture.wait().expect("the capture process");
        report.check("the scenario runs", status.success(), status);
        cx.update(|cx| {
            cx.set_global(ThemeSource::Light);
            cx.set_global(ForcedActive(false));
        });
        let opened = cx.update(|cx| {
            windows::open_hub(cx, None, |window, cx| {
                let boot = fresh_boot(&out.join("own"));
                HubEntityHost::open_with(window, false, boot, None, cx)
            })
        });
        let handle = handle_of(cx, opened.expect("hub").0);
        let number = with_window(cx, handle, |w| probe::window_number(w)).expect("window id");
        for scale in [1u32, 2] {
            probe::change_scale(number, scale);
            with_window(cx, handle, |w| w.resize(size(px(1100.0), px(650.0))));
            probe::post_mouse(MouseAction::Drag, 2870.0, 10.0);
            sleep(cx, 6000).await;
            let own = with_window(cx, handle, |w| w.render_to_image()).expect("render_to_image");
            let own = straight(own.width(), own.height(), own.as_raw());
            let file = out.join(format!("{scale}x-light/captures/launch.png"));
            let scenario = pixel::read_png(&file).expect("the scenario's capture");
            let same_size = (own.width, own.height) == (scenario.width, scenario.height);
            let differing = own
                .data
                .chunks(4)
                .zip(scenario.data.chunks(4))
                .filter(|(a, b)| a != b)
                .count();
            let off = own.data.iter().zip(&scenario.data);
            let off = off.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            let pixels: Vec<(u32, u32)> = (0..own.data.len().min(scenario.data.len()))
                .step_by(4)
                .filter(|i| own.data[*i..i + 4] != scenario.data[*i..i + 4])
                .map(|i| (i as u32 / 4 % own.width, i as u32 / 4 / own.width))
                .collect();
            let columns = pixels.iter().map(|p| p.0);
            let rows = pixels.iter().map(|p| p.1);
            let min = columns.clone().min().zip(rows.clone().min());
            let max = columns.max().zip(rows.max());
            if off > 1 {
                let flat = |image: &Rgba| pixel::composite(image, [255, 255, 255]);
                dump(
                    &format!("own window {scale}x"),
                    &flat(&own),
                    &flat(&scenario),
                );
            }
            report.check(
                &format!("the hub's own window at {scale}x equals the scenario's capture"),
                same_size && off <= 1,
                format!("{differing} px differ, by at most {off}, in {min:?} to {max:?}"),
            );
        }
        let _ = std::fs::remove_dir_all(&out);
    }

    /// Each case of [`list_look`](super::list_look) in upstream's Electron and in the port.
    async fn list_look(cx: &mut AsyncApp, electron: &Electron, report: &mut Report) {
        use super::list_look::{self, CLOSE, OPEN, Shots, below, cases, compare};
        probe::warp_cursor(2800.0, 1700.0);
        for case in cases() {
            let anchor = electron.numbers(cx, &case.request(), "listSelect ").await;
            let (x, bottom) = (anchor[0], anchor[1] + anchor[3]);
            let closed = below(x, bottom, 1.0);
            electron.request(cx, OPEN, "listKey").await;
            let open = below(x, bottom, 1.0);
            electron.request(cx, list_look::DOWN, "listKey").await;
            let down = below(x, bottom, 1.0);
            electron.request(cx, list_look::ESCAPE, "listKey").await;
            electron.request(cx, CLOSE, "closeSelect").await;
            let theirs = Shots { closed, open, down };
            let ours = list_look::ours(cx, &case, anchor[3], 1.0, [DOWN, ESCAPE]).await;
            for (name, ok, detail) in compare(&case, &theirs, &ours) {
                report.check(&name, ok, detail);
            }
        }
    }

    pub fn capture(out: &str) {
        let root = vectors::workspace_root();
        let scenario = root.join("parity/scenarios/hub-empty.json");
        let assets = root.join("reference/AdvantageScope/bundledAssets");
        let args = [
            "--parity-scenario",
            scenario.to_str().expect("path"),
            "--out",
            out,
            "--bundled-assets",
            assets.to_str().expect("path"),
            "--theme",
            "light",
        ];
        scenario::run(&args.map(str::to_owned)).unwrap_or_else(|e| panic!("{e}"));
    }

    async fn run_checks(cx: &mut AsyncApp, report: &mut Report) {
        let electron = Electron::start();
        let version = electron.reply(cx, "ready ").await;
        report.check("Electron is upstream's", version == "39.2.7", &version);
        let only = std::env::var("ASRS_DESKTOP_ONLY").ok();
        let only_touch = only.as_deref() == Some("touch");
        let only_lists = only.as_deref() == Some("list-look");
        let only_tooltips = only.as_deref() == Some("tooltips");
        if only_lists {
            let place = asrs_ui::gpui::Bounds::new(
                asrs_ui::gpui::point(px(2600.0), px(1500.0)),
                size(px(100.0), px(100.0)),
            );
            let options = asrs_ui::gpui::WindowOptions {
                window_bounds: Some(asrs_ui::gpui::WindowBounds::Windowed(place)),
                ..Default::default()
            };
            cx.update(|cx| cx.open_window(options, blank))
                .expect("a window that keeps the app running");
            list_look(cx, &electron, report).await;
        } else if only_tooltips {
            cx.update(|cx| windows::open_hub(cx, None, blank))
                .expect("hub");
            sleep(cx, 1500).await;
            tooltips(cx, &electron, report, true).await;
            tooltips(cx, &electron, report, false).await;
        } else if !only_touch {
            let (hub, hub_view) = cx
                .update(|cx| windows::open_hub(cx, None, blank))
                .expect("hub");
            sleep(cx, 1500).await;
            captions(cx, &electron, report).await;
            menus(cx, report, hub).await;
            lists(cx, &electron, report, (hub, &hub_view)).await;
            list_look(cx, &electron, report).await;
            accelerators(cx, report, hub).await;
            wheel(cx, &electron, report).await;
            aspects(cx, &electron, report).await;
            sizes(cx, &electron, report, hub).await;
            states(cx, &electron, report).await;
            tooltips(cx, &electron, report, true).await;
            tooltips(cx, &electron, report, false).await;
        }
        if !only_lists && !only_tooltips {
            crate::touch::run(cx, &electron, report).await;
        }
        drop(electron);
        if !only_touch && !only_lists && !only_tooltips {
            own_window(cx, report).await;
        }
    }

    fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
        if let Some(text) = panic.downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = panic.downcast_ref::<String>() {
            text.clone()
        } else {
            "unknown panic".to_owned()
        }
    }

    pub fn run() {
        asrs_ui::gpui::application().run(|cx: &mut App| {
            asrs_ui::init(cx);
            windows::init(cx);
            asrs_ui::scroll::use_system_style(cx);
            cx.spawn(async move |cx| {
                let mut report = Report::default();
                let outcome = AssertUnwindSafe(run_checks(cx, &mut report))
                    .catch_unwind()
                    .await;
                if let Err(panic) = outcome {
                    report.check(
                        "the desktop checks complete",
                        false,
                        panic_text(panic.as_ref()),
                    );
                }
                report.summary();
                let _ = std::io::stdout().flush();
                std::process::exit(i32::from(!report.failed.is_empty()));
            })
            .detach();
        });
    }
}

fn main() {
    if asrs_parity::ci::skip_in_ci("windows desktop", "a desktop and the oracle's Electron") {
        println!("windows desktop: 0 passed, 0 failed, 1 skipped, failures []");
        return;
    }
    #[cfg(not(windows))]
    println!("windows desktop: 0 passed, 0 failed, 1 skipped, failures []");
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().collect();
        match args.iter().position(|a| a == "--capture") {
            Some(at) => desktop::capture(&args[at + 1]),
            None => desktop::run(),
        }
    }
}
