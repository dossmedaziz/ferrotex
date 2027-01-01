//! The widget that shows the pages.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::glib::Properties;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};
use poppler::SelectionStyle;

use super::layout::{Frame, Layout, MAX_SCALE, MIN_SCALE, Position};
use super::links::{self, Link};
use super::renderer::{Done, Job, Renderer};
use super::{Area, FindState, PIXELS_PER_POINT, Picked};
use crate::latex::locate::ClickedText;
use crate::sync::Spot;

/// How many characters before a clicked word tell it from the same word elsewhere.
const CONTEXT: usize = 100;
/// SyncTeX gives equations no height.
const MIN_MARK_HEIGHT: f64 = 10.0;
const MARK_TIME: Duration = Duration::from_millis(2200);
/// How many pages before and after the visible ones are kept ready.
const NEARBY: usize = 1;
/// Regions of selected text are measured in this part of a point.
const FINE: f64 = 8.0;
const LINE: f64 = 48.0;
const ZOOM_STEP: f64 = 1.2;

struct Drawn {
    texture: gdk::MemoryTexture,
    scale: f64,
    /// Which version of the PDF this shows.
    version: u64,
}

/// A place on a page, in points from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    page: usize,
    x: f64,
    y: f64,
}

struct Mark {
    page: usize,
    area: Area,
    since: std::time::Instant,
}

/// One version of the PDF.
struct Loaded {
    document: poppler::Document,
    version: u64,
    sizes: Vec<(f64, f64)>,
    renderer: Renderer,
    pages: RefCell<HashMap<usize, poppler::Page>>,
    links: RefCell<HashMap<usize, Rc<Vec<Link>>>>,
}

impl Loaded {
    fn page(&self, index: usize) -> Option<poppler::Page> {
        if let Some(page) = self.pages.borrow().get(&index) {
            return Some(page.clone());
        }
        let page = self.document.page(i32::try_from(index).ok()?)?;
        self.pages.borrow_mut().insert(index, page.clone());
        Some(page)
    }

    fn links(&self, index: usize) -> Rc<Vec<Link>> {
        if let Some(links) = self.links.borrow().get(&index) {
            return links.clone();
        }
        let links = self
            .page(index)
            .map(|page| links::on_page(&self.document, &page));
        let links = Rc::new(links.unwrap_or_default());
        self.links.borrow_mut().insert(index, links.clone());
        links
    }
}

#[derive(Default)]
struct Search {
    query: String,
    matches: BTreeMap<usize, Vec<Area>>,
    current: Option<(usize, usize)>,
    /// The page the search started from.
    from: usize,
    done: bool,
}

impl Search {
    fn all(&self) -> Vec<(usize, usize)> {
        let pages = self.matches.iter();
        pages
            .flat_map(|(page, found)| (0..found.len()).map(|n| (*page, n)))
            .collect()
    }
}

type Listener<T> = RefCell<Option<Box<dyn Fn(T)>>>;

mod imp {
    use super::*;

    #[derive(Properties)]
    #[properties(wrapper_type = super::PdfView)]
    pub struct PdfView {
        #[property(get, set = Self::set_hadjustment, nullable, override_interface = gtk::Scrollable)]
        pub hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        pub vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set, override_interface = gtk::Scrollable)]
        pub hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(get, set, override_interface = gtk::Scrollable)]
        pub vscroll_policy: Cell<gtk::ScrollablePolicy>,

        pub(super) loaded: RefCell<Option<Rc<Loaded>>>,
        pub(super) layout: RefCell<Layout>,
        pub(super) position: Cell<Position>,
        /// The scroll bars are being set by the view itself.
        pub(super) arranging: Cell<bool>,
        pub(super) drawn: RefCell<HashMap<usize, Drawn>>,
        pub(super) versions: Cell<u64>,
        pub(super) pointer: Cell<(f64, f64)>,
        /// Where the selection starts and ends, in the order it was made.
        pub(super) selection: Cell<Option<(Place, Place)>>,
        pub(super) selected: RefCell<HashMap<usize, Vec<Area>>>,
        pub(super) search: RefCell<Search>,
        pub(super) mark: RefCell<Option<Mark>>,
        /// To be shown once the view has a size.
        pub(super) waiting: Cell<Option<Spot>>,
        pub(super) on_moved: Listener<()>,
        pub(super) on_found: Listener<FindState>,
        pub(super) on_picked: Listener<Picked>,
    }

    impl Default for PdfView {
        fn default() -> Self {
            Self {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                loaded: RefCell::default(),
                layout: RefCell::default(),
                position: Cell::default(),
                arranging: Cell::default(),
                drawn: RefCell::default(),
                versions: Cell::default(),
                pointer: Cell::default(),
                selection: Cell::default(),
                selected: RefCell::default(),
                search: RefCell::default(),
                mark: RefCell::default(),
                waiting: Cell::default(),
                on_moved: RefCell::default(),
                on_found: RefCell::default(),
                on_picked: RefCell::default(),
            }
        }
    }

    impl PdfView {
        fn follow(&self, adjustment: Option<&gtk::Adjustment>) {
            if let Some(adjustment) = adjustment {
                let view = self.obj().downgrade();
                adjustment.connect_value_changed(move |_| {
                    if let Some(view) = view.upgrade()
                        && !view.imp().arranging.get()
                    {
                        view.scrolled();
                    }
                });
            }
        }

        fn set_hadjustment(&self, adjustment: Option<gtk::Adjustment>) {
            self.follow(adjustment.as_ref());
            self.hadjustment.replace(adjustment);
        }

        fn set_vadjustment(&self, adjustment: Option<gtk::Adjustment>) {
            self.follow(adjustment.as_ref());
            self.vadjustment.replace(adjustment);
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PdfView {
        const NAME: &'static str = "TexPdfView";
        type Type = super::PdfView;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("pdfview");
            class.set_accessible_role(gtk::AccessibleRole::Document);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for PdfView {
        fn constructed(&self) {
            self.parent_constructed();
            let view = self.obj();
            view.set_focusable(true);
            view.set_overflow(gtk::Overflow::Hidden);
            super::super::name_for_screen_readers(&*view, "PDF");
            view.connect_input();
        }
    }

    impl WidgetImpl for PdfView {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            self.obj().arrange();
            if let Some(spot) = self.waiting.take() {
                self.obj().reveal(spot);
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }

    impl ScrollableImpl for PdfView {
        fn border(&self) -> Option<gtk::Border> {
            None
        }
    }
}

glib::wrapper! {
    pub struct PdfView(ObjectSubclass<imp::PdfView>)
        @extends gtk::Widget,
        @implements gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl PdfView {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn on_moved(&self, listener: impl Fn(()) + 'static) {
        self.imp().on_moved.replace(Some(Box::new(listener)));
    }

    pub fn on_found(&self, listener: impl Fn(FindState) + 'static) {
        self.imp().on_found.replace(Some(Box::new(listener)));
    }

    pub fn on_picked(&self, listener: impl Fn(Picked) + 'static) {
        self.imp().on_picked.replace(Some(Box::new(listener)));
    }

    fn loaded(&self) -> Option<Rc<Loaded>> {
        self.imp().loaded.borrow().clone()
    }

    pub fn is_loaded(&self) -> bool {
        self.imp().loaded.borrow().is_some()
    }

    /// Shows another version of the PDF at the same place. The old pages stay on screen until the
    /// new ones have been drawn, so that compiling doesn't make it flash.
    pub fn load(&self, bytes: Vec<u8>) -> Result<(), glib::Error> {
        let bytes = glib::Bytes::from_owned(bytes);
        let document = poppler::Document::from_bytes(&bytes, None)?;
        let imp = self.imp();
        let version = imp.versions.get() + 1;
        imp.versions.set(version);
        let (results, mut incoming) = mpsc::unbounded();
        let count = usize::try_from(document.n_pages()).unwrap_or(0);
        let loaded = Loaded {
            renderer: Renderer::start(bytes, results),
            sizes: Vec::new(),
            pages: RefCell::default(),
            links: RefCell::default(),
            document,
            version,
        };
        // A damaged page still gets a place, so that the others keep their numbers.
        let size = |page| loaded.page(page).map_or((595.0, 842.0), |page| page.size());
        let sizes = (0..count).map(size).collect();
        imp.loaded
            .replace(Some(Rc::new(Loaded { sizes, ..loaded })));
        imp.selection.take();
        imp.selected.borrow_mut().clear();
        imp.mark.take();

        let view = self.downgrade();
        glib::spawn_future_local(async move {
            while let Some(done) = incoming.next().await {
                let Some(view) = view.upgrade() else {
                    break;
                };
                view.receive(version, done);
            }
        });
        self.arrange();
        let query = std::mem::take(&mut *imp.search.borrow_mut()).query;
        self.search(&query);
        Ok(())
    }

    pub fn clear(&self) {
        let imp = self.imp();
        imp.loaded.take();
        imp.layout.take();
        imp.drawn.borrow_mut().clear();
        imp.selection.take();
        imp.selected.borrow_mut().clear();
        imp.search.take();
        imp.mark.take();
        imp.waiting.take();
        self.queue_draw();
    }

    fn receive(&self, version: u64, done: Done) {
        if self.loaded().is_none_or(|loaded| loaded.version != version) {
            return;
        }
        match done {
            Done::Page { job, texture } => {
                let scale = job.scale;
                let drawn = Drawn {
                    texture,
                    scale,
                    version,
                };
                self.imp().drawn.borrow_mut().insert(job.page, drawn);
                self.queue_draw();
            }
            Done::Found {
                query,
                page,
                matches,
                last,
            } => self.receive_matches(&query, page, matches, last),
        }
    }

    // ------------------------------------------------------------ place and size

    fn scroll(&self) -> (f64, f64) {
        let value = |a: &RefCell<Option<gtk::Adjustment>>| {
            a.borrow().as_ref().map_or(0.0, AdjustmentExt::value)
        };
        (
            value(&self.imp().hadjustment),
            value(&self.imp().vadjustment),
        )
    }

    fn scroll_by(&self, x: f64, y: f64) {
        let imp = self.imp();
        for (adjustment, by) in [(&imp.hadjustment, x), (&imp.vadjustment, y)] {
            let adjustment = adjustment.borrow().clone();
            if let Some(adjustment) = adjustment.filter(|_| by != 0.0) {
                adjustment.set_value(adjustment.value() + by);
            }
        }
    }

    fn view_size(&self) -> (f64, f64) {
        (
            f64::from(WidgetExt::width(self)),
            f64::from(WidgetExt::height(self)),
        )
    }

    /// Lays out the pages for the current size and goes to the remembered position.
    fn arrange(&self) {
        let imp = self.imp();
        let (width, height) = self.view_size();
        let Some(loaded) = self.loaded().filter(|_| width > 0.0 && height > 0.0) else {
            return;
        };
        let position = imp.position.get();
        let layout = Layout::new(&loaded.sizes, width, position.scale);
        let (left, top) = layout.scroll_to(&position);
        let sizes = (layout.width, layout.height);
        imp.layout.replace(layout);
        imp.arranging.set(true);
        for (adjustment, value, size, view) in [
            (&imp.hadjustment, left, sizes.0, width),
            (&imp.vadjustment, top, sizes.1, height),
        ] {
            let adjustment = adjustment.borrow().clone();
            if let Some(adjustment) = adjustment {
                let size = size.max(view);
                adjustment.configure(value, 0.0, size, LINE, view * 0.9, view);
            }
        }
        imp.arranging.set(false);
        self.view_changed();
    }

    /// The reader scrolled.
    fn scrolled(&self) {
        let (left, top) = self.scroll();
        let imp = self.imp();
        let scale = imp.position.get().scale;
        imp.position
            .set(imp.layout.borrow().position(left, top, scale));
        self.view_changed();
    }

    fn view_changed(&self) {
        self.request_pages();
        self.queue_draw();
        if let Some(listener) = &*self.imp().on_moved.borrow() {
            listener(());
        }
    }

    pub fn position(&self) -> Position {
        self.imp().position.get()
    }

    pub fn set_position(&self, position: Position) {
        self.imp().position.set(position);
        self.arrange();
    }

    /// The page in view and the number of pages, counted from 1.
    pub fn page(&self) -> (usize, usize) {
        let (_, top) = self.scroll();
        let layout = self.imp().layout.borrow();
        let page = layout.main_page(top, self.view_size().1);
        (page + 1, layout.pages.len().max(1))
    }

    pub fn scale(&self) -> f64 {
        self.imp().layout.borrow().scale
    }

    pub fn fits_width(&self) -> bool {
        self.position().scale.is_none()
    }

    /// Goes to a page, counted from 1.
    pub fn go_to_page(&self, page: usize) {
        let last = self.page().1;
        self.go_to(page.clamp(1, last) - 1, 0.0);
    }

    /// Scrolls to a place on a page. At the top, it shows some of the space above the page.
    fn go_to(&self, page: usize, points: f64) {
        let imp = self.imp();
        let layout = imp.layout.borrow().clone();
        if let Some(frame) = layout.pages.get(page) {
            let down = points * layout.scale * PIXELS_PER_POINT - super::layout::GAP / 2.0;
            let position = Position {
                page,
                down: down / frame.height,
                ..imp.position.get()
            };
            self.set_position(position);
        }
    }

    pub fn fit_width(&self) {
        let position = Position {
            scale: None,
            right: 0.0,
            ..self.position()
        };
        self.set_position(position);
    }

    pub fn zoom(&self, steps: f64) {
        let (width, height) = self.view_size();
        self.zoom_to(
            self.scale() * ZOOM_STEP.powf(steps),
            (width / 2.0, height / 2.0),
        );
    }

    /// Changes the size. The place at `fixed` in the view stays where it is.
    fn zoom_to(&self, scale: f64, fixed: (f64, f64)) {
        let imp = self.imp();
        let Some(loaded) = self.loaded() else {
            return;
        };
        let (left, top) = self.scroll();
        let scale = Some(scale.clamp(MIN_SCALE, MAX_SCALE));
        let old = imp.layout.borrow().clone();
        let new = Layout::new(&loaded.sizes, self.view_size().0, scale);
        let place = old.position(left + fixed.0, top + fixed.1, scale);
        let (x, y) = new.scroll_to(&place);
        let limit = |value: f64, size: f64, view: f64| value.clamp(0.0, (size - view).max(0.0));
        let (width, height) = self.view_size();
        let x = limit(x - fixed.0, new.width, width);
        let y = limit(y - fixed.1, new.height, height);
        self.set_position(new.position(x, y, scale));
    }

    // ------------------------------------------------------------ drawing

    fn visible_pages(&self) -> Range<usize> {
        let (_, top) = self.scroll();
        let layout = self.imp().layout.borrow();
        layout.pages_between(top, top + self.view_size().1)
    }

    /// Has the pages drawn that are in view or close to it, and forgets those far away.
    fn request_pages(&self) {
        let Some(loaded) = self.loaded() else {
            return;
        };
        let visible = self.visible_pages();
        let scale = self.scale() * f64::from(WidgetExt::scale_factor(self));
        let first = visible.start.saturating_sub(NEARBY);
        let nearby = first..(visible.end + NEARBY).min(loaded.sizes.len());
        let mut drawn = self.imp().drawn.borrow_mut();
        drawn.retain(|page, _| nearby.contains(page));
        let is_ready = |page: &usize| {
            drawn.get(page).is_some_and(|drawn| {
                drawn.version == loaded.version && (drawn.scale - scale).abs() < 1e-6
            })
        };
        let hidden = nearby.filter(|page| !visible.contains(page));
        let wanted = visible.clone().chain(hidden).filter(|page| !is_ready(page));
        loaded
            .renderer
            .draw(wanted.map(|page| Job { page, scale }).collect());
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        if !self.is_loaded() {
            return;
        }
        let (left, top) = self.scroll();
        let layout = imp.layout.borrow().clone();
        let points = layout.scale * PIXELS_PER_POINT;
        let drawn = imp.drawn.borrow();
        let search = imp.search.borrow();
        let selected = imp.selected.borrow();
        for page in self.visible_pages() {
            let frame = layout.pages[page];
            let origin = (frame.left - left.round(), frame.top - top.round());
            let sheet = rect(origin, (0.0, 0.0, frame.width, frame.height));
            let outline = rect(origin, (-1.0, -1.0, frame.width + 2.0, frame.height + 2.0));
            snapshot.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.18), &outline);
            snapshot.append_color(&gdk::RGBA::WHITE, &sheet);
            if let Some(drawn) = drawn.get(&page) {
                snapshot.append_texture(&drawn.texture, &sheet);
            }
            let fill = |area: &Area, colour: &gdk::RGBA| {
                let (x, y) = (area.left * points, area.top * points);
                let size = (
                    (area.right - area.left) * points,
                    (area.bottom - area.top) * points,
                );
                snapshot.append_color(colour, &rect(origin, (x, y, size.0, size.1)));
            };
            for (index, area) in search.matches.get(&page).into_iter().flatten().enumerate() {
                let current = search.current == Some((page, index));
                let colour = if current {
                    gdk::RGBA::new(1.0, 0.45, 0.0, 0.5)
                } else {
                    gdk::RGBA::new(1.0, 0.85, 0.0, 0.4)
                };
                fill(area, &colour);
            }
            for area in selected.get(&page).into_iter().flatten() {
                fill(area, &gdk::RGBA::new(0.21, 0.52, 0.89, 0.3));
            }
            if let Some(mark) = imp.mark.borrow().as_ref().filter(|mark| mark.page == page) {
                let passed = mark.since.elapsed().as_secs_f32() / MARK_TIME.as_secs_f32();
                // Stays for the first half, and then fades.
                let strength = (2.0 * (1.0 - passed)).clamp(0.0, 1.0);
                fill(&mark.area, &gdk::RGBA::new(1.0, 0.75, 0.0, 0.45 * strength));
            }
        }
    }

    // ------------------------------------------------------------ the mouse and the keyboard

    /// The place on a page that a point in the view shows, if it is on one.
    fn place_at(&self, x: f64, y: f64) -> Option<Place> {
        let place = self.nearest_place(x, y)?;
        let (width, height) = *self.loaded()?.sizes.get(place.page)?;
        let inside = (0.0..=width).contains(&place.x) && (0.0..=height).contains(&place.y);
        inside.then_some(place)
    }

    fn nearest_place(&self, x: f64, y: f64) -> Option<Place> {
        let (left, top) = self.scroll();
        let layout = self.imp().layout.borrow();
        let page = layout.page_at(top + y);
        let Frame {
            left: page_left,
            top: page_top,
            ..
        } = *layout.pages.get(page)?;
        let points = layout.scale * PIXELS_PER_POINT;
        Some(Place {
            page,
            x: (left + x - page_left) / points,
            y: (top + y - page_top) / points,
        })
    }

    fn link_at(&self, x: f64, y: f64) -> Option<Link> {
        let place = self.place_at(x, y)?;
        let links = self.loaded()?.links(place.page);
        links
            .iter()
            .find(|link| link.area.contains(place.x, place.y))
            .copied()
    }

    fn connect_input(&self) {
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(|motion, x, y| {
            if let Some(view) = motion.widget().and_downcast::<Self>() {
                view.imp().pointer.set((x, y));
                let cursor = if view.link_at(x, y).is_some() {
                    Some("pointer")
                } else if view.place_at(x, y).is_some() {
                    Some("text")
                } else {
                    None
                };
                view.set_cursor_from_name(cursor);
            }
        });
        self.add_controller(motion);

        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        click.connect_pressed(|click, presses, x, y| {
            let Some(view) = click.widget().and_downcast::<Self>() else {
                return;
            };
            view.grab_focus();
            let control = click
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK);
            if control || presses == 2 {
                view.pick(x, y);
            } else if presses == 1 {
                view.select(None);
            }
        });
        click.connect_released(|click, presses, x, y| {
            if let Some(view) = click.widget().and_downcast::<Self>()
                && presses == 1
                && view.imp().selection.get().is_none()
                && !click
                    .current_event_state()
                    .contains(gdk::ModifierType::CONTROL_MASK)
                && let Some(link) = view.link_at(x, y)
            {
                view.go_to(link.page, link.top.unwrap_or(0.0));
            }
        });
        self.add_controller(click.clone());

        let drag = gtk::GestureDrag::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        drag.connect_drag_update(|drag, by_x, by_y| {
            let (Some(view), Some((x, y))) =
                (drag.widget().and_downcast::<Self>(), drag.start_point())
            else {
                return;
            };
            if by_x.hypot(by_y) < 4.0 && view.imp().selection.get().is_none() {
                return;
            }
            let start = view.imp().selection.get().map(|(start, _)| start);
            let start = start.or_else(|| view.nearest_place(x, y));
            let end = view.nearest_place(x + by_x, y + by_y);
            view.select(start.zip(end));
        });
        self.add_controller(drag.clone());
        drag.group_with(&click);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.connect_scroll(|wheel, _, by| {
            let control = wheel
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK);
            match wheel.widget().and_downcast::<Self>() {
                Some(view) if control => {
                    let scale = view.scale() * ZOOM_STEP.powf(-by.clamp(-3.0, 3.0) / 2.0);
                    view.zoom_to(scale, view.imp().pointer.get());
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.add_controller(wheel);

        let pinch = gtk::GestureZoom::new();
        let before = Rc::new(Cell::new(1.0));
        pinch.connect_begin({
            let before = before.clone();
            move |pinch, _| {
                if let Some(view) = pinch.widget().and_downcast::<Self>() {
                    before.set(view.scale());
                }
            }
        });
        pinch.connect_scale_changed(move |pinch, by| {
            if let Some(view) = pinch.widget().and_downcast::<Self>() {
                let pointer = view.imp().pointer.get();
                let middle = pinch.bounding_box_center().unwrap_or(pointer);
                view.zoom_to(before.get() * by, middle);
            }
        });
        self.add_controller(pinch);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(|keys, key, _, modifiers| {
            let handled = keys
                .widget()
                .and_downcast::<Self>()
                .is_some_and(|view| view.on_key(key, modifiers));
            if handled {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.add_controller(keys);
    }

    fn on_key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        let screen = self.view_size().1 * 0.9;
        if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
            match key {
                gdk::Key::c | gdk::Key::C => self.copy(),
                gdk::Key::Home => self.go_to_page(1),
                gdk::Key::End => self.go_to_page(usize::MAX),
                _ => return false,
            }
            return true;
        }
        match key {
            gdk::Key::Down => self.scroll_by(0.0, LINE),
            gdk::Key::Up => self.scroll_by(0.0, -LINE),
            gdk::Key::Right => self.scroll_by(LINE, 0.0),
            gdk::Key::Left => self.scroll_by(-LINE, 0.0),
            gdk::Key::space if shift => self.scroll_by(0.0, -screen),
            gdk::Key::Page_Down | gdk::Key::space => self.scroll_by(0.0, screen),
            gdk::Key::Page_Up => self.scroll_by(0.0, -screen),
            gdk::Key::Home => self.go_to_page(1),
            gdk::Key::End => self.scroll_by(0.0, f64::from(u32::MAX)),
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------ selecting text

    fn select(&self, range: Option<(Place, Place)>) {
        let imp = self.imp();
        if range.is_none() && imp.selection.get().is_none() {
            return;
        }
        imp.selection.set(range);
        let mut selected = HashMap::new();
        for (page, mut area) in self.selected_parts() {
            if let Some(page_object) = self.loaded().and_then(|loaded| loaded.page(page)) {
                selected.insert(
                    page,
                    regions(&page_object, SelectionStyle::Glyph, &mut area),
                );
            }
        }
        imp.selected.replace(selected);
        self.queue_draw();
    }

    /// The part of each page that is selected.
    fn selected_parts(&self) -> Vec<(usize, poppler::Rectangle)> {
        let (Some((a, b)), Some(loaded)) = (self.imp().selection.get(), self.loaded()) else {
            return Vec::new();
        };
        let is_ordered = (a.page, a.y) <= (b.page, b.y);
        let (start, end) = if is_ordered { (a, b) } else { (b, a) };
        let part = |page: usize| {
            let (width, height) = loaded.sizes.get(page).copied().unwrap_or_default();
            let from = if page == start.page {
                (start.x, start.y)
            } else {
                (0.0, 0.0)
            };
            let to = if page == end.page {
                (end.x, end.y)
            } else {
                (width, height)
            };
            (page, rectangle(from, to))
        };
        (start.page..=end.page).map(part).collect()
    }

    fn copy(&self) {
        let mut text = String::new();
        for (page, mut area) in self.selected_parts() {
            if let Some(page) = self.loaded().and_then(|loaded| loaded.page(page))
                && let Some(part) = page.selected_text(SelectionStyle::Glyph, &mut area)
            {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&part);
            }
        }
        if !text.is_empty() {
            WidgetExt::clipboard(self).set_text(&text);
        }
    }

    // ------------------------------------------------------------ SyncTeX

    /// The reader wants to see where a place comes from.
    fn pick(&self, x: f64, y: f64) {
        let (Some(place), Some(loaded)) = (self.place_at(x, y), self.loaded()) else {
            return;
        };
        let Some(page) = loaded.page(place.page) else {
            return;
        };
        let (width, _) = page.size();
        // SyncTeX counts on the page as it was before it was turned.
        let (x, y) = if is_turned(&page) {
            (place.y, width - place.x)
        } else {
            (place.x, place.y)
        };
        let picked = Picked {
            page: u32::try_from(place.page + 1).unwrap_or(1),
            x,
            y,
            text: clicked_text(&page, place.x, place.y),
        };
        if let Some(listener) = &*self.imp().on_picked.borrow() {
            listener(picked);
        }
    }

    /// Scrolls to a place, unless it is in view already, and highlights it for a moment.
    pub fn reveal(&self, spot: Spot) {
        let imp = self.imp();
        let (width, height) = self.view_size();
        let page = usize::try_from(spot.page).unwrap_or(1).saturating_sub(1);
        let loaded = self
            .loaded()
            .filter(|_| width > 0.0 && WidgetExt::is_mapped(self));
        let Some(page_object) = loaded.and_then(|loaded| loaded.page(page)) else {
            imp.waiting.set(Some(spot));
            return;
        };
        let (left, top) = (spot.left - 3.0, spot.top - 2.0);
        let right = spot.left + spot.width + 3.0;
        let bottom = spot.top + spot.height.max(MIN_MARK_HEIGHT) + 2.0;
        let area = if is_turned(&page_object) {
            let width = page_object.size().0;
            Area {
                left: width - bottom,
                top: left,
                right: width - top,
                bottom: right,
            }
        } else {
            Area {
                left,
                top,
                right,
                bottom,
            }
        };
        self.show_area(page, &area, (width, height));
        let since = std::time::Instant::now();
        imp.mark.replace(Some(Mark { page, area, since }));
        self.queue_draw();
        self.add_tick_callback(move |view, _| {
            let mut mark = view.imp().mark.borrow_mut();
            if mark.as_ref().is_none_or(|mark| mark.since != since) {
                return glib::ControlFlow::Break;
            }
            view.queue_draw();
            if since.elapsed() < MARK_TIME {
                glib::ControlFlow::Continue
            } else {
                mark.take();
                glib::ControlFlow::Break
            }
        });
    }

    /// Scrolls so that a part of a page is in view.
    fn show_area(&self, page: usize, area: &Area, (width, height): (f64, f64)) {
        let (left, top) = self.scroll();
        let layout = self.imp().layout.borrow().clone();
        let Some(frame) = layout.pages.get(page) else {
            return;
        };
        let points = layout.scale * PIXELS_PER_POINT;
        let (x, y) = (
            frame.left + area.left * points,
            frame.top + area.top * points,
        );
        let tall = (area.bottom - area.top) * points;
        let mut by = (0.0, 0.0);
        if y < top || y + tall.min(height / 2.0) > top + height {
            by.1 = y - height / 3.0 - top;
        }
        if x < left || x > left + width * 0.8 {
            by.0 = x - 20.0 - left;
        }
        self.scroll_by(by.0, by.1);
    }

    // ------------------------------------------------------------ searching

    /// Looks for a text, and goes to the first match from here on.
    pub fn search(&self, query: &str) {
        let Some(loaded) = self.loaded() else {
            return;
        };
        let search = Search {
            query: query.to_owned(),
            from: self.page().0 - 1,
            done: query.is_empty(),
            ..Search::default()
        };
        self.imp().search.replace(search);
        loaded
            .renderer
            .search((!query.is_empty()).then(|| query.to_owned()));
        self.search_changed();
    }

    fn receive_matches(&self, query: &str, page: usize, matches: Vec<Area>, last: bool) {
        let found = {
            let mut search = self.imp().search.borrow_mut();
            if search.query != query {
                return;
            }
            if !matches.is_empty() {
                search.matches.insert(page, matches);
            }
            search.done |= last;
            // The first match may turn out to be before the place where the search began.
            let first = match search.matches.range(search.from..).next() {
                Some((page, _)) => Some((*page, 0)),
                None if search.done => search.all().first().copied(),
                None => None,
            };
            let is_new = search.current.is_none();
            if is_new {
                search.current = first;
            }
            is_new && first.is_some()
        };
        if found {
            self.show_match();
        }
        self.search_changed();
    }

    pub fn step(&self, forward: bool) {
        {
            let mut search = self.imp().search.borrow_mut();
            let all = search.all();
            let Some(current) = search.current else {
                return;
            };
            let index = all.iter().position(|at| *at == current).unwrap_or(0);
            let step = if forward { 1 } else { all.len() - 1 };
            search.current = all.get((index + step) % all.len()).copied();
        }
        self.show_match();
        self.search_changed();
    }

    fn show_match(&self) {
        let place = {
            let search = self.imp().search.borrow();
            search
                .current
                .and_then(|(page, index)| Some((page, *search.matches.get(&page)?.get(index)?)))
        };
        if let Some((page, area)) = place {
            self.show_area(page, &area, self.view_size());
        }
    }

    fn search_changed(&self) {
        self.queue_draw();
        let search = self.imp().search.borrow();
        let all = search.all();
        let current = search.current;
        let state = FindState {
            current: current
                .and_then(|c| all.iter().position(|at| *at == c))
                .map_or(0, |n| n + 1),
            total: all.len(),
            done: search.done,
        };
        drop(search);
        if let Some(listener) = &*self.imp().on_found.borrow() {
            listener(state);
        }
    }
}

fn rect(origin: (f64, f64), (x, y, width, height): (f64, f64, f64, f64)) -> graphene::Rect {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "GTK draws with this precision"
    )]
    let small = |n: f64| n as f32;
    graphene::Rect::new(
        small(origin.0 + x),
        small(origin.1 + y),
        small(width),
        small(height),
    )
}

fn rectangle(from: (f64, f64), to: (f64, f64)) -> poppler::Rectangle {
    let mut area = poppler::Rectangle::new();
    area.set_x1(from.0);
    area.set_y1(from.1);
    area.set_x2(to.0);
    area.set_y2(to.1);
    area
}

/// Whether the page is shown on its side, which Poppler only tells by the size.
fn is_turned(page: &poppler::Page) -> bool {
    let crop = links::crop_box(page);
    let is_wide = |width: f64, height: f64| width > height + 0.5;
    let (width, height) = page.size();
    let (own_width, own_height) = (crop.right - crop.left, crop.bottom - crop.top);
    is_wide(width, height) && is_wide(own_height, own_width)
        || is_wide(height, width) && is_wide(own_width, own_height)
}

/// Where the text in a selection is.
fn regions(
    page: &poppler::Page,
    style: SelectionStyle,
    area: &mut poppler::Rectangle,
) -> Vec<Area> {
    let Some(region) = page.selected_region(FINE, style, area) else {
        return Vec::new();
    };
    (0..region.num_rectangles())
        .map(|index| {
            let part = region.rectangle(index);
            let points = |n: i32| f64::from(n) / FINE;
            Area {
                left: points(part.x()),
                top: points(part.y()),
                right: points(part.x() + part.width()),
                bottom: points(part.y() + part.height()),
            }
        })
        .collect()
}

/// The word at a place, and the text before it.
fn clicked_text(page: &poppler::Page, x: f64, y: f64) -> Option<ClickedText> {
    let mut point = rectangle((x, y), (x, y));
    let parts = regions(page, SelectionStyle::Word, &mut point);
    // Poppler also finds the nearest word when there is none here.
    let near = |area: &&Area| {
        (area.left - 2.0..=area.right + 2.0).contains(&x)
            && (area.top - 2.0..=area.bottom + 2.0).contains(&y)
    };
    let area = parts.iter().find(near)?;
    let middle = f64::midpoint(area.top, area.bottom);
    let text = |from: (f64, f64), to: (f64, f64)| {
        let text = page.selected_text(SelectionStyle::Glyph, &mut rectangle(from, to));
        text.map(String::from).unwrap_or_default()
    };
    // Up to the next blank, so this can include punctuation.
    let chunk = text((area.left + 0.1, middle), (area.right - 0.1, middle));
    let position = text((area.left + 0.1, middle), (x.max(area.left + 0.2), middle));
    let clicked = position.chars().count().saturating_sub(1);
    let chars: Vec<char> = chunk.trim().chars().collect();
    let is_word = |index: &usize| chars.get(*index).is_some_and(|c| c.is_alphanumeric());
    let clicked = clicked.min(chars.len().saturating_sub(1));
    let start = (0..clicked)
        .rev()
        .take_while(is_word)
        .last()
        .unwrap_or(clicked);
    let end = (start..chars.len()).take_while(is_word).last()? + 1;

    let before = text((0.0, 0.0), (area.left - 0.1, middle));
    let mut before: Vec<char> = before.trim_end().chars().collect();
    before.push(' ');
    before.extend(&chars[..start]);
    let from = before.len().saturating_sub(CONTEXT);
    Some(ClickedText {
        word: chars[start..end].iter().collect(),
        before: before[from..].iter().collect(),
    })
}
