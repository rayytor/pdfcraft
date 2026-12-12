//! Rows that flow around pictures (Dokuman's Wrap Text Around): a paragraph's rows keep their
//! baselines, but each takes only the room the pictures leave it on its line. A line a picture
//! reaches into is shortened to the side of the picture that has room, or split in two when the
//! picture stands in the middle and both sides have room for a few words; a line with no such
//! room is left empty and the text goes on on the next. Lines no picture reaches are the column's
//! full width. The rows are filled in reading order: on a split line, its left part, then its
//! right part.

use std::collections::HashSet;

/// The space kept between a picture and the text beside it, above or below it, as a share of
/// the text's size.
pub(crate) const MARGIN_SHARE: f64 = 0.5;
/// ... but at least this many points.
pub(crate) const MIN_MARGIN: f64 = 2.0;
/// A part of a line beside a picture takes text only when it is at least this many ems wide:
/// room for a few words.
const MIN_SIDE_EMS: f64 = 6.0;
/// At most this many lines are laid out around pictures.
const MAX_LINES: usize = 10_000;
/// At most this many empty lines are taken to lie between two rows of a paragraph.
pub(crate) const MAX_GAP_LINES: usize = 200;

/// The margin kept around a picture by text of `size` (points).
pub(crate) fn margin(size: f64) -> f64 {
    (size.abs() * MARGIN_SHARE).max(MIN_MARGIN)
}

/// One row's room: on line `line` (0 is the paragraph's first), from `left` to `right` (user
/// space). `free`: no picture reaches into the line, so the row has the column's whole width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slot {
    pub(crate) line: usize,
    pub(crate) left: f64,
    pub(crate) right: f64,
    pub(crate) free: bool,
}

/// Where a paragraph's rows go around `obstacles`.
pub(crate) struct Flow {
    /// The pictures' boxes, each grown by the margin.
    obstacles: Vec<[f64; 4]>,
    /// The column: the paragraph's left edge and the edge its rows end at.
    left: f64,
    right: f64,
    min_side: f64,
    /// How far the rows' letters reach above and below their baseline.
    ascent: f64,
    descent: f64,
    /// The baselines of the lines the paragraph had, from the top; below them, a line every `step`.
    baselines: Vec<f64>,
    step: f64,
    /// Parts of lines a word didn't fit in: (line, left edge to a hundredth of a point).
    blocked: HashSet<(usize, i64)>,
    slots: Vec<Slot>,
    /// The first line not looked at: from it on every line is free.
    end: usize,
    /// No row is where it would be anyway: all of them are laid out anew.
    anew: bool,
}

/// What [`Flow::new`] is laid out from.
pub(crate) struct FlowShape {
    pub(crate) left: f64,
    pub(crate) right: f64,
    /// The text's size (points), which sets the margin and the least room beside a picture.
    pub(crate) size: f64,
    pub(crate) ascent: f64,
    pub(crate) descent: f64,
    pub(crate) baselines: Vec<f64>,
    pub(crate) step: f64,
}

impl Flow {
    /// `around`: the pictures' boxes (user space).
    pub(crate) fn new(shape: FlowShape, around: &[[f64; 4]]) -> Self {
        let m = margin(shape.size);
        let obstacles = around
            .iter()
            .filter(|r| r.iter().all(|v| v.is_finite()) && r[2] > r[0] && r[3] > r[1])
            .map(|r| [r[0] - m, r[1] - m, r[2] + m, r[3] + m])
            .collect();
        let mut flow = Self {
            obstacles,
            left: shape.left,
            right: shape.right.max(shape.left),
            min_side: shape.size.abs() * MIN_SIDE_EMS,
            ascent: shape.ascent.max(0.0),
            descent: shape.descent.max(0.0),
            baselines: if shape.baselines.is_empty() { vec![0.0] } else { shape.baselines },
            step: shape.step.abs().max(0.1),
            blocked: HashSet::new(),
            slots: Vec::new(),
            end: 0,
            anew: false,
        };
        flow.build();
        flow
    }

    /// A column without pictures in which every row is laid out anew, one under the other.
    pub(crate) fn anew(shape: FlowShape) -> Self {
        Self { anew: true, ..Self::new(shape, &[]) }
    }

    /// The baseline of line `line`.
    pub(crate) fn baseline(&self, line: usize) -> f64 {
        let last = self.baselines.len() - 1;
        match self.baselines.get(line) {
            Some(b) => *b,
            None => self.baselines[last] - (line - last) as f64 * self.step,
        }
    }

    /// The room of row `row` (0 is the paragraph's first).
    pub(crate) fn slot(&self, row: usize) -> Slot {
        match self.slots.get(row) {
            Some(s) => *s,
            None => {
                let line = self.end + (row - self.slots.len());
                Slot { line, left: self.left, right: self.right, free: true }
            }
        }
    }

    /// How many rows from the top are where they would be without the pictures: on their own
    /// line, the column's whole width.
    pub(crate) fn leading_free(&self) -> usize {
        if self.anew {
            return 0;
        }
        self.slots.iter().enumerate().take_while(|(i, s)| s.free && s.line == *i).count()
    }

    /// Row `row` had no room for a word: its part of its line takes no text, and the rows are
    /// laid out again.
    pub(crate) fn block(&mut self, row: usize) {
        let s = self.slot(row);
        self.blocked.insert((s.line, (s.left * 100.0).round() as i64));
        self.build();
    }

    fn build(&mut self) {
        self.slots.clear();
        // Below the lowest picture every line is free.
        let lowest = self.obstacles.iter().map(|o| o[1]).fold(f64::INFINITY, f64::min);
        self.end = MAX_LINES;
        for line in 0..MAX_LINES {
            let b = self.baseline(line);
            let (top, bottom) = (b + self.ascent, b - self.descent);
            if top <= lowest && line >= self.baselines.len() {
                self.end = line;
                break;
            }
            let reaching: Vec<&[f64; 4]> =
                self.obstacles.iter().filter(|o| o[1] < top && o[3] > bottom && o[0] < self.right && o[2] > self.left).collect();
            if reaching.is_empty() {
                self.slots.push(Slot { line, left: self.left, right: self.right, free: true });
                continue;
            }
            let mut parts = vec![[self.left, self.right]];
            for o in reaching {
                parts =
                    parts
                        .into_iter()
                        .flat_map(|[l, r]| {
                            if o[2] <= l || o[0] >= r { vec![[l, r]] } else { [[l, o[0]], [o[2], r]].into_iter().filter(|[a, b]| b > a).collect() }
                        })
                        .collect();
            }
            for [l, r] in parts {
                if r - l >= self.min_side && !self.blocked.contains(&(line, (l * 100.0).round() as i64)) {
                    self.slots.push(Slot { line, left: l, right: r, free: false });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(around: &[[f64; 4]]) -> Flow {
        // A column 100 to 400 of 10 pt text, five lines 12 pt apart from 700 down.
        let shape = FlowShape {
            left: 100.0,
            right: 400.0,
            size: 10.0,
            ascent: 8.0,
            descent: 2.0,
            baselines: (0..5).map(|i| 700.0 - 12.0 * f64::from(i)).collect(),
            step: 12.0,
        };
        Flow::new(shape, around)
    }

    #[test]
    fn a_column_without_pictures_is_free() {
        let f = flow(&[]);
        assert_eq!(f.leading_free(), 5);
        assert_eq!(f.slot(7), Slot { line: 7, left: 100.0, right: 400.0, free: true });
        assert!((f.baseline(7) - (700.0 - 84.0)).abs() < 1e-9);
    }

    #[test]
    fn a_picture_at_the_right_shortens_the_lines_it_reaches() {
        // Lines 1 and 2 (baselines 688 and 676) reach it.
        let f = flow(&[[300.0, 670.0, 420.0, 690.0]]);
        assert_eq!(f.leading_free(), 1);
        assert_eq!(f.slot(1), Slot { line: 1, left: 100.0, right: 295.0, free: false });
        assert_eq!(f.slot(2).right, 295.0);
        // Line 3's letters would reach within the margin of the picture's bottom edge.
        assert!(!f.slot(3).free);
        assert!(f.slot(4).free);
    }

    #[test]
    fn a_picture_in_the_middle_splits_a_line_with_room_on_both_sides() {
        let f = flow(&[[200.0, 690.0, 300.0, 692.0]]);
        assert_eq!(f.slot(1), Slot { line: 1, left: 100.0, right: 195.0, free: false });
        assert_eq!(f.slot(2), Slot { line: 1, left: 305.0, right: 400.0, free: false });
        assert_eq!(f.slot(3).line, 2);
        // Too narrow on the left: only the right side takes text.
        let f = flow(&[[130.0, 690.0, 300.0, 692.0]]);
        assert_eq!(f.slot(1), Slot { line: 1, left: 305.0, right: 400.0, free: false });
        assert_eq!(f.slot(2).line, 2);
    }

    #[test]
    fn a_line_without_room_beside_a_picture_is_skipped() {
        let f = flow(&[[90.0, 670.0, 410.0, 690.0]]);
        assert_eq!(f.slot(1).line, 4);
        assert!(f.slot(1).free);
    }

    #[test]
    fn below_a_picture_no_line_has_room_beside_the_lines_go_on_under_it() {
        // It reaches from above the paragraph to below its last line: rows go below it.
        let f = flow(&[[90.0, 600.0, 410.0, 720.0]]);
        assert_eq!(f.slot(0).line, 10);
        assert_eq!(f.slot(1).line, 11);
        assert!(f.slot(0).free);
    }

    #[test]
    fn a_blocked_part_takes_no_text() {
        let mut f = flow(&[[200.0, 690.0, 300.0, 692.0]]);
        f.block(1);
        assert_eq!(f.slot(1), Slot { line: 1, left: 305.0, right: 400.0, free: false });
    }
}
