//! AppKit, Foundation, UserNotifications and ServiceManagement: constants and the few C functions.

use super::cg::CGRect;
use super::objc::Id;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    pub static NSAppearanceNameAqua: Id;
    pub static NSAppearanceNameDarkAqua: Id;
    pub static NSFontAttributeName: Id;
    pub static NSForegroundColorAttributeName: Id;
    pub static NSParagraphStyleAttributeName: Id;
    pub static NSFontDescriptorSystemDesignRounded: Id;
    pub static NSFontWeightRegular: f64;
    pub static NSFontWeightMedium: f64;
    pub static NSFontWeightSemibold: f64;
    pub static NSWorkspaceDidWakeNotification: Id;
    pub static NSCalibratedRGBColorSpace: Id;

    pub fn NSRectClip(rect: CGRect);
    pub fn NSRectFill(rect: CGRect);
    pub fn NSRectFillUsingOperation(rect: CGRect, operation: usize);
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    pub static NSRunLoopCommonModes: Id;
    pub fn NSLog(format: Id, ...);
}

// SMAppService and UNUserNotificationCenter live here; linking makes the classes available.
#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}
#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

pub const NS_UTF8_STRING_ENCODING: usize = 4;
pub const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;
pub const NS_VARIABLE_STATUS_ITEM_LENGTH: f64 = -1.0;
pub const NS_IMAGE_LEADING: isize = 7;
pub const NS_VIEW_LAYER_CONTENTS_REDRAW_ON_SET_NEEDS_DISPLAY: isize = 1;
pub const NS_LINE_BREAK_BY_TRUNCATING_TAIL: isize = 4;
pub const NS_LINE_BREAK_BY_TRUNCATING_MIDDLE: isize = 5;
pub const NS_TEXT_ALIGNMENT_RIGHT: isize = 2;
pub const NS_STRING_DRAWING_USES_LINE_FRAGMENT_ORIGIN: isize = 1;
pub const NS_STRING_DRAWING_USES_FONT_LEADING: isize = 2;
pub const NS_COMPOSITING_OPERATION_SOURCE_OVER: usize = 2;
pub const NS_COMPOSITING_OPERATION_SOURCE_ATOP: usize = 5;
pub const NS_EVENT_MASK_LEFT_MOUSE_UP: u64 = 1 << 2;
pub const NS_EVENT_MASK_LEFT_MOUSE_DRAGGED: u64 = 1 << 6;
pub const NS_EVENT_TYPE_LEFT_MOUSE_DOWN: usize = 1;
pub const NS_EVENT_TYPE_LEFT_MOUSE_UP: usize = 2;
pub const NS_EVENT_TYPE_MOUSE_MOVED: usize = 5;
pub const NS_FOCUS_RING_TYPE_NONE: usize = 1;
pub const NS_TRACKING_MOUSE_ENTERED_AND_EXITED: usize = 0x01;
pub const NS_TRACKING_MOUSE_MOVED: usize = 0x02;
pub const NS_TRACKING_ACTIVE_ALWAYS: usize = 0x80;
pub const NS_TRACKING_IN_VISIBLE_RECT: usize = 0x200;
pub const NS_BITMAP_IMAGE_FILE_TYPE_PNG: usize = 4;
pub const SM_APP_SERVICE_STATUS_ENABLED: isize = 1;
pub const UN_AUTHORIZATION_OPTION_ALERT: usize = 4;
pub const UN_AUTHORIZATION_STATUS_NOT_DETERMINED: isize = 0;
pub const UN_AUTHORIZATION_STATUS_AUTHORIZED: isize = 2;
pub const UN_NOTIFICATION_PRESENTATION_OPTION_LIST: usize = 8;
pub const UN_NOTIFICATION_PRESENTATION_OPTION_BANNER: usize = 16;
pub const UN_ALERT_STYLE_BANNER: isize = 1;
pub const UN_ALERT_STYLE_ALERT: isize = 2;
