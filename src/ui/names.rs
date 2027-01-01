//! Gives widgets a name for screen readers.

#![allow(unsafe_code)]

use std::ffi::{c_int, c_void};

use gtk::glib;
use gtk::glib::translate::{IntoGlib, ToGlibPtr};
use gtk::prelude::*;

unsafe extern "C" {
    // GTK has had this since 4.0, but the Rust bindings only offer it for GTK 4.10 and up.
    fn gtk_accessible_update_property_value(
        accessible: *mut c_void,
        count: c_int,
        properties: *mut c_int,
        values: *const glib::gobject_ffi::GValue,
    );
}

pub fn name_for_screen_readers(widget: &impl IsA<gtk::Widget>, name: &str) {
    let widget: *mut gtk::ffi::GtkWidget = widget.as_ref().to_glib_none().0;
    let value = name.to_value();
    let mut property = gtk::AccessibleProperty::Label.into_glib();
    // SAFETY: every widget implements GtkAccessible. The other two pointers are to one item each,
    // as the count says, and GTK copies what it needs before it returns.
    unsafe {
        gtk_accessible_update_property_value(
            widget.cast(),
            1,
            &raw mut property,
            value.to_glib_none().0,
        );
    }
}
