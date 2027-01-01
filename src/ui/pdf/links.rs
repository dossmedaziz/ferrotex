//! Two things that the Rust bindings of Poppler leave out: where the links on a page lead, and
//! how a page is cropped. Like `names`, this calls the C library directly.

#![allow(unsafe_code)]

use glib::translate::ToGlibPtr;
use gtk::glib;
use poppler::ffi;

use super::Area;

/// A clickable place that leads to another place in the same document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    pub area: Area,
    /// Counted from 0.
    pub page: usize,
    /// How far down that page, in points, if the link says so.
    pub top: Option<f64>,
}

/// The visible part of a page as the file states it, which is before the page is turned.
pub fn crop_box(page: &poppler::Page) -> Area {
    let mut crop = ffi::PopplerRectangle {
        x1: 0.0,
        y1: 0.0,
        x2: 0.0,
        y2: 0.0,
    };
    // SAFETY: the page is valid for the whole call, which only fills in the rectangle.
    unsafe { ffi::poppler_page_get_crop_box(page.to_glib_none().0, &raw mut crop) };
    Area {
        left: crop.x1,
        top: crop.y1,
        right: crop.x2,
        bottom: crop.y2,
    }
}

/// The links on a page that stay in the document. Web links are left out.
pub fn on_page(document: &poppler::Document, page: &poppler::Page) -> Vec<Link> {
    let (_, height) = page.size();
    let mut links = Vec::new();
    // SAFETY: Poppler gives a list of link mappings that belongs to us until it is freed below.
    // Every pointer in it is checked before it is followed, and the type of an action says which
    // part of the union is valid.
    unsafe {
        let list = ffi::poppler_page_get_link_mapping(page.to_glib_none().0);
        let mut item = list;
        while let Some(node) = item.as_ref() {
            item = node.next;
            let Some(mapping) = node.data.cast::<ffi::PopplerLinkMapping>().as_ref() else {
                continue;
            };
            let Some(action) = mapping.action.as_ref() else {
                continue;
            };
            if action.type_ != ffi::POPPLER_ACTION_GOTO_DEST {
                continue;
            }
            if let Some((page, top)) = destination(document, action.goto_dest.dest) {
                let area = mapping.area;
                links.push(Link {
                    area: Area {
                        left: area.x1,
                        top: height - area.y2,
                        right: area.x2,
                        bottom: height - area.y1,
                    },
                    page,
                    top,
                });
            }
        }
        ffi::poppler_page_free_link_mapping(list);
    }
    links
}

/// Where a destination is: a page, and how far down it.
///
/// # Safety
/// `dest` must be null or point to a destination of this document.
unsafe fn destination(
    document: &poppler::Document,
    dest: *const ffi::PopplerDest,
) -> Option<(usize, Option<f64>)> {
    // SAFETY: the caller promises that the pointer is valid, and what Poppler gives for a name is
    // freed after its fields have been read.
    unsafe {
        let direct = dest.as_ref()?;
        if direct.type_ != ffi::POPPLER_DEST_NAMED {
            return place(document, direct);
        }
        if direct.named_dest.is_null() {
            return None;
        }
        let found = ffi::poppler_document_find_dest(document.to_glib_none().0, direct.named_dest);
        let result = found.as_ref().and_then(|dest| place(document, dest));
        if !found.is_null() {
            ffi::poppler_dest_free(found);
        }
        result
    }
}

fn place(document: &poppler::Document, dest: &ffi::PopplerDest) -> Option<(usize, Option<f64>)> {
    let number = dest.page_num.checked_sub(1)?;
    let page = document.page(number)?;
    let crop = crop_box(&page);
    // The second bit says whether the vertical position counts.
    let has_top = dest.type_ == ffi::POPPLER_DEST_XYZ && dest.change_left & 2 != 0;
    let top = has_top.then(|| (crop.bottom - dest.top).max(0.0));
    Some((usize::try_from(number).ok()?, top))
}
