#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pt {
    pub x: i32,
    pub y: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_uses_edge_distances_on_a_negative_origin_monitor() {
        let area = Area::from_edges(Pt::new(-181, 24), Pt::new(-200, 16));
        assert_eq!(area, Area::new(-200, 16, 19, 8));
        assert_eq!(area.handles()[4].0, Pt::new(-181, 24));
        assert_eq!(
            area.resize(Pt::new(-150, 40), -1, -1),
            Area::new(-184, 21, 3, 3)
        );
        assert_eq!(
            area.resize(Pt::new(-240, 10), 1, 1),
            Area::new(-200, 16, 3, 3)
        );
    }
}
impl Pt {
    pub fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
    pub fn relative(self, r: Area) -> Self {
        Self::new(self.x - r.x, self.y - r.y)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Area {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn between(a: Pt, b: Pt) -> Self {
        Self::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs() + 1,
            (a.y - b.y).abs() + 1,
        )
    }
    pub fn from_edges(a: Pt, b: Pt) -> Self {
        Self::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }
    pub fn right(self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(self) -> i32 {
        self.y + self.h
    }
    pub fn has(self, p: Pt) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.right() && p.y < self.bottom()
    }
    pub fn intersect(self, b: Self) -> Option<Self> {
        let x = self.x.max(b.x);
        let y = self.y.max(b.y);
        let w = self.right().min(b.right()) - x;
        let h = self.bottom().min(b.bottom()) - y;
        (w > 0 && h > 0).then(|| Self::new(x, y, w, h))
    }
    pub fn union(self, b: Self) -> Self {
        let x = self.x.min(b.x);
        let y = self.y.min(b.y);
        Self::new(
            x,
            y,
            self.right().max(b.right()) - x,
            self.bottom().max(b.bottom()) - y,
        )
    }
    pub fn clamp(self, p: Pt) -> Pt {
        Pt::new(
            p.x.clamp(self.x, self.right() - 1),
            p.y.clamp(self.y, self.bottom() - 1),
        )
    }
    pub fn moved(self, dx: i32, dy: i32, b: Self) -> Self {
        Self::new(
            (self.x + dx).clamp(b.x, b.right() - self.w),
            (self.y + dy).clamp(b.y, b.bottom() - self.h),
            self.w,
            self.h,
        )
    }
    pub fn handles(self) -> [(Pt, i32, i32); 8] {
        let l = self.x;
        let r = self.right();
        let t = self.y;
        let b = self.bottom();
        let x = (l + r) / 2;
        let y = (t + b) / 2;
        [
            (Pt::new(l, t), -1, -1),
            (Pt::new(x, t), 0, -1),
            (Pt::new(r, t), 1, -1),
            (Pt::new(r, y), 1, 0),
            (Pt::new(r, b), 1, 1),
            (Pt::new(x, b), 0, 1),
            (Pt::new(l, b), -1, 1),
            (Pt::new(l, y), -1, 0),
        ]
    }
    pub fn resize(self, p: Pt, hx: i32, hy: i32) -> Self {
        let mut a = Pt::new(self.x, self.y);
        let mut b = Pt::new(self.right(), self.bottom());
        match hx {
            -1 => a.x = p.x.min(b.x - 3),
            1 => b.x = p.x.max(a.x + 3),
            _ => {}
        };
        match hy {
            -1 => a.y = p.y.min(b.y - 3),
            1 => b.y = p.y.max(a.y + 3),
            _ => {}
        };
        Self::from_edges(a, b)
    }
}
