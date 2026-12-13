//! The app: the menu bar item and its menu, refreshes on a background queue, Notify at
//! notifications and launch at login.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::{CStr, c_void};
use core::ptr;

use usageq::alerts::{Alert, AlertTracker, format_thresholds, parse_thresholds};
use usageq::engine::{Engine, NoticeKind, Snapshot};
use usageq::format::{format_countdown, format_percent};
use usageq::os::{fabs, floor, malloc_zone_pressure_relief};
use usageq::usage::effective_window;
use usageq::util::{clamp, int, now_seconds, printf_f64};

use crate::MainThread;
use crate::card::{CARD_WIDTH, Card, CardActions, card_of, create_card};
use crate::draw::{clock_time, meter_glyph, ns};
use crate::sys::appkit::*;
use crate::sys::cg::*;
use crate::sys::dispatch::{QOS_CLASS_BACKGROUND, QOS_CLASS_USER_INITIATED, Queue};
use crate::sys::objc::*;

const APP_NAME: &str = "Usage?";
const REFRESH_MINUTES_KEY: &str = "refreshMinutes";
const LOGIN_CONFIGURED_KEY: &str = "loginItemConfigured";
const NOTIFY_AT_KEY: &str = "notifyAt"; // "50,75"
const NOTIFY_STATE_KEY: &str = "notifyState"; // thresholds already announced, see AlertTracker

/// The engine, used only on the refresh queue (one job at a time).
#[derive(Clone, Copy)]
pub struct EnginePtr(pub *mut Engine);
unsafe impl Send for EnginePtr {}

pub struct App {
    pub delegate: Id,
    status_item: Obj,
    pub menu: Obj,
    card_item: Obj,
    card_view: Obj,
    refresh_timer: ObjCell,
    sign_in_timer: ObjCell, // while waiting for Claude Code's sign-in
    clock_timer: ObjCell,
    pub queue: Queue,
    pub engine: EnginePtr,
    snapshot: RefCell<Rc<Snapshot>>,
    glyph_key: RefCell<String>,
    refreshing: Cell<bool>,
    pending: Cell<bool>,
    pending_for_menu: Cell<bool>,
    pub menu_open: Cell<bool>,
    thresholds: RefCell<Vec<i32>>, // Notify at
    alerts: RefCell<AlertTracker>,
    notify_allowed: Cell<bool>,
    notify_blocked: Cell<bool>,
    pub demo: Cell<bool>, // dev tests: keep the demo numbers, never fetch
}

static APP: MainThread<OnceCell<App>> = MainThread(OnceCell::new());
static CLASS: MainThread<OnceCell<Id>> = MainThread(OnceCell::new());

pub fn app() -> &'static App {
    APP.0.get().unwrap_or_else(|| unsafe { usageq::os::abort() })
}

pub fn ns_app() -> Id {
    unsafe { msg![cls!(NSApplication), sharedApplication] }
}

pub fn defaults() -> Id {
    unsafe { msg![cls!(NSUserDefaults), standardUserDefaults] }
}

pub fn ns_key(key: &str) -> Obj {
    ns(key)
}

/// A string from the user defaults ("" when unset).
pub fn default_string(key: &str) -> String {
    unsafe { rust_string(msg![defaults(), stringForKey: ns_key(key).id()]) }
}

fn log_error(prefix: Id, error: Id) {
    unsafe {
        let description: Id = msg![error, localizedDescription];
        NSLog(prefix, description);
    }
}

fn notification_center() -> Id {
    unsafe { msg![cls!(UNUserNotificationCenter), currentNotificationCenter] }
}

fn login_service() -> Id {
    unsafe { msg![cls!(SMAppService), mainAppService] }
}

/// Answers the card's questions for the running app.
struct AppActions;

static APP_ACTIONS: AppActions = AppActions;

impl CardActions for AppActions {
    fn refresh_minutes(&self) -> isize {
        refresh_minutes()
    }

    fn set_refresh_minutes(&self, minutes: isize) {
        unsafe {
            let stored = if minutes > 0 { minutes } else { -1 };
            call![defaults(), setInteger: stored, forKey: ns_key(REFRESH_MINUTES_KEY).id()];
        }
        app().schedule_refresh_timer();
    }

    fn launches_at_login(&self) -> bool {
        let status: isize = unsafe { msg![login_service(), status] };
        status == SM_APP_SERVICE_STATUS_ENABLED
    }

    fn toggle_launch_at_login(&self) {
        unsafe {
            let service = login_service();
            let mut error: Id = NIL;
            let status: isize = msg![service, status];
            let _: bool = if status == SM_APP_SERVICE_STATUS_ENABLED {
                msg![service, unregisterAndReturnError: &mut error as *mut Id]
            } else {
                msg![service, registerAndReturnError: &mut error as *mut Id]
            };
            if !error.is_null() {
                log_error(nsstr!("Usage?: launch at login: %@"), error);
            }
        }
    }

    fn reveal_data(&self) {
        unsafe { call![app().menu, cancelTracking] };
        Queue::main().run(|| unsafe {
            let home: Id = NSHomeDirectory();
            let path: Id = msg![home, stringByAppendingPathComponent: nsstr!(".claude")];
            let url: Id = msg![cls!(NSURL), fileURLWithPath: path];
            let urls: Id = msg![cls!(NSArray), arrayWithObject: url];
            let workspace: Id = msg![cls!(NSWorkspace), sharedWorkspace];
            call![workspace, activateFileViewerSelectingURLs: urls];
        });
    }

    fn quit(&self) {
        unsafe { call![app().menu, cancelTracking] };
        Queue::main().run(|| unsafe { call![ns_app(), terminate: NIL] });
    }

    fn needs_resize(&self) {
        app().resize_card();
    }

    fn notify_at(&self) -> String {
        format_thresholds(&app().thresholds.borrow())
    }

    fn set_notify_at(&self, text: &str) {
        let app = app();
        *app.thresholds.borrow_mut() = parse_thresholds(text);
        unsafe {
            let value = ns(&self.notify_at());
            call![defaults(), setObject: value.id(), forKey: ns_key(NOTIFY_AT_KEY).id()];
        }
        if app.demo.get() {
            return;
        }
        if !app.thresholds.borrow().is_empty() {
            app.request_notifications();
        }
    }

    fn notifications_blocked(&self) -> bool {
        app().notify_blocked.get()
    }
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    fn NSHomeDirectory() -> Id;
}

/// 5, 15 or 60 minutes, or 0 when automatic refresh is off (stored as -1). Choices from older
/// versions (1 and 2 minutes) become 5.
pub fn refresh_minutes() -> isize {
    let stored: isize = unsafe { msg![defaults(), integerForKey: ns_key(REFRESH_MINUTES_KEY).id()] };
    if stored < 0 {
        return 0;
    }
    if stored == 15 || stored == 60 { stored } else { 5 }
}

/// A repeating timer on the main run loop that sends `selector` to the app delegate.
fn scheduled_timer(interval: f64, selector: Sel, tolerance: f64) -> Option<Obj> {
    unsafe {
        let timer: Id = msg![
            cls!(NSTimer),
            scheduledTimerWithTimeInterval: interval,
            target: app().delegate,
            selector: selector,
            userInfo: NIL,
            repeats: true,
        ];
        call![timer, setTolerance: tolerance];
        Obj::from_borrowed(timer)
    }
}

impl App {
    pub fn card(&self) -> &'static Card {
        card_of(self.card_view.id())
    }

    pub fn status_button(&self) -> Id {
        unsafe { msg![self.status_item, button] }
    }

    fn new(delegate: Id) -> App {
        unsafe {
            // Background QoS keeps routine refreshes on the efficiency cores; see refresh_for_menu.
            let queue = Queue::serial(c"usageq.refresh", QOS_CLASS_BACKGROUND);
            let engine = EnginePtr(alloc::boxed::Box::into_raw(alloc::boxed::Box::new(Engine::default())));

            let bar: Id = msg![cls!(NSStatusBar), systemStatusBar];
            let item: Id = msg![bar, statusItemWithLength: NS_VARIABLE_STATUS_ITEM_LENGTH];
            let status_item = Obj::from_borrowed(item).unwrap_or_else(|| usageq::os::abort());
            let button: Id = msg![item, button];
            call![button, setImagePosition: NS_IMAGE_LEADING];
            call![button, setFont: id![cls!(NSFont), monospacedDigitSystemFontOfSize: 0.0f64, weight: NSFontWeightRegular]];
            call![button, setTitle: nsstr!("\u{2013}")];

            // The menu: the card, and a hidden item that keeps ⌘Q working while it is open.
            let menu: Id = msg![cls!(NSMenu), alloc];
            let menu: Id = msg![menu, initWithTitle: ns(APP_NAME).id()];
            call![menu, setDelegate: delegate];
            call![menu, setAutoenablesItems: false];
            let card_view = create_card(&APP_ACTIONS);
            let height = card_of(card_view.id()).preferred_height();
            call![card_view, setFrameSize: size(CARD_WIDTH, height)];
            let card_item: Id = msg![cls!(NSMenuItem), new];
            call![card_item, setView: card_view.id()];
            call![menu, addItem: card_item];
            let quit_key: Id = msg![cls!(NSMenuItem), alloc];
            let quit_key: Id = msg![quit_key, initWithTitle: nsstr!("Quit"), action: sel!("quit:"), keyEquivalent: nsstr!("q")];
            call![quit_key, setTarget: delegate];
            call![quit_key, setHidden: true];
            call![quit_key, setAllowsKeyEquivalentWhenHidden: true];
            call![menu, addItem: quit_key];
            drop(Obj::from_owned(quit_key));

            App {
                delegate,
                status_item,
                menu: Obj::from_owned(menu).unwrap_or_else(|| usageq::os::abort()),
                card_item: Obj::from_owned(card_item).unwrap_or_else(|| usageq::os::abort()),
                card_view,
                refresh_timer: ObjCell::new(),
                sign_in_timer: ObjCell::new(),
                clock_timer: ObjCell::new(),
                queue,
                engine,
                snapshot: RefCell::new(Rc::new(Snapshot::default())),
                glyph_key: RefCell::new(String::new()),
                refreshing: Cell::new(false),
                pending: Cell::new(false),
                pending_for_menu: Cell::new(false),
                menu_open: Cell::new(false),
                thresholds: RefCell::new(Vec::new()),
                alerts: RefCell::new(AlertTracker::default()),
                notify_allowed: Cell::new(false),
                notify_blocked: Cell::new(false),
                demo: Cell::new(false),
            }
        }
    }

    fn did_finish_launching(&self) {
        unsafe {
            call![self.status_item, setMenu: self.menu.id()];
        }
        self.update_status_item();
        self.configure_login_item_on_first_run();
        self.schedule_refresh_timer();
        *self.thresholds.borrow_mut() = parse_thresholds(&default_string(NOTIFY_AT_KEY));
        self.alerts.borrow_mut().load(&default_string(NOTIFY_STATE_KEY));
        if !self.thresholds.borrow().is_empty() {
            self.request_notifications();
        }
        unsafe {
            let workspace: Id = msg![cls!(NSWorkspace), sharedWorkspace];
            let center: Id = msg![workspace, notificationCenter];
            call![
                center,
                addObserver: self.delegate,
                selector: sel!("didWake:"),
                name: NSWorkspaceDidWakeNotification,
                object: NIL,
            ];
        }
        #[cfg(feature = "dev")]
        crate::dev::on_launch(self);
        self.refresh_for_menu(false);
    }

    // -----------------------------------------------------------------------------------------
    // Menu

    /// Menu bar: two capsules (session, weekly) and the session's used share.
    fn update_status_item(&self) {
        let now = now_seconds();
        let (mut session, mut weekly) = (-1.0f64, -1.0f64);
        let mut tips = String::new();
        for raw in &self.snapshot.borrow().windows {
            let w = effective_window(raw, now);
            let used = clamp(w.used_percent, 0.0, 100.0);
            if w.is_session && session < 0.0 {
                session = used;
            } else if !w.is_session && weekly < 0.0 {
                weekly = used;
            }
            if !tips.is_empty() {
                tips.push('\n');
            }
            tips.push_str(&w.title);
            tips.push_str(": ");
            tips.push_str(&format_percent(used));
            tips.push_str(" used");
        }
        let shown = if session >= 0.0 { session } else { weekly };
        let mut key = printf_f64(c"%.0f", session);
        key.push('/');
        key.push_str(&printf_f64(c"%.0f", weekly));
        let button = self.status_button();
        unsafe {
            if *self.glyph_key.borrow() != key {
                *self.glyph_key.borrow_mut() = key;
                call![button, setImage: meter_glyph(session / 100.0, weekly / 100.0)];
            }
            let title = if shown < 0.0 { String::from("\u{2013}") } else { format_percent(shown) };
            if rust_string(msg![button, title]) != title {
                call![button, setTitle: ns(&title).id()];
            }
            let tip = if tips.is_empty() { String::from(APP_NAME) } else { tips };
            call![button, setToolTip: ns(&tip).id()];
        }
    }

    pub fn resize_card(&self) {
        let height = self.card().preferred_height();
        unsafe {
            let frame: CGRect = msg![self.card_view, frame];
            if fabs(height - frame.size.height) > 0.5 {
                call![self.card_view, setFrameSize: size(CARD_WIDTH, height)];
                if self.menu_open.get() {
                    call![self.menu, itemChanged: self.card_item.id()];
                }
            }
        }
    }

    fn menu_needs_update(&self) {
        self.resize_card();
        unsafe { call![self.card_view, setNeedsDisplay: true] };
    }

    fn menu_will_open(&self) {
        self.menu_open.set(true);
        // Every click checks for fresh numbers (the engine spaces out API calls) and measures disk use.
        self.refresh_for_menu(true);
        if !self.thresholds.borrow().is_empty() {
            self.read_notification_permission();
        }
        // Countdowns and pace move once a minute, so redraw just after each minute turns.
        unsafe {
            let now: f64 = msg![id![cls!(NSDate), date], timeIntervalSince1970];
            let fire: Id = msg![cls!(NSDate), dateWithTimeIntervalSince1970: floor(now / 60.0) * 60.0 + 60.05];
            let timer: Id = msg![cls!(NSTimer), alloc];
            let timer: Id = msg![
                timer,
                initWithFireDate: fire,
                interval: 60.0f64,
                target: self.delegate,
                selector: sel!("clockTick:"),
                userInfo: NIL,
                repeats: true,
            ];
            call![timer, setTolerance: 0.2f64];
            let run_loop: Id = msg![cls!(NSRunLoop), currentRunLoop];
            call![run_loop, addTimer: timer, forMode: NSRunLoopCommonModes];
            self.clock_timer.set(Obj::from_owned(timer));
        }
    }

    fn menu_did_close(&self) {
        self.menu_open.set(false);
        if let Some(timer) = self.clock_timer.take() {
            unsafe { call![timer, invalidate] };
        }
        self.card().reset(); // the next open starts on the main view
        self.resize_card();
    }

    // -----------------------------------------------------------------------------------------
    // Notifications

    /// Asks once (macOS shows its prompt the first time); after that it only reports the answer.
    fn request_notifications(&self) {
        if self.demo.get() {
            return;
        }
        unsafe extern "C" fn done(_: *const Block<()>, granted: bool, _: Id) {
            Queue::main().run(move || app().notifications_allowed(granted));
        }
        let handler = Block::on_stack(done as *const c_void, ());
        unsafe {
            let center = notification_center();
            call![center, setDelegate: self.delegate];
            call![center, requestAuthorizationWithOptions: UN_AUTHORIZATION_OPTION_ALERT, completionHandler: handler.as_id()];
        }
    }

    fn read_notification_permission(&self) {
        if self.demo.get() {
            return;
        }
        unsafe extern "C" fn done(_: *const Block<()>, settings: Id) {
            let status: isize = unsafe { msg![settings, authorizationStatus] };
            Queue::main().run(move || {
                if status == UN_AUTHORIZATION_STATUS_NOT_DETERMINED {
                    app().request_notifications();
                } else {
                    app().notifications_allowed(status == UN_AUTHORIZATION_STATUS_AUTHORIZED);
                }
            });
        }
        let handler = Block::on_stack(done as *const c_void, ());
        unsafe { call![notification_center(), getNotificationSettingsWithCompletionHandler: handler.as_id()] };
    }

    fn notifications_allowed(&self, allowed: bool) {
        let changed = allowed != self.notify_allowed.get() || allowed == self.notify_blocked.get();
        self.notify_allowed.set(allowed);
        self.notify_blocked.set(!allowed);
        if changed {
            unsafe { call![self.card_view, setNeedsDisplay: true] };
        }
        self.check_alerts();
    }

    /// After each refresh: a notification for every limit that reached one of the Notify at values.
    fn check_alerts(&self) {
        let snapshot = self.snapshot.borrow().clone();
        if self.thresholds.borrow().is_empty() || !self.notify_allowed.get() || snapshot.updated_at == 0 {
            return;
        }
        let now = now_seconds();
        let alerts = self.alerts.borrow_mut().check(&snapshot.windows, &self.thresholds.borrow(), now);
        if alerts.is_empty() {
            return;
        }
        for alert in &alerts {
            post(alert, now);
        }
        let state = self.alerts.borrow().save();
        unsafe { call![defaults(), setObject: ns(&state).id(), forKey: ns_key(NOTIFY_STATE_KEY).id()] };
    }

    // -----------------------------------------------------------------------------------------
    // Refresh

    /// Timer, wake and launch refreshes run at background QoS. Opening the menu also measures disk
    /// use and runs at user-initiated QoS, because someone is looking at the card.
    pub fn refresh_for_menu(&self, for_menu: bool) {
        if self.demo.get() {
            return;
        }
        if self.refreshing.get() {
            // run once more when the current refresh lands
            self.pending.set(true);
            self.pending_for_menu.set(self.pending_for_menu.get() || for_menu);
            if for_menu {
                // lifts the refresh already running to the priority of the one waiting on it
                self.queue.run_at(QOS_CLASS_USER_INITIATED, || {});
            }
            return;
        }
        self.refreshing.set(true);
        let engine = self.engine;
        let work = move || {
            let engine = engine; // the whole wrapper, which is Send
            let engine = unsafe { &mut *engine.0 };
            engine.refresh(now_seconds(), for_menu);
            let snapshot = engine.snapshot().clone();
            unsafe { malloc_zone_pressure_relief(ptr::null_mut(), 0) }; // hand scan buffers back to the system
            Queue::main().run(move || app().refresh_landed(snapshot));
        };
        if for_menu { self.queue.run_at(QOS_CLASS_USER_INITIATED, work) } else { self.queue.run(work) }
    }

    fn refresh_landed(&self, snapshot: Snapshot) {
        self.refreshing.set(false);
        self.apply(snapshot);
        if self.pending.get() {
            let again = self.pending_for_menu.get();
            self.pending.set(false);
            self.pending_for_menu.set(false);
            self.refresh_for_menu(again);
        }
    }

    pub fn apply(&self, snapshot: Snapshot) {
        let snapshot = Rc::new(snapshot);
        *self.snapshot.borrow_mut() = snapshot.clone();
        self.card().show_snapshot(snapshot);
        self.resize_card();
        self.update_status_item();
        self.check_alerts();
        self.watch_sign_in();
    }

    /// While Claude Code's sign-in is missing or ran out, look for a new one every minute. Each
    /// look reads the Keychain locally; Usage? calls Claude only once a new sign-in shows up.
    fn watch_sign_in(&self) {
        let kind = self.snapshot.borrow().notice_kind;
        let waiting = (kind == NoticeKind::Renew || kind == NoticeKind::SignedOut) && refresh_minutes() > 0;
        if self.demo.get() {
            return;
        }
        if !waiting {
            if let Some(timer) = self.sign_in_timer.take() {
                unsafe { call![timer, invalidate] };
            }
        } else if self.sign_in_timer.is_nil() {
            self.sign_in_timer.set(scheduled_timer(60.0, sel!("signInTick:"), 10.0));
        }
    }

    fn schedule_refresh_timer(&self) {
        if let Some(timer) = self.refresh_timer.take() {
            unsafe { call![timer, invalidate] };
        }
        let minutes = refresh_minutes();
        if minutes == 0 {
            return; // Off: numbers update when the menu opens
        }
        let interval = minutes as f64 * 60.0;
        self.refresh_timer.set(scheduled_timer(interval, sel!("refreshTick:"), interval / 10.0));
    }

    fn configure_login_item_on_first_run(&self) {
        unsafe {
            let defaults = defaults();
            let key = ns_key(LOGIN_CONFIGURED_KEY);
            let configured: bool = msg![defaults, boolForKey: key.id()];
            let bundle: Id = msg![cls!(NSBundle), mainBundle];
            let path: Id = msg![bundle, bundlePath];
            let in_applications: bool = msg![path, hasPrefix: nsstr!("/Applications/")];
            if configured || !in_applications {
                return;
            }
            let service = login_service();
            let mut error: Id = NIL;
            let status: isize = msg![service, status];
            if status != SM_APP_SERVICE_STATUS_ENABLED {
                let _: bool = msg![service, registerAndReturnError: &mut error as *mut Id];
            }
            if !error.is_null() {
                log_error(nsstr!("Usage?: launch at login: %@"), error);
            }
            call![defaults, setBool: true, forKey: key.id()];
        }
    }
}

/// Posts the notification for one alert.
pub fn post(alert: &Alert, now: i64) {
    let w = &alert.window;
    let mut title = w.title.clone();
    title.push_str(" reached ");
    title.push_str(&int(alert.percent as i64));
    title.push('%');
    let mut body = String::from("Resets ");
    body.push_str(&clock_time(w.resets_at, now));
    body.push_str(" \u{B7} in ");
    body.push_str(&format_countdown(w.resets_at - now));
    let mut identifier = w.title.clone();
    identifier.push(' ');
    identifier.push_str(&int(w.resets_at));
    identifier.push(' ');
    identifier.push_str(&int(alert.percent as i64));
    unsafe extern "C" fn done(_: *const Block<()>, error: Id) {
        if !error.is_null() {
            log_error(nsstr!("Usage?: notification: %@"), error);
        }
    }
    unsafe {
        let content: Id = msg![cls!(UNMutableNotificationContent), new];
        call![content, setTitle: ns(&title).id()];
        call![content, setBody: ns(&body).id()];
        call![content, setThreadIdentifier: ns(&w.title).id()];
        let request: Id =
            msg![cls!(UNNotificationRequest), requestWithIdentifier: ns(&identifier).id(), content: content, trigger: NIL];
        drop(Obj::from_owned(content));
        let handler = Block::on_stack(done as *const c_void, ());
        call![notification_center(), addNotificationRequest: request, withCompletionHandler: handler.as_id()];
    }
}

// ---------------------------------------------------------------------------------------------
// The delegate class

macro_rules! imp {
    ($f:expr) => {
        $f as *const c_void
    };
}

fn delegate_class() -> Id {
    *CLASS.0.get_or_init(|| unsafe {
        let mut d = ClassDecl::new(c"UQAppDelegate", cls!(NSObject));
        d.protocol(c"NSApplicationDelegate");
        d.protocol(c"NSMenuDelegate");
        d.protocol(c"UNUserNotificationCenterDelegate");
        d.method(sel!("applicationDidFinishLaunching:"), imp!(did_finish_launching), c"v@:@");
        d.method(sel!("menuNeedsUpdate:"), imp!(menu_needs_update), c"v@:@");
        d.method(sel!("menuWillOpen:"), imp!(menu_will_open), c"v@:@");
        d.method(sel!("menuDidClose:"), imp!(menu_did_close), c"v@:@");
        d.method(sel!("quit:"), imp!(quit), c"v@:@");
        d.method(sel!("refreshTick:"), imp!(refresh_tick), c"v@:@");
        d.method(sel!("signInTick:"), imp!(refresh_tick), c"v@:@");
        d.method(sel!("clockTick:"), imp!(clock_tick), c"v@:@");
        d.method(sel!("didWake:"), imp!(did_wake), c"v@:@");
        d.method(
            sel!("userNotificationCenter:willPresentNotification:withCompletionHandler:"),
            imp!(will_present),
            c"v@:@@@?",
        );
        #[cfg(feature = "dev")]
        crate::dev::add_methods(&mut d);
        d.register()
    })
}

unsafe extern "C" fn did_finish_launching(this: Id, _: Sel, _: Id) {
    unsafe {
        let bundle: Id = msg![cls!(NSBundle), mainBundle];
        let bundle_id: Id = msg![bundle, bundleIdentifier];
        if !bundle_id.is_null() {
            let running: Id = msg![cls!(NSRunningApplication), runningApplicationsWithBundleIdentifier: bundle_id];
            let count: usize = msg![running, count];
            if count > 1 {
                call![ns_app(), terminate: NIL]; // already running
                return;
            }
        }
    }
    if APP.0.set(App::new(this)).is_err() {
        return;
    }
    app().did_finish_launching();
}

unsafe extern "C" fn menu_needs_update(_: Id, _: Sel, _: Id) {
    app().menu_needs_update();
}

unsafe extern "C" fn menu_will_open(_: Id, _: Sel, _: Id) {
    app().menu_will_open();
}

unsafe extern "C" fn menu_did_close(_: Id, _: Sel, _: Id) {
    app().menu_did_close();
}

unsafe extern "C" fn quit(_: Id, _: Sel, _: Id) {
    unsafe { call![ns_app(), terminate: NIL] };
}

unsafe extern "C" fn refresh_tick(_: Id, _: Sel, _: Id) {
    app().refresh_for_menu(false);
}

unsafe extern "C" fn clock_tick(_: Id, _: Sel, _: Id) {
    unsafe { call![app().card_view, setNeedsDisplay: true] };
}

unsafe extern "C" fn did_wake(_: Id, _: Sel, _: Id) {
    Queue::main().run_after(5.0, || {
        if refresh_minutes() > 0 {
            app().refresh_for_menu(false);
        }
    });
}

// Shown even while the menu is open, when Usage? counts as the active app.
unsafe extern "C" fn will_present(_: Id, _: Sel, _: Id, _: Id, handler: Id) {
    unsafe { call_block_usize(handler, UN_NOTIFICATION_PRESENTATION_OPTION_BANNER | UN_NOTIFICATION_PRESENTATION_OPTION_LIST) };
}

/// Runs the app.
pub fn run() -> i32 {
    let _pool = Pool::new();
    unsafe {
        let ns_app = ns_app();
        // NSApplication holds its delegate weakly; this one lives for good.
        let delegate: Id = msg![delegate_class(), new];
        call![ns_app, setDelegate: delegate];
        let _: bool = msg![ns_app, setActivationPolicy: NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY];
        call![ns_app, run];
    }
    0
}

/// For dev hooks: the text of an argument.
#[allow(dead_code)]
pub fn arg_text(arg: *const core::ffi::c_char) -> String {
    if arg.is_null() {
        return String::new();
    }
    String::from(core::str::from_utf8(unsafe { CStr::from_ptr(arg) }.to_bytes()).unwrap_or(""))
}
