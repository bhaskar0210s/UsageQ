//! Development builds only (`--features dev`): renders of the card and the menu bar item for the
//! README, a soak test for leaks and growth, a click test and a notification test.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, OnceCell};
use core::ffi::{CStr, c_char, c_void};

use usageq::alerts::Alert;
use usageq::costs::ModelUsage;
use usageq::engine::{Engine, NoticeKind, Snapshot};
use usageq::os::{atof, atoi, cos, exit, getenv, getpid, localtime, round, sin, strcmp, write_all};
use usageq::storage::StorageInfo;
use usageq::usage::{Account, LimitWindow};
use usageq::util::{local_midnight, now_seconds, printf_f64, uint};

use crate::MainThread;
use crate::card::*;
use crate::delegate::{App, app, default_string, defaults, ns_app, ns_key, post, refresh_minutes};
use crate::draw::{meter_glyph, ns, text_style, text_width};
use crate::sys::appkit::*;
use crate::sys::cg::*;
use crate::sys::dispatch::Queue;
use crate::sys::objc::*;

fn out(text: &str) {
    write_all(1, text.as_bytes());
}

fn megabytes(value: f64) -> String {
    printf_f64(c"%.1f", value)
}

#[link(name = "System")]
unsafe extern "C" {
    static mach_task_self_: u32;
    fn task_info(task: u32, flavor: i32, info: *mut u32, count: *mut u32) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateKeyboardEvent(source: *mut c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPostToPid(pid: i32, event: *mut c_void);
    fn CGDisplayIsBuiltin(display: u32) -> bool;
}

const TASK_VM_INFO: i32 = 22;
const TASK_VM_INFO_COUNT: u32 = 93;
const PHYS_FOOTPRINT_OFFSET: usize = 144;
const EVENT_FLAG_MASK_COMMAND: u64 = 1 << 20;

/// The app's memory footprint, as Activity Monitor shows it.
fn footprint_mb() -> f64 {
    let mut info = [0u32; TASK_VM_INFO_COUNT as usize];
    let mut count = TASK_VM_INFO_COUNT;
    unsafe {
        if task_info(mach_task_self_, TASK_VM_INFO, info.as_mut_ptr(), &mut count) != 0 {
            return 0.0;
        }
        let footprint = info.as_ptr().cast::<u8>().add(PHYS_FOOTPRINT_OFFSET).cast::<u64>().read_unaligned();
        footprint as f64 / (1024.0 * 1024.0)
    }
}

// ---------------------------------------------------------------------------------------------
// Demo numbers

/// Made-up numbers for screenshots, so no real account data ever lands in docs.
pub fn demo_snapshot(now: i64) -> Snapshot {
    let mut s = Snapshot::default();
    s.updated_at = now - 20;
    s.account = Account { email: String::from("you@example.com"), plan: String::from("Max 20x") };
    s.windows = alloc::vec![
        LimitWindow {
            title: String::from("Session"),
            used_percent: 38.0,
            resets_at: (now + 2 * 3600 + 29 * 60) / 60 * 60,
            window_minutes: 300,
            is_session: true,
        },
        LimitWindow {
            title: String::from("Fable weekly"),
            used_percent: 52.0,
            resets_at: (now + 4 * 86400 + 3600 + 44 * 60) / 60 * 60,
            window_minutes: 10080,
            is_session: false,
        },
    ];
    let c = &mut s.cost;
    c.valid = true;
    c.first_day = local_midnight(now, -29);
    let (mut opus, mut sonnet) = (0.0f64, 0.0f64);
    let (mut opus_tokens, mut sonnet_tokens) = (0u64, 0u64);
    let model = |id: &str, cost: f64, tokens: u64| ModelUsage { model: String::from(id), cost, tokens };
    for i in 0..30usize {
        let day = local_midnight(c.first_day + i as i64 * 86400 + 43200, 0);
        let tm = localtime(day);
        let weekend = tm.tm_wday == 0 || tm.tm_wday == 6;
        let x = i as f64;
        let wave = unsafe { 0.75 + 0.25 * sin(x * 0.9) + 0.15 * cos(x * 2.3) };
        let cost = if i < 3 { 0.0 } else { (if weekend { 18.0 } else { 64.0 }) * wave * (if i == 29 { 0.55 } else { 1.0 }) };
        let tokens = (cost * (2.7e6 + 0.4e6 * unsafe { cos(x * 1.7) })) as u64;
        c.days[i].cost = cost;
        c.days[i].tokens = tokens;
        if cost > 0.0 {
            c.day_models[i][0] = model("claude-opus-5-5", cost * 0.78, (tokens as f64 * 0.74) as u64);
            c.day_models[i][1] = if i % 3 != 0 {
                model("claude-sonnet-5-5", cost * 0.17, (tokens as f64 * 0.21) as u64)
            } else {
                model("claude-fable-5-1", cost * 0.19, (tokens as f64 * 0.06) as u64)
            };
            opus += cost * 0.78;
            opus_tokens += (tokens as f64 * 0.74) as u64;
            if i % 3 != 0 {
                sonnet += cost * 0.17;
                sonnet_tokens += (tokens as f64 * 0.21) as u64;
            }
        }
        let d = c.days[i];
        c.last30 += d;
        if i >= 25 {
            c.window += d;
        }
        if (18..25).contains(&i) {
            c.previous_window += d;
        }
    }
    c.today = c.days[29];
    c.has_window = true;
    c.window_end = s.windows[1].resets_at;
    c.window_start = c.window_end - 7 * 86400;
    c.top_models = [model("claude-opus-5-5", opus, opus_tokens), model("claude-sonnet-5-5", sonnet, sonnet_tokens)];
    c.top_model = String::from("claude-opus-5-5");
    s.storage = StorageInfo { valid: true, total: 1_420_000_000 };
    s
}

/// Answers the settings questions the card asks, without touching the real app's settings.
struct DemoActions;

static DEMO_ACTIONS: DemoActions = DemoActions;

impl CardActions for DemoActions {
    fn refresh_minutes(&self) -> isize {
        5
    }
    fn set_refresh_minutes(&self, _: isize) {}
    fn launches_at_login(&self) -> bool {
        true
    }
    fn toggle_launch_at_login(&self) {}
    fn reveal_data(&self) {}
    fn quit(&self) {}
    fn needs_resize(&self) {}
    fn notify_at(&self) -> String {
        let value = unsafe { getenv(c"UQ_RENDER_NOTIFY".as_ptr()) };
        if value.is_null() {
            String::from("50,75")
        } else {
            String::from(core::str::from_utf8(unsafe { CStr::from_ptr(value) }.to_bytes()).unwrap_or(""))
        }
    }
    fn set_notify_at(&self, _: &str) {}
    fn notifications_blocked(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------------------------
// Renders

fn bitmap(w: f64, h: f64, scale: f64) -> Obj {
    unsafe {
        let rep: Id = msg![cls!(NSBitmapImageRep), alloc];
        let rep: Id = msg![
            rep,
            initWithBitmapDataPlanes: core::ptr::null_mut::<*mut u8>(),
            pixelsWide: (w * scale) as isize,
            pixelsHigh: (h * scale) as isize,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: NSCalibratedRGBColorSpace,
            bytesPerRow: 0isize,
            bitsPerPixel: 0isize,
        ];
        call![rep, setSize: size(w, h)];
        Obj::from_owned(rep).unwrap_or_else(|| usageq::os::abort())
    }
}

fn write_png(rep: Id, path: &str) -> i32 {
    unsafe {
        let properties: Id = msg![cls!(NSDictionary), dictionary];
        let png: Id = msg![rep, representationUsingType: NS_BITMAP_IMAGE_FILE_TYPE_PNG, properties: properties];
        let written: bool = !png.is_null() && msg![png, writeToFile: ns(path).id(), atomically: true];
        if written { 0 } else { 1 }
    }
}

/// `UsageQ --render out.png [--dark] [--day N] [--demo] [--stale] [--settings] [--notice KIND]`
/// draws the menu card with live (or demo) data, optionally with day N (0-29, 29 = today) hovered
/// or Settings open.
fn render_card(path: &str, dark: bool, hover_day: isize, demo: bool, stale: bool, settings: bool, mut notice: i32) -> i32 {
    let snapshot = if demo {
        let mut snapshot = demo_snapshot(now_seconds());
        if stale {
            notice = 6; // offline
        }
        if notice > 0 {
            const TITLES: [&str; 7] = [
                "",
                "Claude Code isn't signed in",
                "Claude Code's sign-in needs renewing",
                "This sign-in can't show usage limits",
                "Claude sent an unexpected reply (HTTP 503)",
                "Claude is limiting how often Usage? checks",
                "You're offline",
            ];
            snapshot.notice_kind = NoticeKind::from_index(notice);
            snapshot.notice = String::from(TITLES.get(notice as usize).copied().unwrap_or(""));
            snapshot.updated_at = now_seconds() - 2 * 3600 - 12 * 60;
            snapshot.retry_at = now_seconds() + 20 * 60;
        }
        snapshot
    } else {
        let mut engine = Engine::default();
        engine.refresh(now_seconds(), true);
        engine.snapshot().clone()
    };
    let view = create_card(&DEMO_ACTIONS);
    let card = card_of(view.id());
    card.show_snapshot(Rc::new(snapshot));
    card.set_hover_day(hover_day);
    if settings {
        card.toggle_settings();
    }
    let height = card.preferred_height();
    unsafe {
        call![view, setFrameSize: size(CARD_WIDTH, height)];
        let name = if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua };
        call![view, setAppearance: id![cls!(NSAppearance), appearanceNamed: name]];
        let rep = bitmap(CARD_WIDTH, height, 2.0);
        let graphics: Id = msg![cls!(NSGraphicsContext), graphicsContextWithBitmapImageRep: rep.id()];
        let cg: *mut CGContext = msg![graphics, CGContext];
        call![cls!(NSGraphicsContext), saveGraphicsState];
        let flipped: Id = msg![cls!(NSGraphicsContext), graphicsContextWithCGContext: cg as Id, flipped: false];
        call![cls!(NSGraphicsContext), setCurrentContext: flipped];
        let (gray, blue) = if dark { (0.165f64, 0.17f64) } else { (0.937, 0.94) };
        let background: Id = msg![cls!(NSColor), colorWithSRGBRed: gray, green: gray, blue: blue, alpha: 1.0f64];
        call![background, setFill];
        let shape: Id = msg![
            cls!(NSBezierPath),
            bezierPathWithRoundedRect: rect(0.0, 0.0, CARD_WIDTH, height),
            xRadius: 12.0f64,
            yRadius: 12.0f64,
        ];
        call![shape, fill];
        call![cls!(NSGraphicsContext), restoreGraphicsState];
        card.render_into(cg);
        write_png(rep.id(), path)
    }
}

/// `UsageQ --render-bar out.png [--dark] [SESSION WEEKLY]`: the menu bar item on a menu-bar-like strip.
fn render_bar(path: &str, dark: bool, session: f64, weekly: f64) -> i32 {
    let (w, h) = (90.0, 26.0);
    let rep = bitmap(w, h, 4.0);
    unsafe {
        call![cls!(NSGraphicsContext), saveGraphicsState];
        call![cls!(NSGraphicsContext), setCurrentContext: id![cls!(NSGraphicsContext), graphicsContextWithBitmapImageRep: rep.id()]];
        let ink: Id = if dark { msg![cls!(NSColor), whiteColor] } else { msg![cls!(NSColor), blackColor] };
        let strip: Id = msg![cls!(NSColor), colorWithWhite: if dark { 0.12f64 } else { 0.94 }, alpha: 1.0f64];
        call![strip, setFill];
        call![id![cls!(NSBezierPath), bezierPathWithRoundedRect: rect(0.0, 0.0, w, h), xRadius: 7.0f64, yRadius: 7.0f64], fill];
        let glyph = meter_glyph(session / 100.0, weekly / 100.0);
        let label = ns(&printf_f64(c"%.0f%%", session));
        unsafe extern "C" fn tint(block: *const Block<(Id, Id)>, r: CGRect) -> bool {
            let (glyph, ink) = unsafe { Block::captured(block) };
            unsafe {
                call![glyph, drawInRect: r];
                call![ink, set];
            }
            unsafe { NSRectFillUsingOperation(r, NS_COMPOSITING_OPERATION_SOURCE_ATOP) };
            true
        }
        let handler = Block::on_stack(tint as *const c_void, (glyph, ink));
        let glyph_size: CGSize = msg![glyph, size];
        let tinted: Id = msg![cls!(NSImage), imageWithSize: glyph_size, flipped: false, drawingHandler: handler.as_id()];
        let text = text_style(id![cls!(NSFont), monospacedDigitSystemFontOfSize: 13.0f64, weight: NSFontWeightRegular], ink);
        let gw = glyph_size.width;
        let x = round((w - (gw + 5.0 + text_width(label.id(), text.id()))) / 2.0);
        call![tinted, drawInRect: rect(x, (h - 13.0) / 2.0, gw, 13.0)];
        call![label, drawAtPoint: point(x + gw + 5.0, (h - 16.0) / 2.0 - 0.5), withAttributes: text.id()];
        call![cls!(NSGraphicsContext), restoreGraphicsState];
    }
    write_png(rep.id(), path)
}

/// The renders, which run without the app. None when the arguments ask for neither.
pub fn run_render(argc: i32, argv: *const *const c_char) -> Option<i32> {
    let arg = |i: i32| unsafe { *argv.add(i as usize) };
    let is = |i: i32, flag: &CStr| unsafe { strcmp(arg(i), flag.as_ptr()) == 0 };
    let text = |i: i32| crate::delegate::arg_text(arg(i));
    if argc >= 3 && is(1, c"--render-bar") {
        let dark = argc >= 4 && is(3, c"--dark");
        let first = if dark { 4 } else { 3 };
        let two = argc > first + 1;
        let session = if two { unsafe { atof(arg(first)) } } else { 38.0 };
        let weekly = if two { unsafe { atof(arg(first + 1)) } } else { 52.0 };
        return Some(render_bar(&text(2), dark, session, weekly));
    }
    if argc >= 3 && is(1, c"--render") {
        let (mut dark, mut demo, mut stale, mut settings) = (false, false, false, false);
        let mut day: isize = -1;
        let mut notice = 0;
        let mut i = 3;
        while i < argc {
            if is(i, c"--dark") {
                dark = true;
            }
            if is(i, c"--demo") {
                demo = true;
            }
            if is(i, c"--stale") {
                stale = true;
            }
            if is(i, c"--settings") {
                settings = true;
            }
            if is(i, c"--day") && i + 1 < argc {
                i += 1;
                day = unsafe { atoi(arg(i)) } as isize;
            }
            if is(i, c"--notice") && i + 1 < argc {
                i += 1;
                notice = unsafe { atoi(arg(i)) };
            }
            i += 1;
        }
        return Some(render_card(&text(2), dark, day, demo, stale, settings, notice));
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Tests in the running app

/// The app's arguments, for the hooks that start once it has launched.
fn arguments() -> Vec<String> {
    let (argc, argv) = crate::ARGS.0.get();
    (0..argc).map(|i| crate::delegate::arg_text(unsafe { *argv.add(i as usize) })).collect()
}

pub fn on_launch(app: &App) {
    let args = arguments();
    let index = |flag: &str| args.iter().position(|a| a == flag);
    if index("--demo").is_some() {
        // demo numbers only: nothing is fetched
        app.demo.set(true);
        app.apply(demo_snapshot(now_seconds()));
    }
    if let Some(soak) = index("--soak") {
        if soak + 1 < args.len() {
            let cycles = args[soak + 1].parse::<i32>().unwrap_or(0);
            Queue::main().run_after(8.0, move || run_soak(cycles));
        }
    }
    if index("--notify-test").is_some() {
        app.demo.set(true); // no fetching: the test feeds its own numbers
        Queue::main().run_after(1.0, run_notify_test);
    }
    if let Some(clicks) = index("--click-test") {
        app.demo.set(true);
        app.apply(demo_snapshot(now_seconds()));
        let png = args.get(clicks + 1).cloned();
        Queue::main().run_after(1.0, move || run_click_test(png));
    }
}

macro_rules! imp {
    ($f:expr) => {
        $f as *const c_void
    };
}

pub fn add_methods(d: &mut ClassDecl) {
    unsafe {
        d.method(sel!("soakHover:"), imp!(soak_hover), c"v@:@");
        d.method(sel!("soakFlip:"), imp!(soak_flip), c"v@:@");
        d.method(sel!("soakClose:"), imp!(soak_close), c"v@:@");
        d.method(sel!("clickStep:"), imp!(click_step), c"v@:@");
    }
}

fn timer(interval: f64, selector: Sel, user_info: Id, repeats: bool) -> Id {
    unsafe {
        let timer: Id = msg![
            cls!(NSTimer),
            timerWithTimeInterval: interval,
            target: app().delegate,
            selector: selector,
            userInfo: user_info,
            repeats: repeats,
        ];
        let run_loop: Id = msg![cls!(NSRunLoop), currentRunLoop];
        call![run_loop, addTimer: timer, forMode: NSRunLoopCommonModes];
        timer
    }
}

/// Opens the menu, on the Mac's built-in display when there is one (out of the way of work on
/// other displays), else at the menu bar item.
fn pop_up_menu() {
    let app = app();
    unsafe {
        let screens: Id = msg![cls!(NSScreen), screens];
        let count: usize = msg![screens, count];
        for i in 0..count {
            let screen: Id = msg![screens, objectAtIndex: i];
            let number: Id = msg![id![screen, deviceDescription], objectForKey: nsstr!("NSScreenNumber")];
            let display: u32 = msg![number, unsignedIntValue];
            if CGDisplayIsBuiltin(display) {
                let frame: CGRect = msg![screen, frame];
                let at = point(frame.max_x() - CARD_WIDTH - 40.0, frame.max_y() - 40.0);
                let _: bool = msg![app.menu, popUpMenuPositioningItem: NIL, atLocation: at, inView: NIL];
                return;
            }
        }
        let _: bool = msg![app.menu, popUpMenuPositioningItem: NIL, atLocation: point(0.0, 0.0), inView: app.status_button()];
    }
}

// Soak test for leaks and growth: each cycle runs a full refresh (log scan, storage, limits; the
// engine still spaces out API calls), opens the menu, sweeps the pointer across the bars, opens and
// closes Settings, closes the menu, then lets the run loop idle briefly, like real use.

static SOAK_DAY: MainThread<Cell<isize>> = MainThread(Cell::new(0));

fn run_soak(cycles: i32) {
    out(&(String::from("soak start: ") + &megabytes(footprint_mb()) + " MB\n"));
    soak_step(1, cycles);
}

fn soak_step(i: i32, cycles: i32) {
    if i > cycles {
        Queue::main().run_after(3.0, || {
            out(&(String::from("soak end (settled): ") + &megabytes(footprint_mb()) + " MB\n"));
            unsafe { exit(0) };
        });
        return;
    }
    {
        let _pool = Pool::new();
        let app = app();
        let snapshot = if app.demo.get() {
            demo_snapshot(now_seconds())
        } else {
            let engine = app.engine;
            let mut snapshot = Snapshot::default();
            app.queue.run_sync(|| {
                let engine = engine;
                let engine = unsafe { &mut *engine.0 };
                engine.refresh(now_seconds(), true);
                snapshot = engine.snapshot().clone();
                unsafe { usageq::os::malloc_zone_pressure_relief(core::ptr::null_mut(), 0) };
            });
            snapshot
        };
        app.apply(snapshot);
        SOAK_DAY.0.set(0);
        timer(0.02, sel!("soakHover:"), NIL, true); // sweep the pointer across the bars
        let flip = timer(0.7, sel!("soakFlip:"), NIL, true); // Settings on, then off again
        timer(1.5, sel!("soakClose:"), flip, false);
        pop_up_menu();
    }
    if i % 10 == 0 {
        let mut line = String::from("cycle ");
        let number = uint(i as u64);
        for _ in number.len()..3 {
            line.push(' ');
        }
        line.push_str(&number);
        line.push_str(": ");
        line.push_str(&megabytes(footprint_mb()));
        line.push_str(" MB\n");
        out(&line);
    }
    Queue::main().run_after(0.25, move || soak_step(i + 1, cycles));
}

unsafe extern "C" fn soak_hover(_: Id, _: Sel, timer: Id) {
    let day = SOAK_DAY.0.get();
    if day < 30 {
        app().card().set_hover_day(day);
        SOAK_DAY.0.set(day + 1);
    } else {
        app().card().set_hover_day(-1);
    }
    if SOAK_DAY.0.get() >= 30 {
        unsafe { call![timer, invalidate] };
    }
}

unsafe extern "C" fn soak_flip(_: Id, _: Sel, _: Id) {
    app().card().toggle_settings();
}

unsafe extern "C" fn soak_close(_: Id, _: Sel, timer: Id) {
    unsafe {
        call![id![timer, userInfo], invalidate];
        call![app().menu, cancelTracking];
    }
}

// `UsageQ --notify-test`: asks macOS for permission (its prompt appears the first time), sends one
// "Session reached 75%" notification through the same code as real alerts, then reports what macOS
// says: permission, alert style (Persistent or Temporary) and whether the notification arrived.

fn notification_center() -> Id {
    unsafe { msg![cls!(UNUserNotificationCenter), currentNotificationCenter] }
}

fn run_notify_test() {
    unsafe extern "C" fn authorized(_: *const Block<()>, granted: bool, error: Id) {
        let mut detail = String::new();
        if !error.is_null() {
            detail.push_str(" (");
            detail.push_str(&rust_string(unsafe { msg![error, localizedDescription] }));
            detail.push(')');
        }
        Queue::main().run(move || {
            out(&(String::from("permission: ") + if granted { "allowed" } else { "not allowed" } + &detail + "\n"));
            if granted {
                let now = now_seconds();
                let session = LimitWindow {
                    title: String::from("Session"),
                    used_percent: 75.0,
                    resets_at: (now + 2 * 3600) / 60 * 60,
                    window_minutes: 300,
                    is_session: true,
                };
                post(&Alert { window: session, percent: 75 }, now);
            }
            Queue::main().run_after(2.0, move || {
                let handler = Block::on_stack(settings_read as *const c_void, granted);
                unsafe { call![notification_center(), getNotificationSettingsWithCompletionHandler: handler.as_id()] };
            });
        });
    }
    unsafe extern "C" fn settings_read(block: *const Block<bool>, settings: Id) {
        let granted = unsafe { Block::captured(block) };
        let style: isize = unsafe { msg![settings, alertStyle] };
        let name = match style {
            UN_ALERT_STYLE_ALERT => "Persistent",
            UN_ALERT_STYLE_BANNER => "Temporary",
            _ => "none",
        };
        out(&(String::from("alert style: ") + name + "\n"));
        let handler = Block::on_stack(delivered as *const c_void, granted);
        unsafe { call![notification_center(), getDeliveredNotificationsWithCompletionHandler: handler.as_id()] };
    }
    unsafe extern "C" fn delivered(block: *const Block<bool>, notifications: Id) {
        let granted = unsafe { Block::captured(block) };
        let count: usize = unsafe { msg![notifications, count] };
        out(&(String::from("delivered: ") + &uint(count as u64) + "\n"));
        for i in 0..count {
            unsafe {
                let n: Id = msg![notifications, objectAtIndex: i];
                let content: Id = msg![id![n, request], content];
                let title = rust_string(msg![content, title]);
                let body = rust_string(msg![content, body]);
                out(&(String::from("  ") + &title + " \u{B7} " + &body + "\n"));
            }
        }
        unsafe { exit(if granted { 0 } else { 1 }) };
    }
    let center = notification_center();
    let handler = Block::on_stack(authorized as *const c_void, ());
    unsafe {
        call![center, setDelegate: app().delegate];
        call![center, requestAuthorizationWithOptions: UN_AUTHORIZATION_OPTION_ALERT, completionHandler: handler.as_id()];
    }
}

// `UsageQ --click-test [out.png]`: opens the menu on demo numbers and uses the card the way a
// person would, checking each result while the menu stays open. `quit` or `cmdq` instead of a path
// checks that the power button or ⌘Q quits.

struct ClickTest {
    steps: Vec<Box<dyn Fn()>>,
    next: Cell<usize>,
}

static CLICK_TEST: MainThread<OnceCell<ClickTest>> = MainThread(OnceCell::new());
static FAILURES: MainThread<Cell<i32>> = MainThread(Cell::new(0));

fn check(ok: bool, what: &str) {
    out(&(String::from(if ok { "pass  " } else { "FAIL  " }) + what + "\n"));
    if !ok {
        FAILURES.0.set(FAILURES.0.get() + 1);
    }
}

fn mouse_event(kind: usize, p: CGPoint) -> Id {
    let view = app().card().view();
    unsafe {
        let location: CGPoint = msg![view, convertPoint: p, toView: NIL];
        let uptime: f64 = msg![id![cls!(NSProcessInfo), processInfo], systemUptime];
        let window: Id = msg![view, window];
        let number: isize = msg![window, windowNumber];
        msg![
            cls!(NSEvent),
            mouseEventWithType: kind,
            location: location,
            modifierFlags: 0usize,
            timestamp: uptime,
            windowNumber: number,
            context: NIL,
            eventNumber: 0isize,
            clickCount: if kind == NS_EVENT_TYPE_MOUSE_MOVED { 0isize } else { 1 },
            pressure: if kind == NS_EVENT_TYPE_LEFT_MOUSE_DOWN { 1.0f32 } else { 0.0 },
        ]
    }
}

fn post_mouse(kind: usize, p: CGPoint) {
    unsafe { call![ns_app(), postEvent: mouse_event(kind, p), atStart: false] };
}

/// Straight to the card; AppKit also follows the real cursor.
fn hover(p: CGPoint) {
    app().card().mouse_moved(mouse_event(NS_EVENT_TYPE_MOUSE_MOVED, p));
}

fn click(target: isize) {
    let r = app().card().rect_for_target(target);
    let p = point(r.mid_x(), r.mid_y());
    post_mouse(NS_EVENT_TYPE_MOUSE_MOVED, p);
    post_mouse(NS_EVENT_TYPE_LEFT_MOUSE_DOWN, p);
    post_mouse(NS_EVENT_TYPE_LEFT_MOUSE_UP, p);
}

/// Like a keyboard, to this app only.
fn press(code: u16, flags: u64) {
    for down in [true, false] {
        unsafe {
            let e = CGEventCreateKeyboardEvent(core::ptr::null_mut(), code, down);
            CGEventSetFlags(e, flags);
            CGEventPostToPid(getpid(), e);
            CFRelease(e);
        }
    }
}

/// Digits, commas and Return, by virtual key code.
fn type_text(text: &str) {
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    for c in text.bytes() {
        let code = match c {
            b',' => 43,
            b'\n' => 36,
            b'x' => 7,
            _ => DIGITS[(c - b'0') as usize],
        };
        press(code, 0);
    }
}

fn notify_at() -> String {
    default_string("notifyAt")
}

fn menu_open() -> bool {
    app().menu_open.get()
}

fn card() -> &'static Card {
    app().card()
}

fn run_click_test(png: Option<String>) {
    let defaults = defaults();
    let (saved_minutes, saved_notify) = unsafe {
        (
            Obj::from_borrowed(msg![defaults, objectForKey: ns_key("refreshMinutes").id()]),
            Obj::from_borrowed(msg![defaults, objectForKey: ns_key("notifyAt").id()]),
        )
    };
    let mode = png.clone().unwrap_or_default();
    let quit = mode == "quit" || mode == "cmdq";
    let mut steps: Vec<Box<dyn Fn()>> = Vec::new();
    macro_rules! step {
        ($($body:tt)*) => {
            steps.push(Box::new(move || { $($body)* }));
        };
    }
    if quit {
        if mode == "cmdq" {
            step!(press(12, EVENT_FLAG_MASK_COMMAND)); // ⌘Q
        } else {
            step!(click(TARGET_QUIT));
        }
    } else {
        step!(click(TARGET_SETTINGS));
        step!(check(card().showing_settings() && menu_open(), "the gear opens Settings in the card; the menu stays open"));
        step!(click(TARGET_NOTIFY));
        step!(check(card().editing_notify() && menu_open(), "clicking Notify at starts typing"));
        step!(type_text("50,7x5\n")); // the x is refused
        step!(check(
            notify_at() == "50,75" && !card().editing_notify() && menu_open(),
            "typing 50,75 and Return saves it; letters are refused"
        ));
        step!(click(TARGET_NOTIFY));
        step!(press(124, 0); type_text(",90\n")); // Right arrow: the caret moves to the end
        step!(check(notify_at() == "50,75,90", "the arrow keys move the caret to add a value"));
        step!(click(TARGET_NOTIFY));
        step!(press(51, 0); type_text("\n")); // Delete removes the selected value
        step!(check(notify_at().is_empty() && menu_open(), "clearing the field turns it off"));
        step!(click(TARGET_NOTIFY));
        step!(type_text("60")); // no Return: the next click saves it
        step!(click(TARGET_INTERVAL + 60));
        step!(check(refresh_minutes() == 60 && menu_open(), "a refresh interval can be picked"));
        step!(click(TARGET_INTERVAL));
        step!(check(refresh_minutes() == 0 && menu_open(), "automatic refresh can be turned off"));
        step!(check(notify_at() == "60", "clicking elsewhere saves what was typed"));
        let snapshot_path = png.clone();
        step!(
            if let Some(path) = &snapshot_path {
                let view = card().view();
                unsafe {
                    let bounds: CGRect = msg![view, bounds];
                    let rep: Id = msg![view, bitmapImageRepForCachingDisplayInRect: bounds];
                    call![view, cacheDisplayInRect: bounds, toBitmapImageRep: rep];
                    write_png(rep, path);
                }
            }
            click(TARGET_DONE);
        );
        step!(check(!card().showing_settings() && menu_open(), "Done goes back to Spending"));
        step!(
            let chart = card().chart_rect();
            hover(point(chart.origin.x + chart.size.width * (26.5 / 30.0), chart.mid_y()));
        );
        step!(check(card().hover_day() == 26, "hovering a bar picks its day"));
        step!(
            let r = card().box_rect();
            hover(point(r.mid_x(), r.mid_y()));
        );
        step!(check(card().hover_day() == 26, "the day stays while reading its box"));
        step!(hover(point(40.0, card().box_rect().max_y() + 30.0)));
        step!(check(card().hover_day() == -1, "away from the chart the box shows the last 30 days"));
        step!(click(TARGET_SETTINGS));
        step!(click(TARGET_SETTINGS));
        step!(check(!card().showing_settings() && menu_open(), "the gear also closes Settings"));
        step!(click(TARGET_SETTINGS));
        step!(click(TARGET_NOTIFY));
        step!(type_text("70")); // the menu closes next, mid-typing
    }
    let count = steps.len();
    if CLICK_TEST.0.set(ClickTest { steps, next: Cell::new(0) }).is_err() {
        return;
    }
    let timer = timer(0.5, sel!("clickStep:"), NIL, true);
    pop_up_menu();
    unsafe { call![timer, invalidate] };
    if quit {
        // the menu closed and the app is still here
        Queue::main().run_after(2.0, move || {
            check(false, &(mode + " quits"));
            unsafe { exit(1) };
        });
        return;
    }
    let next = CLICK_TEST.0.get().map_or(0, |t| t.next.get());
    check(next == count, "every step ran with the menu open");
    check(!card().showing_settings(), "closing the menu resets the card");
    check(notify_at() == "70", "closing the menu while typing keeps what was typed");
    unsafe {
        match &saved_minutes {
            Some(value) => call![defaults, setObject: value.id(), forKey: ns_key("refreshMinutes").id()],
            None => call![defaults, removeObjectForKey: ns_key("refreshMinutes").id()],
        }
        match &saved_notify {
            Some(value) => call![defaults, setObject: value.id(), forKey: ns_key("notifyAt").id()],
            None => call![defaults, removeObjectForKey: ns_key("notifyAt").id()],
        }
    }
    let failures = FAILURES.0.get();
    out(if failures != 0 { "click test FAILED\n" } else { "click test passed\n" });
    unsafe { exit(if failures != 0 { 1 } else { 0 }) };
}

unsafe extern "C" fn click_step(_: Id, _: Sel, _: Id) {
    let Some(test) = CLICK_TEST.0.get() else { return };
    let next = test.next.get();
    if next < test.steps.len() {
        test.next.set(next + 1);
        (test.steps[next])();
    } else {
        unsafe { call![app().menu, cancelTracking] };
    }
}
