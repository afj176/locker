//! Setup window for a double-clicked Desktop installer. rustc builds the
//! installer without crates, so this calls user32 and GDI+ directly.
//! `preview.rs` plays every state without installing anything.
use std::{
    cell::RefCell,
    ffi::c_void,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    process::ExitCode,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

type Handle = isize;
type Gp = *mut c_void;

// Logical pixels. The world transform applies the monitor scale.
const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 432.0;
const COLUMN: f32 = 312.0;
const MEASURE: f32 = 368.0;
const BUTTONS: [[f32; 4]; 2] = [[432.0, 358.0, 140.0, 38.0], [584.0, 358.0, 96.0, 38.0]];

const INK: u32 = 0xFF10_2F3A;
const MINT: u32 = 0xFF62_E4B2;
const AMBER: u32 = 0xFFFF_BE44;
const IVORY: u32 = 0xFFFF_FEF5;
const GREEN: u32 = 0xFF11_6048;
const MUTED: u32 = 0xFF40_6054;
const RULE: u32 = 0xFFC9_DDD0;
const TRACK: u32 = 0xFFDD_EBE1;
const SPOT: u32 = 0xFFC4_F3DE;
const SHADOW: u32 = 0x2410_2F3A;
const NOTICE: u32 = 0xFFFF_F2D4;
const HOVER: u32 = 0xFFE9_F4EC;

const ART: [&[u8]; 5] = [
    include_bytes!("../art/pip-guard.png"),
    include_bytes!("../art/pip-push-crate.png"),
    include_bytes!("../art/pip-rocket.png"),
    include_bytes!("../art/pip-party-popper.png"),
    include_bytes!("../art/pip-repair.png"),
];
const PARTY: usize = 3;
const REPAIR: usize = 4;
/// Setup steps in order, each with the pose Pip holds while it runs.
pub const STEPS: [(&str, usize); 5] = [
    ("Verify the app", 0),
    ("Turn on WSL2", 1),
    ("Set up the private Linux runtime", 1),
    ("Install the app and command line tools", 1),
    ("Register updates and finish", 2),
];

const KICKER: usize = 0;
const HEAD: usize = 1;
const BODY: usize = 2;
const STRONG: usize = 3;
const SMALL: usize = 4;
const WRAP: usize = 0;
const LINE: usize = 1;
const CENTER: usize = 2;

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETCURSOR: u32 = 0x0020;
const WM_KEYDOWN: u32 = 0x0100;
const WM_TIMER: u32 = 0x0113;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_STEP: u32 = 0x8001;
const WM_NOTE: u32 = 0x8002;
const WM_DONE: u32 = 0x8003;
const WM_LATER: u32 = 0x8004;

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}
#[repr(C)]
struct PointF {
    x: f32,
    y: f32,
}
#[repr(C)]
struct Message {
    window: Handle,
    message: u32,
    w: usize,
    l: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}
#[repr(C)]
struct Paint {
    dc: Handle,
    erase: i32,
    area: Rect,
    restore: i32,
    update: i32,
    reserved: [u8; 32],
}
#[repr(C)]
struct WindowClass {
    size: u32,
    style: u32,
    procedure: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    name: *const u16,
    small_icon: Handle,
}
#[repr(C)]
struct Startup {
    version: u32,
    callback: *const c_void,
    no_thread: i32,
    no_codecs: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    fn FreeConsole() -> i32;
    fn GlobalAlloc(flags: u32, bytes: usize) -> Handle;
    fn GlobalLock(memory: Handle) -> *mut c_void;
    fn GlobalUnlock(memory: Handle) -> i32;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WindowClass) -> u16;
    fn CreateWindowExW(
        extended: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        parameter: *const c_void,
    ) -> Handle;
    fn DefWindowProcW(window: Handle, message: u32, w: usize, l: isize) -> isize;
    fn DestroyWindow(window: Handle) -> i32;
    fn ShowWindow(window: Handle, command: i32) -> i32;
    fn SetForegroundWindow(window: Handle) -> i32;
    fn GetMessageW(message: *mut Message, window: Handle, first: u32, last: u32) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn PostMessageW(window: Handle, message: u32, w: usize, l: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn SetTimer(window: Handle, id: usize, milliseconds: u32, callback: usize) -> usize;
    fn InvalidateRect(window: Handle, area: *const Rect, erase: i32) -> i32;
    fn BeginPaint(window: Handle, paint: *mut Paint) -> Handle;
    fn EndPaint(window: Handle, paint: *const Paint) -> i32;
    fn GetClientRect(window: Handle, area: *mut Rect) -> i32;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn LoadIconW(instance: Handle, name: *const u16) -> Handle;
    fn SetCursor(cursor: Handle) -> Handle;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetDpiForSystem() -> u32;
    fn AdjustWindowRectExForDpi(area: *mut Rect, style: u32, menu: i32, extended: u32, dpi: u32) -> i32;
    fn SetWindowPos(window: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn SetWindowTextW(window: Handle, text: *const u16) -> i32;
    fn MessageBoxW(window: Handle, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn GetKeyState(key: i32) -> i16;
    fn OpenClipboard(window: Handle) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, memory: Handle) -> Handle;
    fn CloseClipboard() -> i32;
}
#[link(name = "gdiplus")]
unsafe extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const Startup, output: *mut c_void) -> i32;
    fn GdipCreateBitmapFromScan0(w: i32, h: i32, stride: i32, format: i32, pixels: *const u8, bitmap: *mut Gp) -> i32;
    fn GdipGetImageGraphicsContext(image: Gp, graphics: *mut Gp) -> i32;
    fn GdipCreateFromHDC(dc: Handle, graphics: *mut Gp) -> i32;
    fn GdipDeleteGraphics(graphics: Gp) -> i32;
    fn GdipDisposeImage(image: Gp) -> i32;
    fn GdipLoadImageFromStream(stream: *mut c_void, image: *mut Gp) -> i32;
    fn GdipSetSmoothingMode(graphics: Gp, mode: i32) -> i32;
    fn GdipSetTextRenderingHint(graphics: Gp, hint: i32) -> i32;
    fn GdipSetInterpolationMode(graphics: Gp, mode: i32) -> i32;
    fn GdipSetPixelOffsetMode(graphics: Gp, mode: i32) -> i32;
    fn GdipSetCompositingMode(graphics: Gp, mode: i32) -> i32;
    fn GdipScaleWorldTransform(graphics: Gp, x: f32, y: f32, order: i32) -> i32;
    fn GdipGraphicsClear(graphics: Gp, color: u32) -> i32;
    fn GdipCreateSolidFill(color: u32, brush: *mut Gp) -> i32;
    fn GdipDeleteBrush(brush: Gp) -> i32;
    fn GdipFillEllipse(graphics: Gp, brush: Gp, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipCreatePath(mode: i32, path: *mut Gp) -> i32;
    fn GdipAddPathArc(path: Gp, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) -> i32;
    fn GdipClosePathFigure(path: Gp) -> i32;
    fn GdipFillPath(graphics: Gp, brush: Gp, path: Gp) -> i32;
    fn GdipDrawPath(graphics: Gp, pen: Gp, path: Gp) -> i32;
    fn GdipDeletePath(path: Gp) -> i32;
    fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut Gp) -> i32;
    fn GdipSetPenStartCap(pen: Gp, cap: i32) -> i32;
    fn GdipSetPenEndCap(pen: Gp, cap: i32) -> i32;
    fn GdipSetPenLineJoin(pen: Gp, join: i32) -> i32;
    fn GdipDeletePen(pen: Gp) -> i32;
    fn GdipDrawArc(graphics: Gp, pen: Gp, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) -> i32;
    fn GdipDrawEllipse(graphics: Gp, pen: Gp, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipDrawLines(graphics: Gp, pen: Gp, points: *const PointF, count: i32) -> i32;
    fn GdipCreateFontFamilyFromName(name: *const u16, collection: Gp, family: *mut Gp) -> i32;
    fn GdipCreateFont(family: Gp, size: f32, style: i32, unit: i32, font: *mut Gp) -> i32;
    fn GdipCreateStringFormat(flags: i32, language: u16, format: *mut Gp) -> i32;
    fn GdipSetStringFormatAlign(format: Gp, align: i32) -> i32;
    fn GdipSetStringFormatLineAlign(format: Gp, align: i32) -> i32;
    fn GdipSetStringFormatTrimming(format: Gp, trimming: i32) -> i32;
    fn GdipDrawString(graphics: Gp, text: *const u16, length: i32, font: Gp, area: *const RectF, format: Gp, brush: Gp) -> i32;
    fn GdipDrawImageRect(graphics: Gp, image: Gp, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipDrawImageRectI(graphics: Gp, image: Gp, x: i32, y: i32, w: i32, h: i32) -> i32;
}
#[link(name = "shlwapi")]
unsafe extern "system" {
    fn SHCreateMemStream(data: *const u8, length: u32) -> *mut c_void;
}
#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(window: Handle, attribute: u32, value: *const c_void, size: u32) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The installer thread's side of the window. Messages queue until the
/// window thread draws them.
#[derive(Clone, Copy)]
pub struct Progress(Handle);

impl Progress {
    pub fn step(&self, index: usize) {
        unsafe { PostMessageW(self.0, WM_STEP, index, 0) };
    }
    pub fn note(&self, text: &str) {
        send(self.0, WM_NOTE, 0, text);
    }
    /// The app is installed, but its runtime waits for Windows to restart.
    pub fn later(&self) {
        unsafe { PostMessageW(self.0, WM_LATER, 0, 0) };
    }
}

fn send(window: Handle, message: u32, w: usize, text: &str) {
    let text = Box::into_raw(Box::new(text.to_owned()));
    if unsafe { PostMessageW(window, message, w, text as isize) } == 0 {
        drop(unsafe { Box::from_raw(text) });
    }
}

struct State {
    version: String,
    scale: f32,
    started: Instant,
    stage: usize,
    stage_started: Instant,
    shown: f32,
    note: String,
    outcome: Option<Result<(), String>>,
    later: bool,
    finished: Option<Instant>,
    copied: Option<Instant>,
    hover: Option<usize>,
    art: Vec<Gp>,
    fonts: Vec<Gp>,
    formats: [Gp; 3],
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn state<T>(read: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|cell| cell.borrow_mut().as_mut().map(read))
}

unsafe fn font(names: &[&str], size: f32, bold: bool) -> Gp {
    for name in names {
        let (mut family, mut font) = (null_mut(), null_mut());
        if unsafe { GdipCreateFontFamilyFromName(wide(name).as_ptr(), null_mut(), &mut family) } == 0
            && unsafe { GdipCreateFont(family, size, bold as i32, 2, &mut font) } == 0
        {
            return font;
        }
    }
    null_mut()
}

unsafe fn ellipse(g: Gp, color: u32, x: f32, y: f32, w: f32, h: f32) {
    let mut brush = null_mut();
    unsafe {
        GdipCreateSolidFill(color, &mut brush);
        GdipFillEllipse(g, brush, x, y, w, h);
        GdipDeleteBrush(brush);
    }
}

unsafe fn pen(color: u32, width: f32) -> Gp {
    let mut pen = null_mut();
    unsafe {
        GdipCreatePen1(color, width, 2, &mut pen);
        GdipSetPenStartCap(pen, 2);
        GdipSetPenEndCap(pen, 2);
        GdipSetPenLineJoin(pen, 2);
    }
    pen
}

unsafe fn round(g: Gp, fill: u32, outline: Option<u32>, [x, y, w, h]: [f32; 4], radius: f32) {
    let (mut path, mut brush, d) = (null_mut(), null_mut(), radius * 2.0);
    unsafe {
        GdipCreatePath(0, &mut path);
        GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        GdipCreateSolidFill(fill, &mut brush);
        GdipFillPath(g, brush, path);
        GdipDeleteBrush(brush);
        if let Some(color) = outline {
            let line = pen(color, 1.5);
            GdipDrawPath(g, line, path);
            GdipDeletePen(line);
        }
        GdipDeletePath(path);
    }
}

impl State {
    unsafe fn text(&self, g: Gp, font: usize, format: usize, color: u32, text: &str, area: [f32; 4]) {
        let (text, mut brush) = (wide(text), null_mut());
        let area = RectF { x: area[0], y: area[1], w: area[2], h: area[3] };
        unsafe {
            GdipCreateSolidFill(color, &mut brush);
            GdipDrawString(g, text.as_ptr(), text.len() as i32 - 1, self.fonts[font], &area, self.formats[format], brush);
            GdipDeleteBrush(brush);
        }
    }

    fn target(&self) -> f32 {
        match self.outcome {
            Some(Ok(())) => 1.0,
            Some(Err(_)) => self.shown,
            // Creep within a step so a long one never looks stuck.
            None => {
                let within = 1.0 - (-self.stage_started.elapsed().as_secs_f32() / 7.0).exp();
                (self.stage as f32 + 0.9 * within) / STEPS.len() as f32
            }
        }
    }

    unsafe fn draw(&self, g: Gp) {
        let time = self.started.elapsed().as_secs_f32();
        let lift = (time * 2.4).sin() * 3.5;
        let pose = match &self.outcome {
            Some(Ok(())) if self.later => STEPS[1].1,
            Some(Ok(())) => PARTY,
            Some(Err(_)) => REPAIR,
            None => STEPS[self.stage].1,
        };
        let (head, sub) = match &self.outcome {
            None => (
                "Setting up Locker Desktop",
                "This usually takes about a minute. Your projects and volumes stay in place.",
            ),
            Some(Ok(())) if self.later => (
                "Restart to finish",
                "WSL2 turns on when Windows restarts. Then open Locker Desktop and it sets up the rest.",
            ),
            Some(Ok(())) => ("You’re all set", "Opening Locker Desktop…"),
            Some(Err(_)) => (
                "Setup needs a hand",
                "Setup stopped before it finished. You can run it again at any time.",
            ),
        };
        unsafe {
            GdipGraphicsClear(g, IVORY);
            ellipse(g, SPOT, 36.0, 92.0, 232.0, 232.0);
            ellipse(g, AMBER, 250.0, 104.0, 11.0, 11.0);
            ellipse(g, MINT, 40.0, 296.0, 8.0, 8.0);
            ellipse(g, SHADOW, 94.0 + lift, 324.0, 116.0 - lift * 2.0, 12.0);
            GdipDrawImageRect(g, self.art[pose], 40.0, 94.0 + lift, 224.0, 224.0);
            let kicker = format!("LOCKER DESKTOP {}", self.version);
            self.text(g, KICKER, LINE, GREEN, &kicker, [COLUMN, 44.0, MEASURE, 18.0]);
            self.text(g, HEAD, LINE, INK, head, [COLUMN - 2.0, 62.0, MEASURE + 8.0, 40.0]);
            self.text(g, BODY, WRAP, MUTED, sub, [COLUMN, 106.0, MEASURE, 44.0]);
        }
        if let Some(Err(message)) = &self.outcome {
            unsafe {
                round(g, NOTICE, None, [COLUMN, 156.0, MEASURE, 186.0], 12.0);
                self.text(g, BODY, WRAP, INK, message, [COLUMN + 16.0, 170.0, MEASURE - 32.0, 160.0]);
                for (index, area) in BUTTONS.into_iter().enumerate() {
                    let hot = self.hover == Some(index);
                    let copied = self.copied.is_some_and(|at| at.elapsed() < Duration::from_secs(2));
                    let label = [if copied { "Copied" } else { "Copy details" }, "Close"][index];
                    let (fill, edge, ink) = if index == 1 {
                        (if hot { GREEN } else { INK }, None, IVORY)
                    } else {
                        (if hot { HOVER } else { IVORY }, Some(INK), INK)
                    };
                    round(g, fill, edge, area, area[3] / 2.0);
                    self.text(g, STRONG, CENTER, ink, label, area);
                }
            }
            return;
        }
        let done = self.outcome.is_some();
        for (index, (label, _)) in STEPS.iter().enumerate() {
            let (x, y) = (COLUMN + 10.0, 170.0 + index as f32 * 31.0);
            // The runtime step waits for the restart.
            let waits = self.later && index == 2;
            let (finished, active) = (!waits && (done || index < self.stage), !done && index == self.stage);
            unsafe {
                if finished {
                    ellipse(g, MINT, x - 9.0, y - 9.0, 18.0, 18.0);
                    let tick = pen(INK, 2.0);
                    let points = [
                        PointF { x: x - 4.2, y: y + 0.3 },
                        PointF { x: x - 1.3, y: y + 3.3 },
                        PointF { x: x + 4.5, y: y - 3.3 },
                    ];
                    GdipDrawLines(g, tick, points.as_ptr(), 3);
                    GdipDeletePen(tick);
                } else {
                    let ring = pen(RULE, 2.2);
                    GdipDrawEllipse(g, ring, x - 8.0, y - 8.0, 16.0, 16.0);
                    GdipDeletePen(ring);
                    if active {
                        let arc = pen(GREEN, 2.2);
                        GdipDrawArc(g, arc, x - 8.0, y - 8.0, 16.0, 16.0, (time * 300.0) % 360.0, 110.0);
                        GdipDeletePen(arc);
                    }
                }
                let (font, color) = match (active, finished) {
                    (true, _) => (STRONG, INK),
                    (_, true) => (BODY, INK),
                    _ => (BODY, MUTED),
                };
                self.text(g, font, LINE, color, label, [x + 22.0, y - 11.0, MEASURE - 32.0, 22.0]);
            }
        }
        unsafe {
            round(g, TRACK, None, [COLUMN, 338.0, MEASURE, 8.0], 4.0);
            round(g, MINT, None, [COLUMN, 338.0, (MEASURE * self.shown).max(8.0), 8.0], 4.0);
            self.text(g, SMALL, LINE, MUTED, &self.note, [COLUMN, 354.0, MEASURE, 18.0]);
        }
    }
}

unsafe fn paint(window: Handle) {
    let mut paint: Paint = unsafe { std::mem::zeroed() };
    let mut area = Rect { left: 0, top: 0, right: 0, bottom: 0 };
    let (mut bitmap, mut canvas, mut screen) = (null_mut(), null_mut(), null_mut());
    unsafe {
        let dc = BeginPaint(window, &mut paint);
        GetClientRect(window, &mut area);
        let (w, h) = (area.right.max(1), area.bottom.max(1));
        // Draw one whole frame off screen. Pip moves on every tick.
        if GdipCreateBitmapFromScan0(w, h, 0, 0x000E_200B, null(), &mut bitmap) == 0
            && GdipGetImageGraphicsContext(bitmap, &mut canvas) == 0
        {
            GdipSetSmoothingMode(canvas, 4);
            GdipSetTextRenderingHint(canvas, 4);
            GdipSetInterpolationMode(canvas, 7);
            GdipSetPixelOffsetMode(canvas, 4);
            state(|s| {
                GdipScaleWorldTransform(canvas, s.scale, s.scale, 0);
                s.draw(canvas);
            });
            GdipDeleteGraphics(canvas);
            if GdipCreateFromHDC(dc, &mut screen) == 0 {
                GdipSetCompositingMode(screen, 1);
                GdipDrawImageRectI(screen, bitmap, 0, 0, w, h);
                GdipDeleteGraphics(screen);
            }
        }
        if !bitmap.is_null() {
            GdipDisposeImage(bitmap);
        }
        EndPaint(window, &paint);
    }
}

fn copy(window: Handle, text: &str) -> bool {
    let text = wide(&text.replace('\n', "\r\n"));
    unsafe {
        if OpenClipboard(window) == 0 {
            return false;
        }
        EmptyClipboard();
        let memory = GlobalAlloc(2, text.len() * 2);
        let target = GlobalLock(memory) as *mut u16;
        let done = !target.is_null() && {
            std::ptr::copy_nonoverlapping(text.as_ptr(), target, text.len());
            GlobalUnlock(memory);
            SetClipboardData(13, memory) != 0
        };
        CloseClipboard();
        done
    }
}

fn press(window: Handle, button: usize) {
    if button == 1 {
        unsafe { DestroyWindow(window) };
        return;
    }
    let details = state(|s| match &s.outcome {
        Some(Err(message)) => format!("Locker Desktop {} setup\n{message}", s.version),
        _ => String::new(),
    });
    if details.is_some_and(|text| !text.is_empty() && copy(window, &text)) {
        state(|s| s.copied = Some(Instant::now()));
    }
}

unsafe extern "system" fn procedure(window: Handle, message: u32, w: usize, l: isize) -> isize {
    let failed = || state(|s| matches!(s.outcome, Some(Err(_)))) == Some(true);
    match message {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            unsafe { paint(window) };
            return 0;
        }
        WM_TIMER => {
            let close = state(|s| {
                s.shown += (s.target() - s.shown) * 0.14;
                // Someone has to read the restart message before it closes.
                matches!(s.outcome, Some(Ok(())))
                    && !s.later
                    && s.finished.is_some_and(|at| at.elapsed() > Duration::from_millis(1700))
            });
            unsafe {
                if close == Some(true) {
                    DestroyWindow(window);
                } else {
                    InvalidateRect(window, null(), 0);
                }
            }
            return 0;
        }
        WM_STEP => {
            state(|s| {
                if w < STEPS.len() && w != s.stage {
                    s.stage = w;
                    s.stage_started = Instant::now();
                    s.note.clear();
                }
            });
            return 0;
        }
        WM_LATER => {
            state(|s| s.later = true);
            return 0;
        }
        WM_NOTE | WM_DONE => {
            let text = (l != 0).then(|| *unsafe { Box::from_raw(l as *mut String) });
            let title = state(|s| {
                if message == WM_NOTE {
                    s.note = text.unwrap_or_default();
                    return None;
                }
                s.note.clear();
                s.finished = Some(Instant::now());
                s.outcome = Some(match text {
                    Some(reason) if w != 0 => Err(reason),
                    _ => Ok(()),
                });
                Some(if w != 0 {
                    "Locker Desktop Setup · Needs attention"
                } else if s.later {
                    "Locker Desktop Setup · Restart to finish"
                } else {
                    "Locker Desktop Setup · Ready"
                })
            });
            if let Some(Some(title)) = title {
                unsafe {
                    SetWindowTextW(window, wide(title).as_ptr());
                    SetForegroundWindow(window);
                }
            }
            return 0;
        }
        WM_MOUSEMOVE | WM_LBUTTONUP => {
            let button = state(|s| {
                let x = (l & 0xFFFF) as i16 as f32 / s.scale;
                let y = ((l >> 16) & 0xFFFF) as i16 as f32 / s.scale;
                s.hover = BUTTONS
                    .iter()
                    .position(|b| x >= b[0] && x < b[0] + b[2] && y >= b[1] && y < b[1] + b[3])
                    .filter(|_| matches!(s.outcome, Some(Err(_))));
                s.hover
            });
            if let (WM_LBUTTONUP, Some(Some(button))) = (message, button) {
                press(window, button);
            }
            return 0;
        }
        WM_SETCURSOR if l & 0xFFFF == 1 && state(|s| s.hover.is_some()) == Some(true) => {
            unsafe { SetCursor(LoadCursorW(0, 32649 as *const u16)) };
            return 1;
        }
        WM_KEYDOWN if failed() => {
            match w {
                0x0D | 0x1B => press(window, 1),
                0x43 if unsafe { GetKeyState(0x11) } < 0 => press(window, 0),
                _ => (),
            }
            return 0;
        }
        WM_KEYDOWN if matches!(w, 0x0D | 0x1B) && state(|s| s.outcome.is_some()) == Some(true) => {
            unsafe { DestroyWindow(window) };
            return 0;
        }
        WM_DPICHANGED => {
            let area = unsafe { &*(l as *const Rect) };
            state(|s| s.scale = (w & 0xFFFF) as f32 / 96.0);
            unsafe {
                SetWindowPos(window, 0, area.left, area.top, area.right - area.left, area.bottom - area.top, 0x0014);
            }
            return 0;
        }
        WM_CLOSE => {
            // The installer thread may be between two renames. Ask first.
            if state(|s| s.outcome.is_none()) == Some(true) {
                let stop = unsafe {
                    MessageBoxW(
                        window,
                        wide("Setup is still working. Stopping now can leave it unfinished until you run it again.\n\nStop setup?").as_ptr(),
                        wide("Locker Desktop Setup").as_ptr(),
                        0x0124,
                    )
                };
                if stop == 6 {
                    std::process::exit(1);
                }
                return 0;
            }
            unsafe { DestroyWindow(window) };
            return 0;
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        _ => (),
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Show the window and run `work` beside it. Returns `None` when no window
/// could be created, before `work` starts, so the caller can use the console.
pub fn run<F>(version: &str, work: F) -> Option<ExitCode>
where
    F: FnOnce(Progress) -> io::Result<()> + Send + 'static,
{
    let window = unsafe {
        // Explorer gave an older Windows a console just for us. Close it.
        let mut ids = [0u32; 2];
        if GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
            FreeConsole();
        }
        let mut token = 0;
        let input = Startup { version: 1, callback: null(), no_thread: 0, no_codecs: 0 };
        if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
            return None;
        }
        let instance = GetModuleHandleW(null());
        let name = wide("LockerDesktopSetup");
        let icon = LoadIconW(instance, 1 as *const u16);
        let class = WindowClass {
            size: size_of::<WindowClass>() as u32,
            style: 0,
            procedure,
            class_extra: 0,
            window_extra: 0,
            instance,
            icon,
            cursor: LoadCursorW(0, 32512 as *const u16),
            background: 0,
            menu: null(),
            name: name.as_ptr(),
            small_icon: icon,
        };
        if RegisterClassExW(&class) == 0 {
            return None;
        }
        let dpi = GetDpiForSystem().max(96);
        let scale = dpi as f32 / 96.0;
        // A fixed frame with a caption, a system menu and a minimize box.
        let style = 0x00CA_0000;
        let mut frame = Rect { left: 0, top: 0, right: (WIDTH * scale) as i32, bottom: (HEIGHT * scale) as i32 };
        AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi);
        let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);
        let window = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("Locker Desktop Setup").as_ptr(),
            style,
            (GetSystemMetrics(0) - w) / 2,
            (GetSystemMetrics(1) - h) / 2,
            w,
            h,
            0,
            0,
            instance,
            null(),
        );
        if window == 0 {
            return None;
        }
        // Windows 11 can tint the caption to match. Older versions ignore this.
        for (attribute, color) in [(35u32, 0x00F5_FEFFu32), (36, 0x003A_2F10)] {
            DwmSetWindowAttribute(window, attribute, (&raw const color).cast(), 4);
        }
        let art = ART
            .iter()
            .map(|png| {
                let mut image = null_mut();
                GdipLoadImageFromStream(SHCreateMemStream(png.as_ptr(), png.len() as u32), &mut image);
                image
            })
            .collect();
        let sans = ["Segoe UI", "Tahoma", "Arial"];
        let strong = ["Segoe UI Semibold", "Segoe UI", "Tahoma", "Arial"];
        let mut formats = [null_mut(); 3];
        for (index, format) in formats.iter_mut().enumerate() {
            GdipCreateStringFormat(if index == LINE { 0x1000 } else { 0 }, 0, format);
            GdipSetStringFormatTrimming(*format, 3);
            if index == CENTER {
                GdipSetStringFormatAlign(*format, 1);
                GdipSetStringFormatLineAlign(*format, 1);
            }
        }
        STATE.set(Some(State {
            version: version.to_owned(),
            scale,
            started: Instant::now(),
            stage: 0,
            stage_started: Instant::now(),
            shown: 0.0,
            note: String::new(),
            outcome: None,
            later: false,
            finished: None,
            copied: None,
            hover: None,
            art,
            fonts: vec![
                font(&strong, 12.0, false),
                font(&strong, 27.0, false),
                font(&sans, 14.5, false),
                font(&strong, 14.5, false),
                font(&sans, 12.5, false),
            ],
            formats,
        }));
        SetTimer(window, 1, 33, 0);
        ShowWindow(window, 5);
        SetForegroundWindow(window);
        window
    };
    let progress = Progress(window);
    thread::spawn(move || {
        match catch_unwind(AssertUnwindSafe(|| work(progress))) {
            Ok(Ok(())) => unsafe {
                PostMessageW(window, WM_DONE, 0, 0);
            },
            Ok(Err(error)) => send(window, WM_DONE, 1, &error.to_string()),
            Err(_) => send(window, WM_DONE, 1, "Setup stopped unexpectedly. Run it again."),
        }
    });
    let mut message: Message = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut message, 0, 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Some(match state(|s| matches!(s.outcome, Some(Ok(())))) {
        Some(true) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    })
}
