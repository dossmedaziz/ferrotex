//! Draws pages and searches their text on a thread of its own, so that a complicated page never
//! holds up the window.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use futures_channel::mpsc;
use gtk::{cairo, gdk, glib};

use super::{Area, PIXELS_PER_POINT};
use crate::state::lock;

/// Beyond this, a page is drawn coarser than the screen could show it. It limits the memory that
/// a page takes to 160 MB.
const MAX_PIXELS: f64 = 40_000_000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Job {
    /// Counted from 0.
    pub page: usize,
    /// Pixels on the screen for each pixel at 100 %.
    pub scale: f64,
}

pub enum Done {
    Page {
        job: Job,
        texture: gdk::MemoryTexture,
    },
    /// The matches on one page, and whether it was the last one.
    Found {
        query: String,
        page: usize,
        matches: Vec<Area>,
        last: bool,
    },
}

#[derive(Default)]
struct Work {
    pages: VecDeque<Job>,
    /// The text to look for, and the page to go on with.
    search: Option<(String, usize)>,
    stop: bool,
}

/// Dropping this ends the thread.
pub struct Renderer {
    work: Arc<(Mutex<Work>, Condvar)>,
}

impl Renderer {
    pub fn start(bytes: glib::Bytes, results: mpsc::UnboundedSender<Done>) -> Self {
        let work = Arc::<(Mutex<Work>, Condvar)>::default();
        let shared = work.clone();
        thread::spawn(move || {
            // The caller has opened the same bytes already, and reports it if that fails.
            if let Ok(document) = poppler::Document::from_bytes(&bytes, None) {
                run(&document, &shared, &results);
            }
        });
        Self { work }
    }

    fn change(&self, change: impl FnOnce(&mut Work)) {
        change(&mut lock(&self.work.0));
        self.work.1.notify_one();
    }

    /// Replaces the list of pages to draw. The first one is drawn first.
    pub fn draw(&self, pages: Vec<Job>) {
        self.change(|work| work.pages = pages.into());
    }

    /// Looks for a text on all pages, instead of what it was looking for before.
    pub fn search(&self, query: Option<String>) {
        self.change(|work| work.search = query.map(|query| (query, 0)));
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.change(|work| work.stop = true);
    }
}

enum Task {
    Draw(Job),
    Search(String, usize),
}

fn next_task((work, changed): &(Mutex<Work>, Condvar), pages: usize) -> Option<Task> {
    let mut work = lock(work);
    loop {
        if work.stop {
            return None;
        }
        if let Some(job) = work.pages.pop_front() {
            return Some(Task::Draw(job));
        }
        if let Some((query, page)) = work.search.take() {
            if page + 1 < pages {
                work.search = Some((query.clone(), page + 1));
            }
            return Some(Task::Search(query, page));
        }
        work = changed
            .wait(work)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

fn run(
    document: &poppler::Document,
    work: &(Mutex<Work>, Condvar),
    results: &mpsc::UnboundedSender<Done>,
) {
    let count = usize::try_from(document.n_pages()).unwrap_or(0);
    let page = |index: usize| document.page(i32::try_from(index).ok()?);
    while let Some(task) = next_task(work, count) {
        let done = match task {
            Task::Draw(job) => page(job.page)
                .and_then(|page| draw(&page, job.scale))
                .map(|texture| Done::Page { job, texture }),
            Task::Search(query, index) => Some(Done::Found {
                matches: page(index).map_or_else(Vec::new, |page| find(&page, &query)),
                last: index + 1 >= count,
                page: index,
                query,
            }),
        };
        if done.is_some_and(|done| results.unbounded_send(done).is_err()) {
            break;
        }
    }
}

fn draw(page: &poppler::Page, scale: f64) -> Option<gdk::MemoryTexture> {
    let (width, height) = page.size();
    let wanted = scale * PIXELS_PER_POINT;
    let most = (MAX_PIXELS / (width * height)).sqrt();
    let size = |length: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "limited just above")]
        let pixels = (length * wanted.min(most)).round() as i32;
        pixels.max(1)
    };
    let (columns, rows) = (size(width), size(height));
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, columns, rows).ok()?;
    let stride = usize::try_from(surface.stride()).ok()?;
    {
        let context = cairo::Context::new(&surface).ok()?;
        context.set_source_rgb(1.0, 1.0, 1.0);
        context.paint().ok()?;
        context.scale(f64::from(columns) / width, f64::from(rows) / height);
        page.render(&context);
    }
    let pixels = glib::Bytes::from_owned(surface.take_data().ok()?);
    let format = if cfg!(target_endian = "little") {
        gdk::MemoryFormat::B8g8r8a8Premultiplied
    } else {
        gdk::MemoryFormat::A8r8g8b8Premultiplied
    };
    Some(gdk::MemoryTexture::new(
        columns, rows, format, &pixels, stride,
    ))
}

fn find(page: &poppler::Page, query: &str) -> Vec<Area> {
    let (_, height) = page.size();
    let matches = page.find_text(query);
    // Poppler counts from the bottom of the page.
    matches
        .iter()
        .map(|m| Area {
            left: m.x1().min(m.x2()),
            top: height - m.y1().max(m.y2()),
            right: m.x1().max(m.x2()),
            bottom: height - m.y1().min(m.y2()),
        })
        .collect()
}
