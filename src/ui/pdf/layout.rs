//! Where the pages are, at a given size. Lengths are in pixels, and in points on the pages.

use super::PIXELS_PER_POINT;

/// The space around the pages.
pub const GAP: f64 = 10.0;
pub const MIN_SCALE: f64 = 0.25;
pub const MAX_SCALE: f64 = 6.0;

/// Where the reader is. It means the same place at every size and in every version of the PDF.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Position {
    /// Counted from 0.
    pub page: usize,
    /// How far down the page the top of the view is, as part of its height.
    pub down: f64,
    /// How far to the right the view starts, as part of the page's width. This is negative when
    /// there is space on the left.
    pub right: f64,
    /// `None` fits the width of the view.
    pub scale: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub scale: f64,
    pub pages: Vec<Frame>,
    pub width: f64,
    pub height: f64,
}

impl Layout {
    /// Puts the pages below each other, in the middle of a view that is `view` pixels wide.
    pub fn new(sizes: &[(f64, f64)], view: f64, scale: Option<f64>) -> Self {
        let widest = sizes.iter().map(|size| size.0).fold(1.0, f64::max);
        let fitting = (view - 2.0 * GAP) / (widest * PIXELS_PER_POINT);
        let scale = scale.unwrap_or(fitting).clamp(MIN_SCALE, MAX_SCALE);
        let width = view.max(widest * scale * PIXELS_PER_POINT + 2.0 * GAP);
        let mut top = GAP;
        let pages = sizes
            .iter()
            .map(|(page_width, page_height)| {
                // Whole pixels keep the text sharp.
                let page_width = (page_width * scale * PIXELS_PER_POINT).round();
                let page_height = (page_height * scale * PIXELS_PER_POINT).round();
                let frame = Frame {
                    left: ((width - page_width) / 2.0).round(),
                    top,
                    width: page_width,
                    height: page_height,
                };
                top += page_height + GAP;
                frame
            })
            .collect();
        Self {
            scale,
            pages,
            width: width.round(),
            height: top,
        }
    }

    /// The page at a height, or the next one if there is only space there.
    pub fn page_at(&self, y: f64) -> usize {
        let after = self
            .pages
            .partition_point(|page| page.top + page.height <= y);
        after.min(self.pages.len().saturating_sub(1))
    }

    /// The pages between two heights.
    pub fn pages_between(&self, top: f64, bottom: f64) -> std::ops::Range<usize> {
        let first = self
            .pages
            .partition_point(|page| page.top + page.height <= top);
        let last = self.pages.partition_point(|page| page.top < bottom);
        first..last.max(first)
    }

    /// The page that takes up most of the view.
    pub fn main_page(&self, top: f64, view: f64) -> usize {
        let visible = |index: &usize| {
            let page = self.pages[*index];
            (page.top + page.height).min(top + view) - page.top.max(top)
        };
        let mut best = self.page_at(top);
        for index in self.pages_between(top, top + view) {
            if visible(&index) > visible(&best) + 0.5 {
                best = index;
            }
        }
        best
    }

    pub fn position(&self, left: f64, top: f64, scale: Option<f64>) -> Position {
        let page = self.page_at(top);
        self.pages
            .get(page)
            .map_or(Position::default(), |frame| Position {
                page,
                down: (top - frame.top) / frame.height,
                right: (left - frame.left) / frame.width,
                scale,
            })
    }

    /// The left and top edge of the view at a position. The document may have become shorter.
    pub fn scroll_to(&self, position: &Position) -> (f64, f64) {
        let page = position.page.min(self.pages.len().saturating_sub(1));
        self.pages.get(page).map_or((0.0, 0.0), |frame| {
            (
                (frame.left + position.right * frame.width).round(),
                (frame.top + position.down * frame.height).round(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A4: (f64, f64) = (595.0, 842.0);

    #[test]
    fn fits_the_widest_page() {
        let layout = Layout::new(&[A4, (842.0, 595.0)], 800.0, None);
        assert!((layout.pages[1].width - 780.0).abs() <= 1.0);
        assert!((layout.width - 800.0).abs() < 0.1);
        assert!(layout.pages[0].left > layout.pages[1].left);
    }

    #[test]
    fn keeps_the_place_at_another_size() {
        let small = Layout::new(&[A4; 5], 600.0, None);
        let frame = small.pages[3];
        let place = small.position(0.0, frame.top + frame.height * 0.4, None);
        assert_eq!(place.page, 3);
        let large = Layout::new(&[A4; 5], 1200.0, Some(2.0));
        let (_, top) = large.scroll_to(&place);
        let down = (top - large.pages[3].top) / large.pages[3].height;
        assert!((down - 0.4).abs() < 0.001);
        // With fewer pages, it is the last one.
        let short = Layout::new(&[A4; 2], 600.0, None);
        assert!(short.scroll_to(&place).1 > short.pages[1].top);
    }

    #[test]
    fn finds_the_pages_in_view() {
        let layout = Layout::new(&[A4; 4], 600.0, None);
        let second = layout.pages[1];
        assert_eq!(
            layout.pages_between(second.top + 5.0, second.top + 20.0),
            1..2
        );
        assert_eq!(
            layout.pages_between(second.top - 20.0, second.top + 20.0),
            0..2
        );
        assert_eq!(layout.main_page(second.top - 20.0, 300.0), 1);
        assert_eq!(layout.page_at(1e9), 3);
        assert_eq!(
            Layout::new(&[], 600.0, None).pages_between(0.0, 100.0),
            0..0
        );
    }
}
