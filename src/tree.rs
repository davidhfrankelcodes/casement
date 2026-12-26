//! The layout of panes within a tab: a binary tree of splits.

use eframe::egui::{Pos2, Rect, pos2};

pub type PaneId = u64;
pub const GAP: f32 = 2.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Leaf(PaneId),
    Split {
        /// Side by side rather than stacked.
        vertical: bool,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub fn parse(s: &str) -> Option<Dir> {
        Some(match s {
            "left" => Dir::Left,
            "right" => Dir::Right,
            "up" => Dir::Up,
            "down" => Dir::Down,
            _ => return None,
        })
    }
    fn vertical(self) -> bool {
        matches!(self, Dir::Left | Dir::Right)
    }
    fn forward(self) -> bool {
        matches!(self, Dir::Right | Dir::Down)
    }
}

fn halves(r: Rect, vertical: bool, ratio: f32) -> (Rect, Rect) {
    if vertical {
        let x = (r.min.x + r.width() * ratio).round();
        (Rect::from_min_max(r.min, pos2(x - GAP / 2.0, r.max.y)), Rect::from_min_max(pos2(x + GAP / 2.0, r.min.y), r.max))
    } else {
        let y = (r.min.y + r.height() * ratio).round();
        (Rect::from_min_max(r.min, pos2(r.max.x, y - GAP / 2.0)), Rect::from_min_max(pos2(r.min.x, y + GAP / 2.0), r.max))
    }
}

impl Node {
    pub fn leaves(&self) -> Vec<PaneId> {
        match self {
            Node::Leaf(i) => vec![*i],
            Node::Split { a, b, .. } => a.leaves().into_iter().chain(b.leaves()).collect(),
        }
    }

    pub fn rects(&self, r: Rect) -> Vec<(PaneId, Rect)> {
        match self {
            Node::Leaf(i) => vec![(*i, r)],
            Node::Split { vertical, ratio, a, b } => {
                let (ra, rb) = halves(r, *vertical, *ratio);
                a.rects(ra).into_iter().chain(b.rects(rb)).collect()
            }
        }
    }

    /// Every divider: its path from the root, orientation, and the area it splits.
    pub fn dividers(&self, r: Rect, path: Vec<bool>, out: &mut Vec<(Vec<bool>, bool, Rect, f32)>) {
        if let Node::Split { vertical, ratio, a, b } = self {
            out.push((path.clone(), *vertical, r, *ratio));
            let (ra, rb) = halves(r, *vertical, *ratio);
            a.dividers(ra, [path.clone(), vec![false]].concat(), out);
            b.dividers(rb, [path, vec![true]].concat(), out);
        }
    }

    pub fn at_path(&mut self, path: &[bool]) -> &mut Node {
        match (self, path) {
            (Node::Split { a, .. }, [false, rest @ ..]) => a.at_path(rest),
            (Node::Split { b, .. }, [true, rest @ ..]) => b.at_path(rest),
            (n, _) => n,
        }
    }

    pub fn find(&mut self, id: PaneId) -> Option<&mut Node> {
        match self {
            Node::Leaf(i) if *i == id => Some(self),
            Node::Leaf(_) => None,
            Node::Split { a, b, .. } => a.find(id).or_else(|| b.find(id)),
        }
    }

    /// Split `target`, giving `new` (a pane or a whole subtree) `size` of its space.
    pub fn split(&mut self, target: PaneId, new: Node, dir: Dir, size: f32) {
        if let Some(n) = self.find(target) {
            let old = Box::new(std::mem::replace(n, Node::Leaf(0)));
            let size = size.clamp(0.05, 0.95);
            let (a, b, ratio) = if dir.forward() { (old, Box::new(new), 1.0 - size) } else { (Box::new(new), old, size) };
            *n = Node::Split { vertical: dir.vertical(), ratio, a, b };
        }
    }

    /// Remove a leaf; its sibling takes the space. `None` when nothing is left.
    pub fn without(self, id: PaneId) -> Option<Node> {
        match self {
            Node::Leaf(i) => (i != id).then_some(Node::Leaf(i)),
            Node::Split { vertical, ratio, a, b } => match (a.without(id), b.without(id)) {
                (Some(a), Some(b)) => Some(Node::Split { vertical, ratio, a: a.into(), b: b.into() }),
                (a, b) => a.or(b),
            },
        }
    }

    pub fn swap(&mut self, x: PaneId, y: PaneId) {
        match self {
            Node::Leaf(i) if *i == x => *i = y,
            Node::Leaf(i) if *i == y => *i = x,
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => {
                a.swap(x, y);
                b.swap(x, y);
            }
        }
    }

    /// Move the nearest divider that can go in `dir`.
    pub fn resize(&mut self, id: PaneId, dir: Dir, amount: f32) -> bool {
        let Node::Split { vertical, ratio, a, b } = self else { return false };
        if a.resize(id, dir, amount) || b.resize(id, dir, amount) {
            return true;
        }
        if *vertical == dir.vertical() && (a.find(id).is_some() || b.find(id).is_some()) {
            *ratio = (*ratio + if dir.forward() { amount } else { -amount }).clamp(0.05, 0.95);
            return true;
        }
        false
    }

    /// Flip the split directly containing `id`.
    pub fn toggle_orientation(&mut self, id: PaneId) -> bool {
        let Node::Split { vertical, a, b, .. } = self else { return false };
        if **a == Node::Leaf(id) || **b == Node::Leaf(id) {
            *vertical = !*vertical;
            return true;
        }
        a.toggle_orientation(id) || b.toggle_orientation(id)
    }

    /// The pane next to `id` in a direction: touching, and sharing the most edge.
    pub fn neighbor(&self, id: PaneId, dir: Dir) -> Option<PaneId> {
        let rects = self.rects(Rect::from_min_max(Pos2::ZERO, pos2(10_000.0, 10_000.0)));
        let me = rects.iter().find(|(i, _)| *i == id)?.1;
        rects
            .iter()
            .filter(|(i, _)| *i != id)
            .filter_map(|(i, r)| {
                let (gap, overlap) = match dir {
                    Dir::Left => (me.min.x - r.max.x, me.y_range().intersection(r.y_range()).span()),
                    Dir::Right => (r.min.x - me.max.x, me.y_range().intersection(r.y_range()).span()),
                    Dir::Up => (me.min.y - r.max.y, me.x_range().intersection(r.x_range()).span()),
                    Dir::Down => (r.min.y - me.max.y, me.x_range().intersection(r.x_range()).span()),
                };
                (gap.abs() < GAP * 2.0 && overlap > 0.0).then_some((*i, overlap))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 | 2
    ///   | 3 4
    fn sample() -> Node {
        let mut n = Node::Leaf(1);
        n.split(1, Node::Leaf(2), Dir::Right, 0.5);
        n.split(2, Node::Leaf(3), Dir::Down, 0.5);
        n.split(3, Node::Leaf(4), Dir::Right, 0.5);
        n
    }

    #[test]
    fn neighbors() {
        let n = sample();
        assert_eq!(n.leaves(), [1, 2, 3, 4]);
        assert_eq!(n.neighbor(4, Dir::Left), Some(3));
        assert_eq!(n.neighbor(4, Dir::Up), Some(2));
        assert_eq!(n.neighbor(3, Dir::Left), Some(1));
        assert_eq!(n.neighbor(1, Dir::Left), None);
        assert_eq!(n.neighbor(4, Dir::Right), None);
    }

    #[test]
    fn edits() {
        let mut n = sample();
        assert!(n.resize(4, Dir::Left, 0.1));
        let Node::Split { ratio, .. } = n.at_path(&[true, true]) else { panic!() };
        assert!((*ratio - 0.4).abs() < 1e-6);
        assert!(n.resize(2, Dir::Right, 0.1));
        assert!(matches!(n, Node::Split { ratio, .. } if (ratio - 0.6).abs() < 1e-6));
        assert!(!Node::Leaf(1).resize(1, Dir::Up, 0.1));
        n.swap(1, 4);
        assert_eq!(n.leaves(), [4, 2, 3, 1]);
        let n = n.without(2).unwrap().without(4).unwrap();
        assert_eq!(n.leaves(), [3, 1]);
        assert_eq!(n.without(3).unwrap().without(1), None);
        let mut left = Node::Leaf(1);
        left.split(1, Node::Leaf(2), Dir::Left, 0.3);
        assert_eq!(left.leaves(), [2, 1]);
        assert!(left.toggle_orientation(1));
        assert_eq!(left.neighbor(1, Dir::Up), Some(2));
    }

    #[test]
    fn rects_tile_the_area() {
        let r = Rect::from_min_max(Pos2::ZERO, pos2(800.0, 600.0));
        let v = sample().rects(r);
        assert_eq!(v.len(), 4);
        for (i, (_, a)) in v.iter().enumerate() {
            assert!(r.contains_rect(*a));
            for (_, b) in &v[i + 1..] {
                assert!(!a.intersects(*b));
            }
        }
    }

    #[test]
    fn every_pane_can_be_reached_and_closed() {
        let mut seed = 3u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let dirs = [Dir::Left, Dir::Right, Dir::Up, Dir::Down];
        for _ in 0..300 {
            let mut n = Node::Leaf(1);
            for id in 2..2 + next(9) as u64 {
                let at = n.leaves()[next(id as usize - 1)];
                n.split(at, Node::Leaf(id), dirs[next(4)], [0.2, 0.5, 0.7][next(3)]);
            }
            let all = n.leaves();
            let mut seen = vec![1];
            let mut i = 0;
            while i < seen.len() {
                for d in dirs {
                    if let Some(o) = n.neighbor(seen[i], d) {
                        assert_ne!(o, seen[i]);
                        if !seen.contains(&o) {
                            seen.push(o);
                        }
                    }
                }
                i += 1;
            }
            assert_eq!(seen.len(), all.len(), "{n:?}");
            for (_, r) in n.rects(Rect::from_min_max(Pos2::ZERO, pos2(1200.0, 800.0))) {
                assert!(r.is_positive(), "{n:?}");
            }
            let mut left = Some(n);
            for id in all {
                left = left.unwrap().without(id);
            }
            assert!(left.is_none());
        }
    }
}
