//! The menu's card: the limits, then Spending (or Settings in its place), then the footer, drawn as
//! one custom view. Layout and drawing are one pass (`layout`), so they never disagree.
//!
//! AppKit calls back into the card from inside its own methods (drawing during `displayIfNeeded`,
//! a refresh landing while the mouse is held down), so every field allows shared access and no
//! borrow is held across a call into AppKit.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;

use usageq::engine::{NoticeKind, Snapshot};
use usageq::format::*;
use usageq::os::{ceil, fabs, floor, lround, round};
use usageq::usage::{LimitWindow, Pace, compute_pace, effective_window};
use usageq::util::{clamp, int, local_midnight, now_seconds};

use crate::MainThread;
use crate::draw::*;
use crate::sys::appkit::*;
use crate::sys::cg::*;
use crate::sys::objc::*;

pub const CARD_WIDTH: f64 = 320.0;
const PAD: f64 = 16.0;
const CHART_HEIGHT: f64 = 52.0;
const BOX_HEIGHT: f64 = 10.0 + 17.0 + 2.0 * 16.0 + 8.0;
// Spending and Settings share one slot below the meters, so switching never resizes the menu.
const SECTION_HEIGHT: f64 = 24.0 + 16.0 + 18.0 + 28.0 + CHART_HEIGHT + 5.0 + 22.0 + BOX_HEIGHT;

// Things on the card that react to clicks.
pub const TARGET_NONE: isize = 0;
pub const TARGET_SETTINGS: isize = 1; // gear in the footer
pub const TARGET_QUIT: isize = 2; // power in the footer
pub const TARGET_DONE: isize = 3; // back from Settings
pub const TARGET_LOGIN: isize = 4;
pub const TARGET_REVEAL: isize = 5;
pub const TARGET_NOTIFY: isize = 6; // the Notify at field
pub const TARGET_INTERVAL: isize = 100; // + minutes; + 0 is Off

/// What the card asks of whoever shows it: the app, or fixed answers for renders.
pub trait CardActions {
    fn refresh_minutes(&self) -> isize;
    fn set_refresh_minutes(&self, minutes: isize);
    fn launches_at_login(&self) -> bool;
    fn toggle_launch_at_login(&self);
    fn reveal_data(&self);
    fn quit(&self);
    fn needs_resize(&self);
    fn notify_at(&self) -> String; // "50,75", or empty when off
    fn set_notify_at(&self, text: &str);
    fn notifications_blocked(&self) -> bool; // turned off for Usage? in System Settings
}

fn color(name: &str) -> Id {
    unsafe {
        match name {
            "label" => msg![cls!(NSColor), labelColor],
            "secondary" => msg![cls!(NSColor), secondaryLabelColor],
            "tertiary" => msg![cls!(NSColor), tertiaryLabelColor],
            "separator" => msg![cls!(NSColor), separatorColor],
            "red" => msg![cls!(NSColor), systemRedColor],
            "green" => msg![cls!(NSColor), systemGreenColor],
            "orange" => msg![cls!(NSColor), systemOrangeColor],
            "blue" => msg![cls!(NSColor), systemBlueColor],
            "accent" => msg![cls!(NSColor), controlAccentColor],
            "text background" => msg![cls!(NSColor), textBackgroundColor],
            "placeholder" => msg![cls!(NSColor), placeholderTextColor],
            "white" => msg![cls!(NSColor), whiteColor],
            _ => msg![cls!(NSColor), blackColor],
        }
    }
}

fn with_alpha(color: Id, alpha: f64) -> Id {
    unsafe { msg![color, colorWithAlphaComponent: alpha] }
}

fn mono_digits(size: f64, weight: f64) -> Id {
    unsafe { msg![cls!(NSFont), monospacedDigitSystemFontOfSize: size, weight: weight] }
}

fn system_font(size: f64, weight: f64) -> Id {
    unsafe { msg![cls!(NSFont), systemFontOfSize: size, weight: weight] }
}

fn set_shadow(alpha: f64) {
    unsafe {
        let shadow: Id = msg![cls!(NSShadow), new];
        call![shadow, setShadowColor: id![cls!(NSColor), colorWithWhite: 0.0f64, alpha: alpha]];
        call![shadow, setShadowOffset: size(0.0, -0.5)];
        call![shadow, setShadowBlurRadius: 1.5f64];
        call![shadow, set];
        drop(Obj::from_owned(shadow));
    }
}

fn separator(y: f64) {
    set_fill(color("separator"));
    fill_rect(rect(PAD, y, CARD_WIDTH - 2.0 * PAD, 1.0));
}

struct Styles {
    name: Obj,
    label: Obj,
    big: Obj,
    body: Obj,
    body_strong: Obj,
    secondary: Obj,
    small: Obj,
    footnote: Obj,
    notice_text: Obj,
}

struct Images {
    gear: Option<Obj>,
    gear_hot: Option<Obj>,
    power: Option<Obj>,
    power_hot: Option<Obj>,
    warning: Option<Obj>,
    chevron: Option<Obj>,
}

/// One limit, worded the way it is shown.
struct LimitRow {
    window: LimitWindow,
    pace: Pace,
    used: f64,
    used_text: String, // "38%"
    status: String,    // "12% in reserve", "10% over pace", "Limit reached"...
    status_color: Id,
    resets: String,          // "Resets 6:15 PM · in 2h 29m"
    outlook: Option<String>, // "lasts until reset", "100% by Wed 8:40 AM"; None = no line
    outlook_color: Id,
}

fn make_limit_row(raw: &LimitWindow, now: i64) -> LimitRow {
    let window = effective_window(raw, now);
    let pace = compute_pace(&window, now);
    let used = clamp(window.used_percent, 0.0, 100.0);
    let mut r = LimitRow {
        used_text: format_percent(used),
        window,
        pace,
        used,
        status: String::new(),
        status_color: color("secondary"),
        resets: String::new(),
        outlook: None,
        outlook_color: color("secondary"),
    };
    if r.window.resets_at == 0 {
        r.status = String::from("Not started");
        r.resets = String::from("Starts with your next prompt");
        return r;
    }
    r.resets = String::from("Resets ");
    r.resets.push_str(&clock_time(r.window.resets_at, now));
    r.resets.push_str(" \u{B7} in ");
    r.resets.push_str(&format_countdown(r.window.resets_at - now));
    if r.used >= 100.0 {
        r.status = String::from("Limit reached");
        r.status_color = color("red");
        return r;
    }
    if !r.pace.valid {
        r.status = String::from("Just started");
        return r;
    }
    let delta = unsafe { lround(fabs(r.pace.delta)) };
    if delta == 0 {
        r.status = String::from("On pace");
    } else if r.pace.delta < 0.0 {
        r.status = int(delta);
        r.status.push_str("% in reserve");
        r.status_color = color("green");
    } else {
        r.status = int(delta);
        r.status.push_str("% over pace");
        r.status_color = color("orange");
    }
    if r.pace.lasts_to_reset {
        r.outlook = Some(String::from("lasts until reset"));
        r.outlook_color = color("green");
    } else if r.pace.has_eta {
        let mut text = String::from("100% by ");
        text.push_str(&clock_time(now + r.pace.eta_seconds as i64, now));
        r.outlook = Some(text);
        r.outlook_color = color("orange");
    }
    r
}

pub struct Card {
    view: Id, // the view owns this state
    actions: &'static dyn CardActions,
    snap: RefCell<Rc<Snapshot>>,
    has_data: Cell<bool>,
    settings: Cell<bool>,
    launch_at_login: Cell<bool>,
    editing: Cell<bool>, // typing in Notify at
    field: ObjCell,
    field_rect: Cell<CGRect>,
    chart_rect: Cell<CGRect>,
    box_rect: Cell<CGRect>,
    hover_day: Cell<isize>,
    hover_target: Cell<isize>,
    pressed_target: Cell<isize>,
    targets: RefCell<Vec<(CGRect, isize)>>,
    tracking: ObjCell,
    styles: Styles,
    images: Images,
}

impl Card {
    fn new(view: Id, actions: &'static dyn CardActions) -> Card {
        unsafe {
            let regular = NSFontWeightRegular;
            let semibold = NSFontWeightSemibold;
            let mut rounded = mono_digits(20.0, semibold);
            let descriptor: Id = msg![rounded, fontDescriptor];
            let rounded_descriptor: Id = msg![descriptor, fontDescriptorWithDesign: NSFontDescriptorSystemDesignRounded];
            if !rounded_descriptor.is_null() {
                let font: Id = msg![cls!(NSFont), fontWithDescriptor: rounded_descriptor, size: 20.0f64];
                if !font.is_null() {
                    rounded = font;
                }
            }
            let styles = Styles {
                name: text_style(system_font(13.0, semibold), color("label")),
                label: text_style(system_font(13.0, regular), color("label")),
                big: text_style(rounded, color("label")),
                body: text_style(mono_digits(12.0, regular), color("label")),
                body_strong: text_style(mono_digits(12.0, semibold), color("label")),
                secondary: text_style(mono_digits(12.0, regular), color("secondary")),
                small: text_style(mono_digits(10.5, regular), color("secondary")),
                footnote: text_style(mono_digits(10.5, regular), color("tertiary")),
                notice_text: text_style(system_font(11.5, regular), color("secondary")),
            };
            let images = Images {
                gear: symbol(nsstr!("gearshape"), 13.0, regular, color("secondary")),
                gear_hot: symbol(nsstr!("gearshape.fill"), 13.0, regular, color("label")),
                power: symbol(nsstr!("power"), 13.0, regular, color("secondary")),
                power_hot: symbol(nsstr!("power"), 13.0, regular, color("label")),
                warning: symbol(nsstr!("exclamationmark.triangle.fill"), 11.0, regular, color("orange")),
                chevron: symbol(nsstr!("chevron.right"), 9.0, semibold, color("accent")),
            };
            Card {
                view,
                actions,
                snap: RefCell::new(Rc::new(Snapshot::default())),
                has_data: Cell::new(false),
                settings: Cell::new(false),
                launch_at_login: Cell::new(false),
                editing: Cell::new(false),
                field: ObjCell::new(),
                field_rect: Cell::new(ZERO_RECT),
                chart_rect: Cell::new(ZERO_RECT),
                box_rect: Cell::new(ZERO_RECT),
                hover_day: Cell::new(-1),
                hover_target: Cell::new(TARGET_NONE),
                pressed_target: Cell::new(TARGET_NONE),
                targets: RefCell::new(Vec::new()),
                tracking: ObjCell::new(),
                styles,
                images,
            }
        }
    }

    pub fn view(&self) -> Id {
        self.view
    }

    fn needs_display(&self) {
        unsafe { call![self.view, setNeedsDisplay: true] }
    }

    fn window(&self) -> Id {
        unsafe { msg![self.view, window] }
    }

    fn end_editing_by_resigning(&self) {
        unsafe {
            let _: bool = msg![self.window(), makeFirstResponder: NIL];
        }
    }

    pub fn show_snapshot(&self, snapshot: Rc<Snapshot>) {
        *self.snap.borrow_mut() = snapshot;
        self.has_data.set(true);
        self.needs_display();
    }

    pub fn preferred_height(&self) -> f64 {
        self.layout(false)
    }

    pub fn set_hover_day(&self, day: isize) {
        if day == self.hover_day.get() {
            return;
        }
        self.hover_day.set(day);
        self.needs_display();
    }

    pub fn toggle_settings(&self) {
        if self.editing.get() {
            self.end_editing_by_resigning();
        }
        self.settings.set(!self.settings.get());
        if self.settings.get() {
            self.launch_at_login.set(self.actions.launches_at_login());
        }
        self.hover_day.set(-1);
        self.actions.needs_resize();
        self.needs_display();
    }

    /// The menu closed: the next open starts on the main view.
    pub fn reset(&self) {
        if self.editing.get() {
            // the menu closed while typing: keep what was typed
            self.end_editing_by_resigning();
            self.end_notify_editing();
        }
        self.hover_day.set(-1);
        self.hover_target.set(TARGET_NONE);
        self.pressed_target.set(TARGET_NONE);
        self.settings.set(false);
    }

    pub fn showing_settings(&self) -> bool {
        self.settings.get()
    }

    pub fn editing_notify(&self) -> bool {
        self.editing.get()
    }

    pub fn hover_day(&self) -> isize {
        self.hover_day.get()
    }

    pub fn chart_rect(&self) -> CGRect {
        self.chart_rect.get()
    }

    pub fn box_rect(&self) -> CGRect {
        self.box_rect.get()
    }

    pub fn rect_for_target(&self, target: isize) -> CGRect {
        self.targets.borrow().iter().find(|(_, t)| *t == target).map_or(ZERO_RECT, |(r, _)| *r)
    }

    fn redraw_target(&self, target: isize) {
        if target != TARGET_NONE {
            self.needs_display();
        }
    }

    fn add_target(&self, target: isize, r: CGRect) {
        self.targets.borrow_mut().push((r, target));
    }

    fn day_start(&self, snap: &Snapshot, index: isize) -> i64 {
        local_midnight(snap.cost.first_day + index as i64 * 86400 + 43200, 0)
    }

    /// Hover and pressed feedback for a button-like area.
    fn button_background(&self, r: CGRect, target: isize, radius: f64) {
        if self.pressed_target.get() == target {
            fill_rounded(r, radius, tint(0.16));
        } else if self.hover_target.get() == target {
            fill_rounded(r, radius, tint(0.09));
        }
    }

    /// A row's hover and pressed feedback, kept inside its group's rounded corners.
    fn row_background(&self, r: CGRect, target: isize, shape: Id) {
        if self.pressed_target.get() != target && self.hover_target.get() != target {
            return;
        }
        save_graphics_state();
        unsafe { call![shape, addClip] };
        set_fill(if self.pressed_target.get() == target { tint(0.10) } else { tint(0.05) });
        fill_rect(r);
        restore_graphics_state();
    }

    // -----------------------------------------------------------------------------------------
    // Drawing

    /// The card is drawn on the CPU into a plain image in the window's colour space, which Core
    /// Animation shows as it is. Drawing through drawRect: instead lets Core Animation rasterise on
    /// the GPU from inside the app, which loads Metal and keeps megabytes of GPU buffers for the
    /// app's life.
    fn update_layer(&self) {
        unsafe {
            let window = self.window();
            let mut scale: f64 = if window.is_null() { 0.0 } else { msg![window, backingScaleFactor] };
            if scale == 0.0 {
                scale = 2.0;
            }
            let bounds: CGRect = msg![self.view, bounds];
            let size = bounds.size;
            let color_space: Id = if window.is_null() { NIL } else { msg![window, colorSpace] };
            let space: *mut CGColorSpace = if color_space.is_null() { core::ptr::null_mut() } else { msg![color_space, CGColorSpace] };
            let srgb =
                if space.is_null() { CFRef::adopt(CGColorSpaceCreateWithName(kCGColorSpaceSRGB)) } else { CFRef::adopt(core::ptr::null_mut()) };
            let context = CFRef::adopt(CGBitmapContextCreate(
                core::ptr::null_mut(),
                ceil(size.width * scale) as usize,
                ceil(size.height * scale) as usize,
                8,
                0,
                if space.is_null() { srgb.get() } else { space },
                BITMAP_PREMULTIPLIED_FIRST_32_HOST,
            ));
            drop(srgb);
            if context.is_null() {
                return;
            }
            CGContextScaleCTM(context.get(), scale, scale);
            self.render_into(context.get());
            let image = CFRef::adopt(CGBitmapContextCreateImage(context.get()));
            drop(context);
            let layer: Id = msg![self.view, layer];
            call![layer, setContentsScale: scale];
            call![layer, setContents: image.get() as Id]; // transparent: the menu's material shows through
        }
    }

    /// Draws the whole card into `context`, whose origin is the card's bottom-left corner.
    pub fn render_into(&self, context: *mut CGContext) {
        unsafe {
            let bounds: CGRect = msg![self.view, bounds];
            CGContextSaveGState(context);
            CGContextTranslateCTM(context, 0.0, bounds.size.height); // y-down, like the view
            CGContextScaleCTM(context, 1.0, -1.0);
            CGContextSetShouldSmoothFonts(context, false); // as AppKit draws text on a transparent layer
            save_graphics_state();
            let graphics: Id = msg![cls!(NSGraphicsContext), graphicsContextWithCGContext: context as Id, flipped: true];
            call![cls!(NSGraphicsContext), setCurrentContext: graphics];
            unsafe extern "C" fn draw(block: *const Block<Id>) {
                let view = unsafe { Block::captured(block) };
                let card = card_of(view);
                set_drawing_dark(is_dark(unsafe { msg![view, effectiveAppearance] }));
                card.layout(true);
            }
            let block = Block::on_stack(draw as *const c_void, self.view);
            let appearance: Id = msg![self.view, effectiveAppearance];
            call![appearance, performAsCurrentDrawingAppearance: block.as_id()];
            restore_graphics_state();
            CGContextRestoreGState(context);
        }
    }

    /// What to do about the notice, in short lines; `code` spans are set in a monospaced font.
    fn notice_detail(&self, s: &Snapshot, now: i64) -> String {
        let mut age = String::new();
        if s.updated_at > 0 {
            age.push_str("The numbers below are from ");
            age.push_str(&format_ago(now - s.updated_at));
            age.push('.');
        }
        let mut text = String::new();
        match s.notice_kind {
            NoticeKind::SignedOut => text.push_str(
                "Usage? reads your limits through Claude Code's sign-in.\n\
                 1. Open Terminal and run `claude`.\n\
                 2. Sign in with your Claude account.\n\
                 3. Open this menu again.",
            ),
            NoticeKind::Renew => {
                text.push_str(
                    "Claude Code renews it each time it runs, and Usage? picks it up by itself. To renew it now:\n\
                     1. Open Terminal and run `claude`.\n\
                     2. Type `/usage` and press Return.\n",
                );
                text.push_str(&age);
            }
            NoticeKind::NoAccess => text.push_str(
                "Usage? needs Claude Code signed in with a Claude plan, not an API key.\n\
                 1. In Claude Code, run `/login`.\n\
                 2. Choose your Claude account.",
            ),
            NoticeKind::BadResponse => {
                text.push_str("Usage? tries again at the next refresh. ");
                text.push_str(&age);
            }
            NoticeKind::RateLimited => {
                text.push_str("Usage? checks again at ");
                text.push_str(&clock_time(s.retry_at, now));
                text.push_str(". ");
                text.push_str(&age);
            }
            NoticeKind::Offline => {
                text.push_str("Usage? updates when you're back online. ");
                text.push_str(&age);
            }
            NoticeKind::None => {}
        }
        text
    }

    fn notice_body(&self, s: &Snapshot, now: i64) -> Obj {
        unsafe {
            let text: Id = msg![cls!(NSMutableAttributedString), new];
            let code = text_style(id![cls!(NSFont), monospacedSystemFontOfSize: 11.0f64, weight: NSFontWeightMedium], color("label"));
            for (i, part) in self.notice_detail(s, now).split('`').enumerate() {
                let style = if i % 2 == 1 { code.id() } else { self.styles.notice_text.id() };
                let piece: Id = msg![cls!(NSAttributedString), alloc];
                let piece: Id = msg![piece, initWithString: ns(part).id(), attributes: style];
                call![text, appendAttributedString: piece];
                drop(Obj::from_owned(piece));
            }
            let lines: Id = msg![cls!(NSMutableParagraphStyle), new];
            call![lines, setParagraphSpacing: 2.0f64];
            let length: usize = msg![text, length];
            call![text, addAttribute: NSParagraphStyleAttributeName, value: lines, range: (0usize, length)];
            drop(Obj::from_owned(lines));
            Obj::from_owned(text).unwrap_or_else(|| usageq::os::abort())
        }
    }

    /// The notice at the top of the card: what's wrong, then what to do. Returns the height used.
    fn notice_at(&self, s: &Snapshot, y: f64, draw: bool, now: i64) -> f64 {
        let (left, width) = (PAD, CARD_WIDTH - 2.0 * PAD);
        let (text_left, text_width) = (left + 30.0, width - 40.0);
        let body = self.notice_body(s, now);
        let options = NS_STRING_DRAWING_USES_LINE_FRAGMENT_ORIGIN | NS_STRING_DRAWING_USES_FONT_LEADING;
        let length: usize = unsafe { msg![body, length] };
        let body_height = if length > 0 {
            let bounds: CGRect = unsafe { msg![body, boundingRectWithSize: size(text_width, 1000.0), options: options] };
            unsafe { ceil(bounds.size.height) }
        } else {
            0.0
        };
        let height = 9.0 + 16.0 + if body_height != 0.0 { 3.0 + body_height } else { 0.0 } + 10.0;
        if draw {
            fill_rounded(rect(left, y, width, height), 10.0, with_alpha(color("orange"), 0.14));
            draw_symbol(self.images.warning.as_ref(), point(left + 16.0, y + 17.0));
            draw_left(ns(&s.notice).id(), text_left, y + 9.0, self.styles.body_strong.id(), text_width);
            if body_height != 0.0 {
                let r = rect(text_left, y + 9.0 + 16.0 + 3.0, text_width, body_height);
                unsafe { call![body, drawWithRect: r, options: options] };
            }
        }
        height
    }

    /// The bullet meter: 0-50 / 50-75 / 75-100 bands, the used bar, the even-pace marker and the
    /// reserve (green) or over-pace (orange) stretch between them.
    fn meter(&self, m: CGRect, row: &LimitRow) {
        let (x, y, w) = (m.origin.x, m.origin.y, m.size.width);
        let track = rect(x, y + 3.0, w, 12.0);
        save_graphics_state();
        unsafe { call![rounded_path(track, 6.0), addClip] };
        set_fill(tint(0.07));
        fill_rect(rect(x, track.origin.y, w * 0.5, 12.0));
        set_fill(tint(0.11));
        fill_rect(rect(x + w * 0.5, track.origin.y, w * 0.25, 12.0));
        set_fill(tint(0.16));
        fill_rect(rect(x + w * 0.75, track.origin.y, w * 0.25, 12.0));
        restore_graphics_state();

        let used_x = w * row.used / 100.0;
        if row.used > 0.0 {
            fill_rounded(rect(x, y + 6.0, used_x.max(6.0), 6.0), 3.0, color("blue"));
        }
        if row.pace.valid {
            let pace_x = w * clamp(row.pace.expected, 0.0, 100.0) / 100.0;
            if pace_x > used_x + 0.5 {
                fill_rounded(rect(x + used_x, y + 7.0, pace_x - used_x, 4.0), 2.0, color("green"));
            } else if used_x > pace_x + 0.5 {
                fill_rounded(rect(x + pace_x, y + 6.0, used_x - pace_x, 6.0), 3.0, color("orange"));
            }
            fill_rounded(rect(unsafe { round(x + pace_x) } - 1.0, y, 2.0, 18.0), 1.0, color("label"));
        }
    }

    /// Each day gets a cost bar and a token bar side by side, both growing up from one baseline.
    /// Units differ, so each series is scaled to its own 30-day peak; the box below has the values.
    fn draw_bars(&self, s: &Snapshot) {
        let c = &s.cost;
        let mut max_cost = 0.0f64;
        let mut max_tokens = 0u64;
        for d in &c.days {
            max_cost = max_cost.max(d.cost);
            max_tokens = max_tokens.max(d.tokens);
        }
        let r = self.chart_rect.get();
        let baseline = r.max_y();
        let slot = r.size.width / c.days.len() as f64;
        let bar_width = (unsafe { floor(slot - 3.0) } / 2.0).max(1.0);
        let pair_width = bar_width * 2.0 + 1.0;
        set_fill(color("separator"));
        fill_rect(rect(r.origin.x, baseline - 1.0, r.size.width, 1.0));
        unsafe {
            let current: Id = msg![cls!(NSGraphicsContext), currentContext];
            let cg: *mut CGContext = msg![current, CGContext];
            let hover = self.hover_day.get();
            for (i, day) in c.days.iter().enumerate() {
                let x = round((r.origin.x + i as f64 * slot + (slot - pair_width) / 2.0) * 2.0) / 2.0;
                CGContextSaveGState(cg);
                if hover >= 0 && hover != i as isize {
                    CGContextSetAlpha(cg, 0.35);
                }
                if max_cost > 0.0 && day.cost > 0.0 {
                    let h = round((r.size.height - 1.0) * day.cost / max_cost).max(2.0);
                    set_fill(color("blue"));
                    fill_bar(rect(x, baseline - 1.0 - h, bar_width, h), 1.5);
                }
                if max_tokens > 0 && day.tokens > 0 {
                    let h = round((r.size.height - 1.0) * day.tokens as f64 / max_tokens as f64).max(2.0);
                    set_fill(color("orange"));
                    fill_bar(rect(x + bar_width + 1.0, baseline - 1.0 - h, bar_width, h), 1.5);
                }
                CGContextRestoreGState(cg);
            }
        }
    }

    fn legend(&self, label: Id, swatch: Id, x: f64, y: f64) -> f64 {
        fill_rounded(rect(x, y + 4.0, 7.0, 7.0), 2.0, swatch);
        x + 11.0 + draw_left(label, x + 11.0, y, self.styles.small.id(), 80.0)
    }

    /// Spending: the period table, 30 days of bars, and the box for the hovered day (the whole
    /// 30 days when nothing is hovered).
    fn spending_at(&self, s: &Snapshot, mut y: f64, draw: bool) {
        let (left, right) = (PAD, CARD_WIDTH - PAD);
        let width = right - left;
        let st = &self.styles;
        let c = &s.cost;
        if draw {
            draw_left(nsstr!("Spending"), left, y, st.name.id(), width);
        }
        y += 24.0;
        let label_width = 50.0;
        let column = (width - label_width) / 4.0;
        let heads = [nsstr!("Today"), nsstr!("This week"), nsstr!("Last week"), nsstr!("30 days")];
        let periods = [c.today, c.window, c.previous_window, c.last30];
        let known = [true, c.has_window, c.has_window, true];
        let column_right = |i: usize| left + label_width + column * (i + 1) as f64;
        if draw {
            for (i, head) in heads.iter().enumerate() {
                draw_right(*head, column_right(i), y, st.small.id(), column - 4.0);
            }
        }
        y += 16.0;
        if draw {
            draw_left(nsstr!("Cost"), left, y, st.secondary.id(), label_width);
            for i in 0..4 {
                let text = if known[i] { format_usd_short(periods[i].cost) } else { String::from("\u{2014}") };
                draw_right(ns(&text).id(), column_right(i), y, st.body_strong.id(), column - 4.0);
            }
        }
        y += 18.0;
        if draw {
            draw_left(nsstr!("Tokens"), left, y, st.secondary.id(), label_width);
            for i in 0..4 {
                let text = if known[i] { format_tokens(periods[i].tokens as f64) } else { String::from("\u{2014}") };
                draw_right(ns(&text).id(), column_right(i), y, st.secondary.id(), column - 4.0);
            }
        }
        y += 28.0;

        self.chart_rect.set(rect(left, y, width, CHART_HEIGHT));
        if draw {
            self.draw_bars(s);
        }
        y += CHART_HEIGHT + 5.0;
        if draw {
            draw_left(ns(&format_short_date(c.first_day)).id(), left, y, st.footnote.id(), 60.0);
            let legend_width = 11.0
                + text_width(nsstr!("Cost"), st.small.id())
                + 12.0
                + 11.0
                + text_width(nsstr!("Tokens"), st.small.id());
            let x = self.legend(nsstr!("Cost"), color("blue"), unsafe { round(left + (width - legend_width) / 2.0) }, y);
            self.legend(nsstr!("Tokens"), color("orange"), x + 12.0, y);
            draw_right(nsstr!("Today"), right, y, st.footnote.id(), 60.0);
        }
        y += 22.0;

        let box_rect = rect(left, y, width, BOX_HEIGHT);
        self.box_rect.set(box_rect);
        if !draw {
            return;
        }
        let hover = self.hover_day.get();
        let day = hover >= 0;
        let title = if !day {
            String::from("Last 30 days")
        } else if hover == c.days.len() as isize - 1 {
            String::from("Today")
        } else {
            format_short_date(self.day_start(s, hover))
        };
        let total = if day { c.days[hover as usize] } else { c.last30 };
        let models = if day { &c.day_models[hover as usize] } else { &c.top_models };
        fill_rounded(box_rect, 8.0, tint(0.05));
        let used = draw_left(ns(&title).id(), left + 10.0, y + 10.0, st.body_strong.id(), width / 2.0);
        let mut summary = format_usd(total.cost);
        summary.push_str(" \u{B7} ");
        summary.push_str(&format_tokens(total.tokens as f64));
        summary.push_str(" tokens");
        draw_right(ns(&summary).id(), right - 10.0, y + 10.0, st.body.id(), width - used - 30.0);
        let mut my = y + 10.0 + 18.0;
        for (k, m) in models.iter().enumerate() {
            if !m.model.is_empty() {
                let w = draw_left(ns(&model_display_name(&m.model)).id(), left + 10.0, my, st.secondary.id(), width / 2.0);
                let mut line = format_usd(m.cost);
                line.push_str(" \u{B7} ");
                line.push_str(&format_tokens(m.tokens as f64));
                draw_right(ns(&line).id(), right - 10.0, my, st.secondary.id(), width - w - 30.0);
            } else if k == 0 {
                let text = if day { nsstr!("No usage this day") } else { nsstr!("No usage yet") };
                draw_left(text, left + 10.0, my, st.secondary.id(), width - 20.0);
            }
            my += 16.0;
        }
    }

    /// Settings, in place of Spending and grouped like System Settings: refresh interval,
    /// notification thresholds, launch at login, and Claude Code's data folder.
    fn settings_at(&self, top: f64, draw: bool) {
        let (left, right) = (PAD, CARD_WIDTH - PAD);
        let width = right - left;
        let (inset, refresh_height, row_height) = (12.0, 70.0, 40.0);
        let st = &self.styles;
        let mut y = top;

        let done_style = recolored(st.body_strong.id(), color("accent"));
        let done_width = text_width(nsstr!("Done"), done_style.id()) + 16.0;
        let done = rect(right + 8.0 - done_width, y - 3.0, done_width, 22.0);
        self.add_target(TARGET_DONE, done);
        if draw {
            draw_left(nsstr!("Settings"), left, y, st.name.id(), width / 2.0);
            self.button_background(done, TARGET_DONE, 6.0);
            draw_left(nsstr!("Done"), done.origin.x + 8.0, y, done_style.id(), done_width);
        }
        y += 30.0;

        let group = rounded_path(rect(left, y, width, refresh_height + 3.0 * row_height + 3.0), 10.0);
        if draw {
            set_fill(tint(0.05));
            unsafe { call![group, fill] };
        }
        let hairline = |at: f64| {
            if draw {
                set_fill(color("separator"));
                fill_rect(rect(left + inset, at, width - inset, 1.0));
            }
        };

        // Refresh interval: a segmented control.
        if draw {
            draw_left(nsstr!("Refresh every"), left + inset, y + 10.0, st.label.id(), width - 2.0 * inset);
        }
        let track = rect(left + inset, y + 32.0, width - 2.0 * inset, 28.0);
        let choices: [isize; 4] = [5, 15, 60, 0]; // minutes; 0 is Off
        let current = self.actions.refresh_minutes();
        if draw {
            fill_rounded(track, 7.0, tint(0.06));
        }
        let segment = track.size.width / 4.0;
        for (i, &choice) in choices.iter().enumerate() {
            let cell = rect(track.origin.x + i as f64 * segment, track.origin.y, segment, track.size.height);
            self.add_target(TARGET_INTERVAL + choice, cell);
            if !draw {
                continue;
            }
            let selected = choice == current;
            let thumb_rect = cell.inset(2.0, 2.0);
            if selected {
                save_graphics_state();
                set_shadow(0.18);
                fill_rounded(thumb_rect, 5.0, thumb());
                restore_graphics_state();
            } else {
                self.button_background(thumb_rect, TARGET_INTERVAL + choice, 5.0);
            }
            let text = match choice {
                0 => String::from("Off"),
                60 => String::from("1 hour"),
                _ => {
                    let mut s = int(choice as i64);
                    s.push_str(" min");
                    s
                }
            };
            let style = if selected { st.body_strong.id() } else { st.secondary.id() };
            draw_centered(ns(&text).id(), cell.mid_x(), cell.origin.y + 6.5, style);
        }
        y += refresh_height;
        hairline(y);
        y += 1.0;

        // Notify at: comma-separated percentages in a field. The card draws the field; a real text
        // field covers it only while typing.
        let field_rect = rect(right - inset - 96.0, y + 8.0, 96.0, 24.0);
        self.field_rect.set(field_rect);
        self.add_target(TARGET_NOTIFY, field_rect.inset(-4.0, -6.0));
        if draw {
            draw_left(nsstr!("Notify at"), left + inset, y + 4.0, st.label.id(), width / 2.0);
            let value = self.actions.notify_at();
            if !value.is_empty() && self.actions.notifications_blocked() {
                let warning = recolored(st.footnote.id(), color("orange"));
                draw_left(nsstr!("Allow in System Settings"), left + inset, y + 21.0, warning.id(), width / 2.0 + 20.0);
            } else {
                draw_left(nsstr!("Comma-separated, like 50,75"), left + inset, y + 21.0, st.footnote.id(), width / 2.0 + 20.0);
            }
            let editing = self.editing.get();
            if editing {
                fill_rounded(field_rect.inset(-3.0, -3.0), 9.0, with_alpha(color("accent"), 0.4));
            }
            fill_rounded(field_rect, 6.0, color("text background"));
            if !editing {
                unsafe {
                    call![tint(0.14), setStroke];
                    let edge = rounded_path(field_rect.inset(0.25, 0.25), 6.0);
                    call![edge, setLineWidth: 0.5f64];
                    call![edge, stroke];
                }
                let (x, text_y) = (field_rect.origin.x + 8.0, field_rect.origin.y + 4.5);
                if !value.is_empty() {
                    draw_left(ns(&value).id(), x, text_y, st.body.id(), field_rect.size.width - 30.0);
                } else {
                    let placeholder = recolored(st.body.id(), color("placeholder"));
                    draw_left(nsstr!("Off"), x, text_y, placeholder.id(), 60.0);
                }
            }
            let percent = recolored(st.body.id(), color("tertiary"));
            draw_right(nsstr!("%"), field_rect.max_x() - 8.0, field_rect.origin.y + 4.5, percent.id(), 20.0);
        }
        y += row_height;
        hairline(y);
        y += 1.0;

        // Launch at login: a switch. The whole row is the target.
        let login_row = rect(left, y, width, row_height);
        self.add_target(TARGET_LOGIN, login_row);
        if draw {
            self.row_background(login_row, TARGET_LOGIN, group);
            draw_left(nsstr!("Launch at login"), left + inset, y + 11.0, st.label.id(), width - 80.0);
            let on = self.launch_at_login.get();
            let knob_track = rect(right - inset - 34.0, y + 10.0, 34.0, 20.0);
            fill_rounded(knob_track, 10.0, if on { color("accent") } else { tint(0.16) });
            let knob_x = if on { knob_track.max_x() - 18.0 } else { knob_track.origin.x + 2.0 };
            let knob = rect(knob_x, knob_track.origin.y + 2.0, 16.0, 16.0);
            save_graphics_state();
            set_shadow(0.25);
            set_fill(color("white"));
            unsafe { call![id![cls!(NSBezierPath), bezierPathWithOvalInRect: knob], fill] };
            restore_graphics_state();
        }
        y += row_height;
        hairline(y);
        y += 1.0;

        // Claude Code's data folder.
        let reveal_row = rect(left, y, width, row_height);
        self.add_target(TARGET_REVEAL, reveal_row);
        if draw {
            self.row_background(reveal_row, TARGET_REVEAL, group);
            draw_left(nsstr!("Claude Code data"), left + inset, y + 11.0, st.label.id(), width / 2.0);
            let link = recolored(st.body.id(), color("accent"));
            let w = text_width(nsstr!("Show in Finder"), link.id());
            draw_left(nsstr!("Show in Finder"), right - inset - 12.0 - w, y + 12.0, link.id(), w + 1.0);
            draw_symbol(self.images.chevron.as_ref(), point(right - inset - 3.0, y + 20.0));
        }
    }

    /// One pass that either measures or draws, so layout and drawing never disagree.
    fn layout(&self, draw: bool) -> f64 {
        let (left, right) = (PAD, CARD_WIDTH - PAD);
        let width = right - left;
        let now = now_seconds();
        let snap = self.snap.borrow().clone(); // an Rc: callbacks may replace the card's snapshot
        let s = &*snap;
        let st = &self.styles;
        let has_data = self.has_data.get();
        self.targets.borrow_mut().clear();
        let mut y = 14.0;

        if has_data && s.notice_kind != NoticeKind::None {
            y += self.notice_at(s, y, draw, now) + 14.0;
        }

        // Limits: one meter each, session first.
        if !has_data || s.windows.is_empty() {
            if draw {
                let text = if has_data { nsstr!("Usage limits unavailable") } else { nsstr!("Checking your limits\u{2026}") };
                draw_left(text, left, y, st.secondary.id(), width);
            }
            y += 24.0;
        }
        for (i, window) in s.windows.iter().enumerate() {
            let row = make_limit_row(window, now);
            if i > 0 {
                y += 18.0;
            }
            if draw {
                let used_width = text_width(nsstr!(" used"), st.secondary.id());
                let used_text = ns(&row.used_text);
                let big_width = text_width(used_text.id(), st.big.id());
                draw_left(ns(&row.window.title).id(), left, y + 5.0, st.name.id(), width - big_width - used_width - 10.0);
                draw_left(nsstr!(" used"), right - used_width, y + 8.0, st.secondary.id(), used_width + 1.0);
                draw_left(used_text.id(), right - used_width - big_width, y, st.big.id(), big_width + 1.0);
            }
            y += 28.0;
            if draw {
                self.meter(rect(left, y, width, 18.0), &row);
            }
            y += 20.0;
            if draw {
                draw_left(nsstr!("0"), left, y, st.footnote.id(), 20.0);
                draw_centered(nsstr!("50%"), left + width * 0.5, y, st.footnote.id());
                draw_centered(nsstr!("75%"), left + width * 0.75, y, st.footnote.id());
                draw_right(nsstr!("100%"), right, y, st.footnote.id(), 40.0);
            }
            y += 17.0;
            if draw {
                let status_style = recolored(st.body_strong.id(), row.status_color);
                let used = draw_left(ns(&row.status).id(), left, y, status_style.id(), width / 2.0);
                draw_right(ns(&row.resets).id(), right, y, st.secondary.id(), width - used - 12.0);
            }
            y += 17.0;
            if let Some(outlook) = &row.outlook {
                if draw {
                    let used = draw_left(nsstr!("At this pace: "), left, y, st.secondary.id(), width);
                    let style = recolored(st.body.id(), row.outlook_color);
                    draw_left(ns(outlook).id(), left + used, y, style.id(), width - used);
                }
                y += 17.0;
            }
        }
        if !s.windows.is_empty() {
            y += 8.0;
            if draw {
                fill_rounded(rect(left, y + 2.0, 2.0, 11.0), 1.0, color("label"));
                draw_left(nsstr!("Even pace: where you'd be with steady use"), left + 8.0, y, st.footnote.id(), width - 8.0);
            }
            y += 15.0;
        }

        // Spending, or Settings in its place.
        let settings = self.settings.get();
        if settings || s.cost.valid {
            y += 12.0;
            if draw {
                separator(y);
            }
            y += 13.0;
            if settings {
                self.settings_at(y, draw);
            } else {
                self.spending_at(s, y, draw);
            }
            y += SECTION_HEIGHT;
        }

        // Footer: name, plan and disk use, then Settings and Quit.
        y += 14.0;
        if draw {
            separator(y);
        }
        y += 9.0;
        let quit = rect(right - 26.0, y, 26.0, 26.0);
        let settings_rect = rect(right - 56.0, y, 26.0, 26.0);
        self.add_target(TARGET_SETTINGS, settings_rect);
        self.add_target(TARGET_QUIT, quit);
        if draw {
            let mut facts = String::from("  ");
            if !s.account.plan.is_empty() {
                facts.push_str(&s.account.plan);
            }
            if s.storage.valid {
                if facts.len() > 2 {
                    facts.push_str(" \u{B7} ");
                }
                facts.push_str(&format_bytes(s.storage.total));
                facts.push_str(" on disk");
            }
            let used = draw_left(nsstr!("Usage?"), left, y + 5.0, st.name.id(), 80.0);
            draw_left(ns(&facts).id(), left + used, y + 6.0, st.secondary.id(), settings_rect.min_x() - left - used - 6.0);
            if settings && self.pressed_target.get() != TARGET_SETTINGS {
                fill_rounded(settings_rect, 6.0, tint(0.12));
            } else {
                self.button_background(settings_rect, TARGET_SETTINGS, 6.0);
            }
            self.button_background(quit, TARGET_QUIT, 6.0);
            let hover = self.hover_target.get();
            let gear = if settings || hover == TARGET_SETTINGS { &self.images.gear_hot } else { &self.images.gear };
            draw_symbol(gear.as_ref(), point(settings_rect.mid_x(), settings_rect.mid_y()));
            let power = if hover == TARGET_QUIT { &self.images.power_hot } else { &self.images.power };
            draw_symbol(power.as_ref(), point(quit.mid_x(), quit.mid_y()));
        }
        y += 26.0;
        unsafe { ceil(y + 10.0) }
    }

    // -----------------------------------------------------------------------------------------
    // Interaction

    fn target_at(&self, p: CGPoint) -> isize {
        self.targets.borrow().iter().find(|(r, _)| r.contains(p)).map_or(TARGET_NONE, |(_, t)| *t)
    }

    fn perform(&self, target: isize) {
        match target {
            TARGET_SETTINGS => return self.toggle_settings(),
            TARGET_DONE => {
                if self.editing.get() {
                    self.end_editing_by_resigning();
                }
                self.settings.set(false);
            }
            TARGET_QUIT => return self.actions.quit(),
            TARGET_REVEAL => return self.actions.reveal_data(),
            TARGET_LOGIN => {
                self.actions.toggle_launch_at_login();
                self.launch_at_login.set(self.actions.launches_at_login());
            }
            _ => {
                if target >= TARGET_INTERVAL {
                    self.actions.set_refresh_minutes(target - TARGET_INTERVAL);
                }
            }
        }
        self.actions.needs_resize();
        self.needs_display();
    }

    fn point_of(&self, event: Id) -> CGPoint {
        unsafe {
            let location: CGPoint = msg![event, locationInWindow];
            msg![self.view, convertPoint: location, fromView: NIL] // flipped: y grows down
        }
    }

    pub fn mouse_moved(&self, event: Id) {
        let p = self.point_of(event);
        let target = self.target_at(p);
        if target != self.hover_target.get() {
            self.redraw_target(self.hover_target.get());
            self.redraw_target(target);
            self.hover_target.set(target);
        }
        let (valid, days) = {
            let snap = self.snap.borrow();
            (snap.cost.valid, snap.cost.days.len())
        };
        if self.settings.get() || !valid {
            return;
        }
        let chart = self.chart_rect.get();
        let mut day = -1;
        if chart.inset(-2.0, -10.0).contains(p) {
            let slot = chart.size.width / days as f64;
            day = clamp(unsafe { floor((p.x - chart.origin.x) / slot) } as isize, 0, days as isize - 1);
        } else if p.y > chart.max_y() && p.y < self.box_rect.get().max_y() {
            return; // on the way down to the box: keep the day so its details can be read
        }
        self.set_hover_day(day);
    }

    pub fn mouse_exited(&self) {
        self.redraw_target(self.hover_target.get());
        self.hover_target.set(TARGET_NONE);
        self.set_hover_day(-1);
    }

    /// Buttons act on release, like standard controls. The menu is still tracking, so follow the
    /// mouse here until the button comes up.
    pub fn mouse_down(&self, event: Id) {
        let target = self.target_at(self.point_of(event));
        if target == TARGET_NOTIFY {
            if !self.editing.get() {
                self.begin_notify_editing();
            }
            return;
        }
        if self.editing.get() {
            self.end_editing_by_resigning(); // saves the field
        }
        if target == TARGET_NONE {
            return;
        }
        self.pressed_target.set(target);
        self.redraw_target(target);
        unsafe {
            call![self.view, displayIfNeeded];
            loop {
                let next: Id = msg![self.window(), nextEventMatchingMask: NS_EVENT_MASK_LEFT_MOUSE_UP | NS_EVENT_MASK_LEFT_MOUSE_DRAGGED];
                if next.is_null() {
                    break;
                }
                let over = self.target_at(self.point_of(next));
                let kind: usize = msg![next, type];
                if kind == NS_EVENT_TYPE_LEFT_MOUSE_UP {
                    self.pressed_target.set(TARGET_NONE);
                    self.redraw_target(target);
                    if over == target {
                        self.perform(target);
                    }
                    break;
                }
                let pressed = if over == target { target } else { TARGET_NONE };
                if pressed != self.pressed_target.get() {
                    self.pressed_target.set(pressed);
                    self.redraw_target(target);
                    call![self.view, displayIfNeeded];
                }
            }
        }
    }

    pub fn update_tracking_areas(&self) {
        unsafe {
            if !self.tracking.is_nil() {
                call![self.view, removeTrackingArea: self.tracking.get()];
            }
            let options = NS_TRACKING_MOUSE_MOVED
                | NS_TRACKING_MOUSE_ENTERED_AND_EXITED
                | NS_TRACKING_ACTIVE_ALWAYS
                | NS_TRACKING_IN_VISIBLE_RECT;
            let area: Id = msg![cls!(NSTrackingArea), alloc];
            let area: Id = msg![area, initWithRect: ZERO_RECT, options: options, owner: self.view, userInfo: NIL];
            call![self.view, addTrackingArea: area];
            self.tracking.set(Obj::from_owned(area));
        }
    }

    /// The field the card draws for Notify at becomes editable here: a borderless text field
    /// placed over it, which exists only while typing.
    fn begin_notify_editing(&self) {
        unsafe {
            if self.field.is_nil() {
                let field: Id = msg![cls!(NSTextField), alloc];
                let field: Id = msg![field, initWithFrame: ZERO_RECT];
                call![field, setBordered: false];
                call![field, setBezeled: false];
                call![field, setDrawsBackground: false];
                call![field, setFocusRingType: NS_FOCUS_RING_TYPE_NONE];
                call![field, setFont: id![self.styles.body, objectForKey: NSFontAttributeName]];
                call![field, setTextColor: color("label")];
                call![field, setPlaceholderString: nsstr!("Off")];
                let formatter: Id = msg![classes().formatter, new];
                call![field, setFormatter: formatter];
                drop(Obj::from_owned(formatter));
                call![field, setDelegate: self.view];
                call![field, setTarget: self.view];
                call![field, setAction: sel!("notifyFieldReturn:")];
                let cell: Id = msg![field, cell];
                call![cell, setUsesSingleLineMode: true];
                call![cell, setScrollable: true];
                call![cell, setWraps: false];
                call![field, setAccessibilityLabel: nsstr!("Notify at, percentages separated by commas")];
                self.field.set(Obj::from_owned(field));
            }
            let field = self.field.get();
            let r = self.field_rect.get();
            call![field, setFrame: rect(r.origin.x + 6.0, r.origin.y + 4.0, r.size.width - 28.0, 16.0)];
            call![field, setStringValue: ns(&self.actions.notify_at()).id()];
            let superview: Id = msg![field, superview];
            if superview.is_null() {
                call![self.view, addSubview: field];
            }
            self.editing.set(true);
            let _: bool = msg![self.window(), makeFirstResponder: field];
            // Select it all, so typing replaces the value and Delete clears it: the menu keeps ⌘A
            // for itself.
            let editor: Id = msg![field, currentEditor];
            if !editor.is_null() {
                call![editor, selectAll: NIL];
            }
        }
        self.needs_display();
    }

    /// Saves what was typed and hands the field back to the card's drawing.
    fn end_notify_editing(&self) {
        if !self.editing.get() {
            return;
        }
        self.editing.set(false);
        unsafe {
            let field = self.field.get();
            let value = rust_string(msg![field, stringValue]);
            self.actions.set_notify_at(&value);
            call![field, removeFromSuperview];
        }
        self.needs_display();
    }

    fn command(&self, command: Sel) -> bool {
        if command == sel!("cancelOperation:") {
            // Esc puts the saved value back
            unsafe { call![self.field.get(), setStringValue: ns(&self.actions.notify_at()).id()] };
            self.end_editing_by_resigning();
            return true;
        }
        false
    }
}

// ---------------------------------------------------------------------------------------------
// Classes

struct Classes {
    card: Id,
    formatter: Id,
    card_ivar: isize, // offset of UQCardView's state pointer
}

static CLASSES: MainThread<OnceCell<Classes>> = MainThread(OnceCell::new());

fn classes() -> &'static Classes {
    CLASSES.0.get_or_init(register_classes)
}

/// A new card view (+1) whose questions `actions` answers.
pub fn create_card(actions: &'static dyn CardActions) -> Obj {
    let classes = classes();
    unsafe {
        let view: Id = msg![classes.card, alloc];
        let view: Id = msg![view, initWithFrame: rect(0.0, 0.0, CARD_WIDTH, 80.0)];
        let state = Box::into_raw(Box::new(Card::new(view, actions)));
        *view.cast::<u8>().offset(classes.card_ivar).cast::<*mut Card>() = state;
        call![view, setWantsLayer: true];
        call![view, setLayerContentsRedrawPolicy: NS_VIEW_LAYER_CONTENTS_REDRAW_ON_SET_NEEDS_DISPLAY];
        Obj::from_owned(view).unwrap_or_else(|| usageq::os::abort())
    }
}

/// The card state of a card view, once attached.
fn try_card(view: Id) -> Option<&'static Card> {
    unsafe {
        let state = *view.cast::<u8>().offset(classes().card_ivar).cast::<*mut Card>();
        state.as_ref()
    }
}

/// The card state of a card view.
pub fn card_of(view: Id) -> &'static Card {
    try_card(view).unwrap_or_else(|| unsafe { usageq::os::abort() })
}

macro_rules! imp {
    ($f:expr) => {
        $f as *const c_void
    };
}

fn register_classes() -> Classes {
    unsafe {
        let mut d = ClassDecl::new(c"UQCardView", cls!(NSView));
        d.ivar::<*mut Card>(c"card", c"^v");
        d.protocol(c"NSTextFieldDelegate");
        d.method(sel!("isFlipped"), imp!(return_yes), c"B@:");
        d.method(sel!("wantsUpdateLayer"), imp!(return_yes), c"B@:");
        d.method(sel!("updateLayer"), imp!(card_update_layer), c"v@:");
        d.method(sel!("drawRect:"), imp!(card_draw_rect), c"v@:{CGRect={CGPoint=dd}{CGSize=dd}}");
        d.method(sel!("viewDidChangeEffectiveAppearance"), imp!(card_redraw), c"v@:");
        d.method(sel!("viewDidChangeBackingProperties"), imp!(card_redraw), c"v@:");
        d.method(sel!("updateTrackingAreas"), imp!(card_update_tracking_areas), c"v@:");
        d.method(sel!("mouseMoved:"), imp!(card_mouse_moved), c"v@:@");
        d.method(sel!("mouseExited:"), imp!(card_mouse_exited), c"v@:@");
        d.method(sel!("mouseDown:"), imp!(card_mouse_down), c"v@:@");
        d.method(sel!("controlTextDidEndEditing:"), imp!(card_text_did_end_editing), c"v@:@");
        d.method(sel!("control:textView:doCommandBySelector:"), imp!(card_do_command), c"B@:@@:");
        d.method(sel!("notifyFieldReturn:"), imp!(card_field_return), c"v@:@");
        d.method(sel!("dealloc"), imp!(card_dealloc), c"v@:");
        let card = d.register();

        // Lets only digits and commas into the Notify at field, so a paste like "50, 75%" becomes "50,75".
        let mut d = ClassDecl::new(c"UQPercentListFormatter", cls!(NSFormatter));
        d.method(sel!("stringForObjectValue:"), imp!(formatter_string), c"@@:@");
        d.method(sel!("getObjectValue:forString:errorDescription:"), imp!(formatter_object), c"B@:^@@^@");
        d.method(
            sel!("isPartialStringValid:newEditingString:errorDescription:"),
            imp!(formatter_partial),
            c"B@:@^@^@",
        );
        let formatter = d.register();

        Classes { card, formatter, card_ivar: ivar_offset(card, c"card") }
    }
}

unsafe extern "C" fn return_yes(_: Id, _: Sel) -> bool {
    true
}

unsafe extern "C" fn card_update_layer(this: Id, _: Sel) {
    if let Some(card) = try_card(this) {
        card.update_layer();
    }
}

// Only for snapshots of the view (cacheDisplayInRect:); the menu shows the image from updateLayer.
unsafe extern "C" fn card_draw_rect(this: Id, _: Sel, _: CGRect) {
    if let Some(card) = try_card(this) {
        set_drawing_dark(is_dark(unsafe { msg![this, effectiveAppearance] }));
        card.layout(true);
    }
}

unsafe extern "C" fn card_redraw(this: Id, _: Sel) {
    unsafe { call![this, setNeedsDisplay: true] }
}

unsafe extern "C" fn card_update_tracking_areas(this: Id, _: Sel) {
    call_super!(this, cls!(NSView), updateTrackingAreas);
    if let Some(card) = try_card(this) {
        card.update_tracking_areas();
    }
}

unsafe extern "C" fn card_mouse_moved(this: Id, _: Sel, event: Id) {
    if let Some(card) = try_card(this) {
        card.mouse_moved(event);
    }
}

unsafe extern "C" fn card_mouse_exited(this: Id, _: Sel, _: Id) {
    if let Some(card) = try_card(this) {
        card.mouse_exited();
    }
}

unsafe extern "C" fn card_mouse_down(this: Id, _: Sel, event: Id) {
    if let Some(card) = try_card(this) {
        card.mouse_down(event);
    }
}

unsafe extern "C" fn card_text_did_end_editing(this: Id, _: Sel, _: Id) {
    if let Some(card) = try_card(this) {
        card.end_notify_editing();
    }
}

unsafe extern "C" fn card_do_command(this: Id, _: Sel, _: Id, _: Id, command: Sel) -> bool {
    try_card(this).is_some_and(|card| card.command(command))
}

unsafe extern "C" fn card_field_return(this: Id, _: Sel, _: Id) {
    if let Some(card) = try_card(this) {
        card.end_editing_by_resigning(); // ends editing, which saves
    }
}

unsafe extern "C" fn card_dealloc(this: Id, _: Sel) {
    unsafe {
        let slot = this.cast::<u8>().offset(classes().card_ivar).cast::<*mut Card>();
        if !(*slot).is_null() {
            drop(Box::from_raw(*slot));
            *slot = core::ptr::null_mut();
        }
    }
    call_super!(this, cls!(NSView), dealloc);
}

unsafe extern "C" fn formatter_string(_: Id, _: Sel, value: Id) -> Id {
    unsafe {
        let is_string: bool = !value.is_null() && msg![value, isKindOfClass: cls!(NSString)];
        if is_string { value } else { nsstr!("") }
    }
}

unsafe extern "C" fn formatter_object(_: Id, _: Sel, value: *mut Id, string: Id, _: *mut Id) -> bool {
    if !value.is_null() {
        unsafe { *value = string };
    }
    true
}

unsafe extern "C" fn formatter_partial(_: Id, _: Sel, partial: Id, replacement: *mut Id, _: *mut Id) -> bool {
    unsafe {
        let length: usize = msg![partial, length];
        let mut kept = String::new();
        let mut i = 0;
        while i < length && kept.len() < 60 {
            let c: u16 = msg![partial, characterAtIndex: i];
            if c == b',' as u16 || (b'0' as u16..=b'9' as u16).contains(&c) {
                kept.push(c as u8 as char);
            }
            i += 1;
        }
        if kept.len() == length {
            return true;
        }
        if !replacement.is_null() {
            let string: Id = msg![ns(&kept).id(), copy];
            *replacement = msg![string, autorelease];
        }
        false
    }
}
