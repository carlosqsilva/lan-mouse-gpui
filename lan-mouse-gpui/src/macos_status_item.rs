//! Menu bar item.
//!
//! Menu actions are sent over a channel instead of calling into the UI, because
//! AppKit may invoke them while GPUI's `App` is already borrowed.
#![allow(clashing_extern_declarations)]

use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char, c_double, c_void},
    sync::OnceLock,
};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::StatusItemEvent;

pub(crate) type Id = *mut c_void;
pub(crate) type Class = *mut c_void;
pub(crate) type Sel = *mut c_void;
type Bool = i8;

struct StatusItem {
    events: UnboundedSender<StatusItemEvent>,
    _delegate: Id,
    status_item: Id,
}

thread_local! {
    static STATUS_ITEM: RefCell<Option<StatusItem>> = const { RefCell::new(None) };
}

/// Creates the menu bar item. Call once, on the main thread, after launch.
pub fn setup() -> UnboundedReceiver<StatusItemEvent> {
    let (events, receiver) = unbounded();
    unsafe {
        let delegate = new_delegate();
        let menu = menu(&[
            menu_item(c"Open Lan Mouse", c"showLanMouse:"),
            separator_item(),
            menu_item(c"Quit Lan Mouse", c"quitLanMouse:"),
        ]);

        let status_bar = msg_send_id(class(c"NSStatusBar"), sel(c"systemStatusBar"));
        assert!(
            !status_bar.is_null(),
            "NSStatusBar systemStatusBar returned null"
        );
        let status_item = msg_send_id_f64(status_bar, sel(c"statusItemWithLength:"), -1.0);
        assert!(!status_item.is_null(), "statusItemWithLength returned null");
        // Retain so the status item survives autorelease pool drain.
        let status_item = msg_send_id(status_item, sel(c"retain"));

        let button = msg_send_id(status_item, sel(c"button"));
        assert!(!button.is_null(), "NSStatusItem.button was null");
        set_button_image(button);
        msg_send_void_id(button, sel(c"setToolTip:"), nsstring(c"Lan Mouse"));
        msg_send_void_id(status_item, sel(c"setMenu:"), menu);

        for item in menu_items(menu) {
            msg_send_void_id(item, sel(c"setTarget:"), delegate);
        }

        STATUS_ITEM.with(|item| {
            item.replace(Some(StatusItem {
                events,
                _delegate: delegate,
                status_item,
            }))
        });
        log::info!("menu bar item ready at {status_item:p}");
    }
    receiver
}

/// Whether macOS shows the item, for the self-test.
pub fn is_visible() -> bool {
    STATUS_ITEM.with(|item| {
        item.borrow()
            .as_ref()
            .is_some_and(|item| unsafe { msg_send_bool(item.status_item, sel(c"isVisible")) != 0 })
    })
}

/// Triggers a menu entry through AppKit, as a click would, for the self-test.
pub fn perform_menu_action(event: StatusItemEvent) {
    let index = match event {
        StatusItemEvent::Open => 0,
        StatusItemEvent::Quit => 2,
    };
    // Release the borrow first: the action handler borrows `STATUS_ITEM` again.
    let status_item = STATUS_ITEM.with(|item| item.borrow().as_ref().map(|i| i.status_item));
    if let Some(status_item) = status_item {
        unsafe {
            let menu = msg_send_id(status_item, sel(c"menu"));
            msg_send_void_usize(menu, sel(c"performActionForItemAtIndex:"), index);
        }
    }
}

// Prefer a pre-rendered template PNG (black silhouette with alpha) so macOS
// auto-tints the glyph to match the menu bar in light and dark modes.
// Falls back to the full-color icns, then to "LM" text.
unsafe fn set_button_image(button: Id) {
    if let Some(image) = load_menubar_template() {
        msg_send_void_bool(image, sel(c"setTemplate:"), 1);
        msg_send_void_id(button, sel(c"setImage:"), image);
        return;
    }
    if let Some(image) = load_app_icon() {
        msg_send_void_id(button, sel(c"setImage:"), image);
        return;
    }
    log::warn!("no menu bar image available; falling back to text title");
    msg_send_void_id(button, sel(c"setTitle:"), nsstring(c"LM"));
}

unsafe fn load_menubar_template() -> Option<Id> {
    let bundle = msg_send_id(class(c"NSBundle"), sel(c"mainBundle"));
    if bundle.is_null() {
        return None;
    }
    // also finds the images for other resolutions
    let image = msg_send_id_id(
        bundle,
        sel(c"imageForResource:"),
        nsstring(c"MenuBarIconTemplate"),
    );
    (!image.is_null()).then_some(image)
}

unsafe fn load_app_icon() -> Option<Id> {
    load_resource_image(c"icon", c"icns", MENUBAR_ICON_SIZE)
}

unsafe fn load_resource_image(name: &CStr, ext: &CStr, size_pt: c_double) -> Option<Id> {
    let bundle = msg_send_id(class(c"NSBundle"), sel(c"mainBundle"));
    if bundle.is_null() {
        return None;
    }
    let path = msg_send_id_id_id(
        bundle,
        sel(c"pathForResource:ofType:"),
        nsstring(name),
        nsstring(ext),
    );
    if path.is_null() {
        return None;
    }
    let image = msg_send_id_id(
        msg_send_id(class(c"NSImage"), sel(c"alloc")),
        sel(c"initWithContentsOfFile:"),
        path,
    );
    if image.is_null() {
        return None;
    }
    // Render at menu bar height; 22pt is the full status bar icon height.
    msg_send_void_size(image, sel(c"setSize:"), size_pt, size_pt);
    Some(image)
}

const MENUBAR_ICON_SIZE: c_double = 22.0;

unsafe fn menu(items: &[Id]) -> Id {
    let menu = msg_send_id(msg_send_id(class(c"NSMenu"), sel(c"alloc")), sel(c"init"));
    for item in items {
        msg_send_void_id(menu, sel(c"addItem:"), *item);
    }
    menu
}

unsafe fn menu_item(title: &CStr, action: &CStr) -> Id {
    msg_send_id_id_sel_id(
        msg_send_id(class(c"NSMenuItem"), sel(c"alloc")),
        sel(c"initWithTitle:action:keyEquivalent:"),
        nsstring(title),
        sel(action),
        nsstring(c""),
    )
}

unsafe fn separator_item() -> Id {
    msg_send_id(class(c"NSMenuItem"), sel(c"separatorItem"))
}

unsafe fn menu_items(menu: Id) -> Vec<Id> {
    let count = msg_send_usize(menu, sel(c"numberOfItems"));
    (0..count)
        .map(|idx| msg_send_id_usize(menu, sel(c"itemAtIndex:"), idx))
        .collect()
}

unsafe fn new_delegate() -> Id {
    let class = delegate_class();
    msg_send_id(msg_send_id(class, sel(c"alloc")), sel(c"init"))
}

fn delegate_class() -> Class {
    static CLASS: OnceLock<usize> = OnceLock::new();

    *CLASS.get_or_init(|| unsafe {
        let superclass = class(c"NSObject");
        let class_name = CString::new("LanMouseStatusItemDelegate").unwrap();
        let class = objc_allocateClassPair(superclass, class_name.as_ptr(), 0);
        assert!(!class.is_null(), "failed to allocate status item delegate");

        class_addMethod(
            class,
            sel(c"showLanMouse:"),
            show_lan_mouse as *const c_void,
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            class,
            sel(c"quitLanMouse:"),
            quit_lan_mouse as *const c_void,
            c"v@:@".as_ptr(),
        );
        objc_registerClassPair(class);
        class as usize
    }) as Class
}

extern "C" fn show_lan_mouse(_this: Id, _cmd: Sel, _sender: Id) {
    send(StatusItemEvent::Open);
}

extern "C" fn quit_lan_mouse(_this: Id, _cmd: Sel, _sender: Id) {
    send(StatusItemEvent::Quit);
}

fn send(event: StatusItemEvent) {
    STATUS_ITEM.with(|item| {
        if let Some(item) = item.borrow().as_ref() {
            let _ = item.events.unbounded_send(event);
        }
    });
}

pub(crate) unsafe fn class(name: &CStr) -> Class {
    let class = objc_getClass(name.as_ptr());
    assert!(!class.is_null(), "missing Objective-C class {name:?}");
    class
}

pub(crate) unsafe fn sel(name: &CStr) -> Sel {
    sel_registerName(name.as_ptr())
}

pub(crate) unsafe fn nsstring(value: &CStr) -> Id {
    msg_send_id_ptr(
        class(c"NSString"),
        sel(c"stringWithUTF8String:"),
        value.as_ptr(),
    )
}

#[link(name = "objc")]
extern "C" {
    fn objc_allocateClassPair(superclass: Class, name: *const c_char, extra_bytes: usize) -> Class;
    pub(crate) fn objc_getClass(name: *const c_char) -> Class;
    fn objc_registerClassPair(class: Class);
    fn sel_registerName(name: *const c_char) -> Sel;
    fn class_addMethod(class: Class, name: Sel, imp: *const c_void, types: *const c_char) -> Bool;
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    #[link_name = "objc_msgSend"]
    pub(crate) fn msg_send_id(receiver: Id, selector: Sel) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_id_f64(receiver: Id, selector: Sel, value: c_double) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_id_id_sel_id(receiver: Id, selector: Sel, a: Id, b: Sel, c: Id) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_id_id_id(receiver: Id, selector: Sel, a: Id, b: Id) -> Id;
    #[link_name = "objc_msgSend"]
    pub(crate) fn msg_send_id_id(receiver: Id, selector: Sel, a: Id) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_void_size(receiver: Id, selector: Sel, width: c_double, height: c_double);
    #[link_name = "objc_msgSend"]
    fn msg_send_id_ptr(receiver: Id, selector: Sel, value: *const c_char) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_id_usize(receiver: Id, selector: Sel, value: usize) -> Id;
    #[link_name = "objc_msgSend"]
    fn msg_send_usize(receiver: Id, selector: Sel) -> usize;
    #[link_name = "objc_msgSend"]
    fn msg_send_bool(receiver: Id, selector: Sel) -> Bool;
    #[link_name = "objc_msgSend"]
    fn msg_send_void_usize(receiver: Id, selector: Sel, value: usize);
    #[link_name = "objc_msgSend"]
    fn msg_send_void_bool(receiver: Id, selector: Sel, value: Bool);
    #[link_name = "objc_msgSend"]
    fn msg_send_void_id(receiver: Id, selector: Sel, value: Id);
}
