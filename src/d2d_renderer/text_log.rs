//! The texts of a frame and where they stand, written down for screen readers. Off unless one of
//! them reads the window (`accessibility::is_watched`).
use super::*;
use std::cell::RefCell;

#[derive(Clone, Debug, PartialEq)]
pub struct DrawnText {
    pub text: String,
    /// About where the letters are, in the coordinates of the window.
    pub rect: RectF,
    pub size: f32,
    pub weight: u16,
    /// 0 for the page, higher for the menus and dialogs above it, see `TextLog::next_layer`.
    pub layer: usize,
}

/// Everything that was drawn in one frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameTexts {
    pub texts: Vec<DrawnText>,
    /// Moving bars, which mark the song that is playing.
    pub bars: Vec<RectF>,
    /// How many hit regions there were when each layer above the page began.
    pub layer_starts: Vec<usize>,
}

impl FrameTexts {
    /// Layer in which hit region number `i` was made.
    pub fn layer_of(&self, i: usize) -> usize {
        self.layer_starts.iter().filter(|&&start| start <= i).count()
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Phase {
    #[default]
    Off,
    /// The next frame is to be written down.
    Armed,
    Writing,
    Done,
}

#[derive(Default)]
pub struct TextLog {
    phase: Cell<Phase>,
    clips: RefCell<Vec<RectF>>,
    frame: RefCell<FrameTexts>,
}

impl TextLog {
    pub fn arm(&self) {
        self.phase.set(Phase::Armed);
    }

    /// Whether the coming frame has to draw everything.
    pub fn is_armed(&self) -> bool {
        self.phase.get() == Phase::Armed
    }

    /// What was drawn since `arm`, or nothing when the window kept its picture.
    pub fn take(&self) -> Option<FrameTexts> {
        let wrote = matches!(self.phase.replace(Phase::Off), Phase::Writing | Phase::Done);
        wrote.then(|| self.frame.take())
    }

    pub(in crate::d2d_renderer) fn begin_frame(&self) {
        if self.phase.get() == Phase::Off {
            return;
        }
        self.phase.set(Phase::Writing);
        self.clips.borrow_mut().clear();
        self.frame.take();
    }

    /// What follows lies above everything so far, of which `regions` can be clicked.
    pub fn next_layer(&self, regions: usize) {
        if self.is_writing() {
            self.frame.borrow_mut().layer_starts.push(regions);
        }
    }

    /// Layer that is being drawn.
    pub fn layer(&self) -> usize {
        self.frame.borrow().layer_starts.len()
    }

    /// Nothing more of this frame matters.
    pub fn pause(&self) {
        if self.is_writing() {
            self.phase.set(Phase::Done);
        }
    }

    fn is_writing(&self) -> bool {
        self.phase.get() == Phase::Writing
    }

    fn is_clipped_away(&self, r: RectF) -> bool {
        let (x, y) = (r.center_x(), r.center_y());
        self.clips.borrow().iter().any(|c| !c.contains(x, y))
    }
}

/// Where the letters of `text` are inside the box they are drawn into.
fn letters(text: &str, rect: RectF, size: f32, align: TextAlign, vcenter: bool, wrap: bool) -> RectF {
    let em: f32 = text.chars().map(|c| if c.is_ascii() { 0.55 } else { 1.0 }).sum();
    let w = (em * size).min(rect.w);
    let line = size * 1.35;
    let h = if wrap && em * size > rect.w { rect.h } else { line.min(rect.h) };
    let x = match align {
        TextAlign::Left => rect.x,
        TextAlign::Center => rect.center_x() - w * 0.5,
        TextAlign::Right => rect.right() - w,
    };
    let y = if vcenter { rect.center_y() - h * 0.5 } else { rect.y };
    RectF::new(x, y, w, h)
}

impl D2DRenderer {
    /// `rect` as the current transform shows it.
    fn on_window(&self, rect: RectF) -> RectF {
        let mut m = Matrix3x2::identity();
        unsafe {
            self.dc.GetTransform(&mut m);
        }
        RectF::new(rect.x * m.M11 + m.M31, rect.y * m.M22 + m.M32, rect.w * m.M11, rect.h * m.M22)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::d2d_renderer) fn log_text(
        &self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
    ) {
        if !self.text_log.is_writing() || text.trim().is_empty() {
            return;
        }
        let rect = self.on_window(letters(text, rect, size, align, vcenter, wrap));
        if self.text_log.is_clipped_away(rect) {
            return;
        }
        let mut frame = self.text_log.frame.borrow_mut();
        let layer = frame.layer_starts.len();
        frame.texts.push(DrawnText {
            text: text.trim().to_string(),
            rect,
            size,
            weight,
            layer,
        });
    }

    pub(in crate::d2d_renderer) fn log_bars(&self, rect: RectF) {
        if self.text_log.is_writing() {
            let rect = self.on_window(rect);
            self.text_log.frame.borrow_mut().bars.push(rect);
        }
    }

    pub(in crate::d2d_renderer) fn log_clip(&self, clip: Option<RectF>) {
        if !self.text_log.is_writing() {
            return;
        }
        let clip = clip.map(|r| self.on_window(r));
        let mut clips = self.text_log.clips.borrow_mut();
        match clip {
            Some(r) => clips.push(r),
            None => {
                clips.pop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_keep_to_their_side_of_the_box() {
        let row = RectF::new(100.0, 0.0, 400.0, 40.0);
        let left = letters("Song", row, 10.0, TextAlign::Left, true, false);
        assert!(left.x == 100.0 && left.w < 30.0 && (left.center_y() - 20.0).abs() < 0.01);
        let right = letters("3:42", row, 10.0, TextAlign::Right, true, false);
        assert!((right.right() - 500.0).abs() < 0.01 && right.w < 30.0);
        let long = letters(&"长".repeat(200), row, 10.0, TextAlign::Left, false, true);
        assert_eq!((long.w, long.h), (400.0, 40.0), "wrapped text fills its box");
    }

    #[test]
    fn a_frame_is_written_down_only_when_asked_for() {
        let log = TextLog::default();
        log.begin_frame();
        assert!(!log.is_writing() && log.take().is_none());
        log.arm();
        assert_eq!(log.take(), None, "the window kept its picture");
        log.arm();
        log.begin_frame();
        log.next_layer(3);
        log.next_layer(3);
        log.pause();
        let frame = log.take().expect("a frame was drawn");
        assert_eq!([2, 3, 9].map(|i| frame.layer_of(i)), [0, 2, 2]);
        assert!(!log.is_writing());
    }
}
