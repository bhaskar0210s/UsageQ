//! Renders the app icon into an .iconset directory (see `make icon`): a question mark whose curve
//! is a usage meter, partly filled, on a softly lit tile.

use std::ffi::{CString, c_char, c_void};
use std::ptr;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width, height } }
}

fn point(x: f64, y: f64) -> CGPoint {
    CGPoint { x, y }
}

type Ref = *mut c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: Ref);
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFURLCreateWithFileSystemPath(allocator: Ref, path: Ref, style: isize, is_directory: u8) -> Ref;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: Ref;
    fn CGColorSpaceCreateWithName(name: Ref) -> Ref;
    fn CGColorCreateSRGB(red: f64, green: f64, blue: f64, alpha: f64) -> Ref;
    fn CGBitmapContextCreate(data: Ref, width: usize, height: usize, bits: usize, row: usize, space: Ref, info: u32) -> Ref;
    fn CGBitmapContextCreateImage(context: Ref) -> Ref;
    fn CGContextScaleCTM(context: Ref, sx: f64, sy: f64);
    fn CGContextSaveGState(context: Ref);
    fn CGContextRestoreGState(context: Ref);
    fn CGContextAddPath(context: Ref, path: Ref);
    fn CGContextClip(context: Ref);
    fn CGContextSetFillColorWithColor(context: Ref, color: Ref);
    fn CGContextFillPath(context: Ref);
    fn CGContextSetShadowWithColor(context: Ref, offset: CGSize, blur: f64, color: Ref);
    fn CGContextBeginTransparencyLayer(context: Ref, info: Ref);
    fn CGContextEndTransparencyLayer(context: Ref);
    fn CGContextDrawLinearGradient(context: Ref, gradient: Ref, start: CGPoint, end: CGPoint, options: u32);
    fn CGGradientCreateWithColorComponents(space: Ref, components: *const f64, locations: *const f64, count: usize) -> Ref;
    fn CGPathCreateWithRoundedRect(rect: CGRect, width: f64, height: f64, transform: *const c_void) -> Ref;
    fn CGPathCreateWithEllipseInRect(rect: CGRect, transform: *const c_void) -> Ref;
    fn CGPathCreateMutable() -> Ref;
    fn CGPathGetCurrentPoint(path: Ref) -> CGPoint;
    fn CGPathAddLineToPoint(path: Ref, transform: *const c_void, x: f64, y: f64);
    fn CGPathAddQuadCurveToPoint(path: Ref, transform: *const c_void, cx: f64, cy: f64, x: f64, y: f64);
    fn CGPathAddArc(path: Ref, transform: *const c_void, x: f64, y: f64, r: f64, from: f64, to: f64, clockwise: bool);
    fn CGPathCreateCopyByStrokingPath(path: Ref, transform: *const c_void, width: f64, cap: i32, join: i32, miter: f64) -> Ref;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithURL(url: Ref, kind: Ref, count: usize, options: Ref) -> Ref;
    fn CGImageDestinationAddImage(destination: Ref, image: Ref, properties: Ref);
    fn CGImageDestinationFinalize(destination: Ref) -> bool;
}

const UTF8: u32 = 0x0800_0100;
const PREMULTIPLIED_LAST: u32 = 1;
const ROUND: i32 = 1; // kCGLineCapRound, kCGLineJoinRound
const DRAWS_BEYOND_ENDS: u32 = 1 | 2; // before the start and after the end

#[derive(Clone, Copy)]
struct Rgb(f64, f64, f64);

const fn hex(rgb: u32) -> Rgb {
    Rgb(((rgb >> 16) & 255) as f64 / 255.0, ((rgb >> 8) & 255) as f64 / 255.0, (rgb & 255) as f64 / 255.0)
}

// Night blue tile; the meter's filled part runs from cyan to the system blue.
const TILE_TOP: Rgb = hex(0x2B3A57);
const TILE_BOTTOM: Rgb = hex(0x111827);
const USED_START: Rgb = hex(0x64D2FF);
const USED_END: Rgb = hex(0x0A84FF);
const WHITE: Rgb = hex(0xFFFFFF);

fn cf_string(text: &str) -> Ref {
    let text = CString::new(text).expect("no NUL in text");
    unsafe { CFStringCreateWithCString(ptr::null_mut(), text.as_ptr(), UTF8) }
}

unsafe fn fill_path(g: Ref, path: Ref, c: Rgb, alpha: f64) {
    unsafe {
        let fill = CGColorCreateSRGB(c.0, c.1, c.2, alpha);
        CGContextAddPath(g, path);
        CGContextSetFillColorWithColor(g, fill);
        CGContextFillPath(g);
        CFRelease(fill);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn gradient_in(g: Ref, space: Ref, clip: Ref, a: Rgb, b: Rgb, from: CGPoint, to: CGPoint, alpha_a: f64, alpha_b: f64) {
    unsafe {
        CGContextSaveGState(g);
        CGContextAddPath(g, clip);
        CGContextClip(g);
        let stops = [a.0, a.1, a.2, alpha_a, b.0, b.1, b.2, alpha_b];
        let gradient = CGGradientCreateWithColorComponents(space, stops.as_ptr(), ptr::null(), 2);
        CGContextDrawLinearGradient(g, gradient, from, to, DRAWS_BEYOND_ENDS);
        CFRelease(gradient);
        CGContextRestoreGState(g);
    }
}

unsafe fn stroked(path: Ref, width: f64) -> Ref {
    unsafe { CGPathCreateCopyByStrokingPath(path, ptr::null(), width, ROUND, ROUND, 0.0) }
}

fn rad(degrees: f64) -> f64 {
    degrees * std::f64::consts::PI / 180.0
}

fn render(pixels: usize, file: &str) {
    unsafe {
        let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        let g = CGBitmapContextCreate(ptr::null_mut(), pixels, pixels, 8, 0, space, PREMULTIPLIED_LAST);
        CGContextScaleCTM(g, pixels as f64 / 1024.0, pixels as f64 / 1024.0);

        // macOS icon grid: an 824pt rounded square centred in a 1024pt canvas, lit from above,
        // with a faint glass rim along its upper edge.
        let tile = CGPathCreateWithRoundedRect(rect(100.0, 100.0, 824.0, 824.0), 185.0, 185.0, ptr::null());
        gradient_in(g, space, tile, TILE_TOP, TILE_BOTTOM, point(0.0, 924.0), point(0.0, 100.0), 1.0, 1.0);
        let rim_path = CGPathCreateWithRoundedRect(rect(103.0, 103.0, 818.0, 818.0), 182.0, 182.0, ptr::null());
        let rim = CGPathCreateCopyByStrokingPath(rim_path, ptr::null(), 6.0, ROUND, ROUND, 0.0);
        gradient_in(g, space, rim, WHITE, WHITE, point(0.0, 924.0), point(0.0, 520.0), 0.22, 0.0);

        // The question mark: a hook (the meter), a short stem and a dot. y grows upwards here.
        let (cx, cy, r, width) = (512.0, 598.0, 150.0, 100.0);
        let used_to = 8.0; // the filled part runs from the hook's start over the top to here
        let whole = CGPathCreateMutable();
        CGPathAddArc(whole, ptr::null(), cx, cy, r, rad(198.0), rad(-38.0), true);
        let end = CGPathGetCurrentPoint(whole);
        CGPathAddQuadCurveToPoint(whole, ptr::null(), cx + 6.0, end.y - 40.0, cx, 430.0);
        CGPathAddLineToPoint(whole, ptr::null(), cx, 410.0);
        let track = stroked(whole, width);
        CGContextSaveGState(g); // a soft shadow lifts the whole mark off the tile
        let shadow = CGColorCreateSRGB(0.0, 0.0, 0.0, 0.35);
        CGContextSetShadowWithColor(g, CGSize { width: 0.0, height: -10.0 }, 22.0, shadow);
        CFRelease(shadow);
        CGContextBeginTransparencyLayer(g, ptr::null_mut());
        fill_path(g, track, WHITE, 0.16);

        let used = CGPathCreateMutable();
        CGPathAddArc(used, ptr::null(), cx, cy, r, rad(198.0), rad(used_to), true);
        let used_stroke = stroked(used, width);
        let (from, to) = (point(cx - r, cy - r / 2.0), point(cx + r, cy + r));
        gradient_in(g, space, used_stroke, USED_START, USED_END, from, to, 1.0, 1.0);

        let dot = CGPathCreateWithEllipseInRect(rect(cx - 56.0, 246.0, 112.0, 112.0), ptr::null());
        fill_path(g, dot, WHITE, 1.0);
        CGContextEndTransparencyLayer(g);
        CGContextRestoreGState(g);

        let image = CGBitmapContextCreateImage(g);
        let path = cf_string(file);
        let url = CFURLCreateWithFileSystemPath(ptr::null_mut(), path, 0, 0);
        let kind = cf_string("public.png");
        let destination = CGImageDestinationCreateWithURL(url, kind, 1, ptr::null_mut());
        CGImageDestinationAddImage(destination, image, ptr::null_mut());
        if !CGImageDestinationFinalize(destination) {
            eprintln!("icon: could not write {file}");
            std::process::exit(1);
        }
        for object in [destination, kind, url, path, image, dot, used_stroke, used, track, whole, rim, rim_path, tile, g, space] {
            CFRelease(object);
        }
    }
}

fn main() {
    let Some(dir) = std::env::args().nth(1) else {
        eprintln!("usage: icon <dir.iconset>");
        std::process::exit(1);
    };
    // Up to 256pt@2x: Finder scales larger sizes, and the app stays small. macOS picks images by
    // pixel size, so 16pt@2x and 256pt@1x come from 32pt@1x and 128pt@2x.
    for (points, scale) in [(16, 1), (32, 1), (32, 2), (128, 1), (128, 2), (256, 2)] {
        let suffix = if scale == 2 { "@2x" } else { "" };
        render(points * scale, &format!("{dir}/icon_{points}x{points}{suffix}.png"));
    }
}
