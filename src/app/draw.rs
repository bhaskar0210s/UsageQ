//! Drawing helpers for the card and the menu bar item: text styles, truncating text, rounded
//! fills, neutral tints, SF Symbols, clock times and the two-meter glyph.

use alloc::string::String;
use core::cell::Cell;
use core::ffi::c_void;

use usageq::os::{ceil, round};
use usageq::util::local_midnight;

use crate::MainThread;
use crate::sys::appkit::*;
use crate::sys::cg::*;
use crate::sys::objc::*;

/// A new NSString.
pub fn ns(s: &str) -> Obj {
    ns_string(s)
}

/// Text attributes: a font and a colour.
pub fn text_style(font: Id, color: Id) -> Obj {
    unsafe {
        let objects = [font, color];
        let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
        let alloc: Id = msg![cls!(NSDictionary), alloc];
        let dict: Id = msg![alloc, initWithObjects: objects.as_ptr(), forKeys: keys.as_ptr(), count: 2usize];
        Obj::from_owned(dict).unwrap_or_else(|| usageq::os::abort())
    }
}

/// `style` with another colour.
pub fn recolored(style: Id, color: Id) -> Obj {
    unsafe {
        let copy: Id = msg![style, mutableCopy];
        call![copy, setObject: color, forKey: NSForegroundColorAttributeName];
        Obj::from_owned(copy).unwrap_or_else(|| usageq::os::abort())
    }
}

fn string_length(s: Id) -> usize {
    unsafe { msg![s, length] }
}

fn text_size(s: Id, style: Id) -> CGSize {
    unsafe { msg![s, sizeWithAttributes: style] }
}

pub fn text_width(s: Id, style: Id) -> f64 {
    unsafe { ceil(text_size(s, style).width) }
}

/// `style` with a paragraph style that truncates.
fn truncating(style: Id, line_break: isize, alignment: Option<isize>) -> Obj {
    unsafe {
        let p: Id = msg![cls!(NSMutableParagraphStyle), new];
        call![p, setLineBreakMode: line_break];
        if let Some(alignment) = alignment {
            call![p, setAlignment: alignment];
        }
        let copy: Id = msg![style, mutableCopy];
        call![copy, setObject: p, forKey: NSParagraphStyleAttributeName];
        drop(Obj::from_owned(p));
        Obj::from_owned(copy).unwrap_or_else(|| usageq::os::abort())
    }
}

/// Draws `s` left-aligned, truncating at `max_width`. Returns the width used.
pub fn draw_left(s: Id, x: f64, y: f64, style: Id, max_width: f64) -> f64 {
    if max_width <= 4.0 || string_length(s) == 0 {
        return 0.0;
    }
    let size = text_size(s, style);
    unsafe {
        if size.width <= max_width {
            call![s, drawAtPoint: point(x, y), withAttributes: style];
            return size.width;
        }
        let style = truncating(style, NS_LINE_BREAK_BY_TRUNCATING_TAIL, None);
        call![s, drawInRect: rect(x, y, max_width, size.height), withAttributes: style.id()];
    }
    max_width
}

pub fn draw_right(s: Id, right: f64, y: f64, style: Id, max_width: f64) {
    if max_width <= 4.0 || string_length(s) == 0 {
        return;
    }
    let size = text_size(s, style);
    unsafe {
        if size.width <= max_width {
            call![s, drawAtPoint: point(right - size.width, y), withAttributes: style];
            return;
        }
        let style = truncating(style, NS_LINE_BREAK_BY_TRUNCATING_MIDDLE, Some(NS_TEXT_ALIGNMENT_RIGHT));
        call![s, drawInRect: rect(right - max_width, y, max_width, size.height), withAttributes: style.id()];
    }
}

pub fn draw_centered(s: Id, cx: f64, y: f64, style: Id) {
    unsafe {
        let x = round(cx - text_width(s, style) / 2.0);
        call![s, drawAtPoint: point(x, y), withAttributes: style];
    }
}

pub fn rounded_path(r: CGRect, radius: f64) -> Id {
    unsafe { msg![cls!(NSBezierPath), bezierPathWithRoundedRect: r, xRadius: radius, yRadius: radius] }
}

pub fn set_fill(color: Id) {
    unsafe { call![color, setFill] }
}

pub fn fill_rounded(r: CGRect, radius: f64, color: Id) {
    if r.size.width <= 0.0 || r.size.height <= 0.0 {
        return;
    }
    set_fill(color);
    unsafe { call![rounded_path(r, radius), fill] }
}

pub fn save_graphics_state() {
    unsafe { call![cls!(NSGraphicsContext), saveGraphicsState] }
}

pub fn restore_graphics_state() {
    unsafe { call![cls!(NSGraphicsContext), restoreGraphicsState] }
}

pub fn fill_rect(r: CGRect) {
    unsafe { NSRectFillUsingOperation(r, NS_COMPOSITING_OPERATION_SOURCE_OVER) }
}

/// Upward bar: rounded at the data end, square on the baseline.
pub fn fill_bar(r: CGRect, radius: f64) {
    if r.size.height <= 0.0 || r.size.width <= 0.0 {
        return;
    }
    let radius = radius.min(r.size.width / 2.0);
    let mut extended = r;
    extended.size.height += radius; // past the baseline, then clipped off
    save_graphics_state();
    unsafe {
        NSRectClip(r);
        call![rounded_path(extended, radius), fill];
    }
    restore_graphics_state();
}

pub fn is_dark(appearance: Id) -> bool {
    unsafe {
        let names = [NSAppearanceNameAqua, NSAppearanceNameDarkAqua];
        let array: Id = msg![cls!(NSArray), arrayWithObjects: names.as_ptr(), count: 2usize];
        let best: Id = msg![appearance, bestMatchFromAppearancesWithNames: array];
        !best.is_null() && msg![best, isEqualToString: NSAppearanceNameDarkAqua]
    }
}

// Whether the card is being drawn in dark mode: set for each render, read by the tints.
static DARK: MainThread<Cell<bool>> = MainThread(Cell::new(false));

pub fn set_drawing_dark(dark: bool) {
    DARK.0.set(dark);
}

/// A neutral tint that follows the menu's light/dark appearance.
pub fn tint(alpha: f64) -> Id {
    let white = if DARK.0.get() { 1.0 } else { 0.0 };
    unsafe { msg![cls!(NSColor), colorWithWhite: white, alpha: alpha] }
}

/// The raised "thumb" of a segmented control: white in light mode, a lifted gray in dark.
pub fn thumb() -> Id {
    unsafe {
        if DARK.0.get() { msg![cls!(NSColor), colorWithWhite: 1.0f64, alpha: 0.22f64] } else { msg![cls!(NSColor), whiteColor] }
    }
}

pub fn symbol(name: Id, size: f64, weight: f64, color: Id) -> Option<Obj> {
    unsafe {
        let image: Id = msg![cls!(NSImage), imageWithSystemSymbolName: name, accessibilityDescription: NIL];
        let config: Id = msg![cls!(NSImageSymbolConfiguration), configurationWithPointSize: size, weight: weight];
        let colored: Id = msg![cls!(NSImageSymbolConfiguration), configurationWithHierarchicalColor: color];
        let config: Id = msg![config, configurationByApplyingConfiguration: colored];
        Obj::from_borrowed(msg![image, imageWithSymbolConfiguration: config])
    }
}

pub fn draw_symbol(image: Option<&Obj>, center: CGPoint) {
    let Some(image) = image else { return };
    unsafe {
        let s: CGSize = msg![image, size];
        let r = rect(round(center.x - s.width / 2.0), round(center.y - s.height / 2.0), s.width, s.height);
        call![
            image,
            drawInRect: r,
            fromRect: ZERO_RECT,
            operation: NS_COMPOSITING_OPERATION_SOURCE_OVER,
            fraction: 1.0f64,
            respectFlipped: true,
            hints: NIL,
        ];
    }
}

// Clock-time formatters, made once.
struct Formatters {
    time: Obj,
    day_and_time: Obj,
}

static FORMATTERS: MainThread<core::cell::OnceCell<Formatters>> = MainThread(core::cell::OnceCell::new());

fn formatter(template: Id) -> Obj {
    unsafe {
        let f: Id = msg![cls!(NSDateFormatter), new];
        call![f, setLocalizedDateFormatFromTemplate: template];
        Obj::from_owned(f).unwrap_or_else(|| usageq::os::abort())
    }
}

/// Clock time in the user's locale and 12/24-hour setting: "5:30 PM" today, "Thu 5:30 PM" later.
pub fn clock_time(t: i64, now: i64) -> String {
    let formatters = FORMATTERS
        .0
        .get_or_init(|| Formatters { time: formatter(nsstr!("jmm")), day_and_time: formatter(nsstr!("EEEjmm")) });
    unsafe {
        let date: Id = msg![cls!(NSDate), dateWithTimeIntervalSince1970: t as f64];
        let f = if local_midnight(t, 0) == local_midnight(now, 0) { &formatters.time } else { &formatters.day_and_time };
        let s: Id = msg![f, stringFromDate: date];
        let s: Id = msg![s, stringByReplacingOccurrencesOfString: nsstr!(", "), withString: nsstr!(" ")];
        rust_string(s)
    }
}

/// Menu bar glyph: two meters, session above weekly. Each is a dim track with the used part
/// filled to its exact length (clipped to the track's round ends), so 14% and 31% look different.
pub fn meter_glyph(session: f64, weekly: f64) -> Id {
    unsafe extern "C" fn draw(block: *const Block<(f64, f64)>, _: CGRect) -> bool {
        let (session, weekly) = unsafe { Block::captured(block) };
        let meter = |y: f64, fraction: f64| unsafe {
            let track = rect(0.5, y, 18.0, 4.5);
            let shape = rounded_path(track, 2.25);
            set_fill(msg![cls!(NSColor), colorWithWhite: 0.0f64, alpha: 0.3f64]);
            call![shape, fill];
            if fraction <= 0.0 {
                return;
            }
            save_graphics_state();
            call![shape, addClip];
            set_fill(msg![cls!(NSColor), blackColor]);
            NSRectFill(rect(track.origin.x, y, track.size.width * fraction.min(1.0), track.size.height));
            restore_graphics_state();
        };
        meter(7.5, session);
        meter(1.0, weekly);
        true
    }
    let handler = Block::on_stack(draw as *const c_void, (session, weekly));
    unsafe {
        let image: Id = msg![cls!(NSImage), imageWithSize: size(19.0, 13.0), flipped: false, drawingHandler: handler.as_id()];
        call![image, setTemplate: true];
        image
    }
}
