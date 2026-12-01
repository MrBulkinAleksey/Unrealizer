//! Polygon-with-holes triangulation (a compact port of mapbox/earcut, ISC
//! licence), used to cap plane cuts and to fill holes.

#[derive(Clone, Copy)]
struct Node {
    i: usize,
    x: f64,
    y: f64,
    prev: usize,
    next: usize,
    steiner: bool,
}

struct List {
    nodes: Vec<Node>,
}

const NONE: usize = usize::MAX;

impl List {
    fn insert(&mut self, i: usize, x: f64, y: f64, last: usize) -> usize {
        let id = self.nodes.len();
        let mut n = Node {
            i,
            x,
            y,
            prev: id,
            next: id,
            steiner: false,
        };
        if last != NONE {
            n.next = self.nodes[last].next;
            n.prev = last;
            let ln = self.nodes[last].next;
            self.nodes[ln].prev = id;
            self.nodes[last].next = id;
        }
        self.nodes.push(n);
        id
    }

    fn remove(&mut self, p: usize) {
        let (prev, next) = (self.nodes[p].prev, self.nodes[p].next);
        self.nodes[next].prev = prev;
        self.nodes[prev].next = next;
    }

    fn n(&self, p: usize) -> &Node {
        &self.nodes[p]
    }
}

/// Triangulate `coords` (x, y pairs). `holes` holds the start vertex index of
/// each hole ring. Returns triangles as vertex indices.
pub fn earcut(coords: &[f64], holes: &[usize]) -> Vec<[usize; 3]> {
    let n = coords.len() / 2;
    let mut tris = Vec::new();
    if n < 3 {
        return tris;
    }
    let mut list = List {
        nodes: Vec::with_capacity(n * 3 / 2),
    };
    let outer_end = holes.first().copied().unwrap_or(n);
    let Some(mut outer) = linked_list(&mut list, coords, 0, outer_end, true) else {
        return tris;
    };
    if list.n(outer).next == list.n(outer).prev {
        return tris;
    }
    if !holes.is_empty() {
        outer = eliminate_holes(&mut list, coords, holes, outer, n);
    }
    earcut_linked(&mut list, Some(outer), &mut tris, 0);
    tris
}

fn signed_area(coords: &[f64], start: usize, end: usize) -> f64 {
    let mut sum = 0.0;
    let mut j = end - 1;
    for i in start..end {
        sum += (coords[j * 2] - coords[i * 2]) * (coords[i * 2 + 1] + coords[j * 2 + 1]);
        j = i;
    }
    sum
}

fn linked_list(
    list: &mut List,
    coords: &[f64],
    start: usize,
    end: usize,
    clockwise: bool,
) -> Option<usize> {
    let mut last = NONE;
    if clockwise == (signed_area(coords, start, end) > 0.0) {
        for i in start..end {
            last = list.insert(i, coords[i * 2], coords[i * 2 + 1], last);
        }
    } else {
        for i in (start..end).rev() {
            last = list.insert(i, coords[i * 2], coords[i * 2 + 1], last);
        }
    }
    if last != NONE && equals(list.n(last), list.n(list.n(last).next)) {
        let next = list.n(last).next;
        list.remove(last);
        last = next;
    }
    (last != NONE).then_some(last)
}

fn equals(a: &Node, b: &Node) -> bool {
    a.x == b.x && a.y == b.y
}

fn area(p: &Node, q: &Node, r: &Node) -> f64 {
    (q.y - p.y) * (r.x - q.x) - (q.x - p.x) * (r.y - q.y)
}

fn filter_points(list: &mut List, start: usize, end: Option<usize>) -> usize {
    let mut end = end.unwrap_or(start);
    let mut p = start;
    loop {
        let mut again = false;
        let pn = *list.n(p);
        if !pn.steiner
            && (equals(&pn, list.n(pn.next)) || area(list.n(pn.prev), &pn, list.n(pn.next)) == 0.0)
        {
            list.remove(p);
            p = pn.prev;
            end = pn.prev;
            if p == list.n(p).next {
                break;
            }
            again = true;
        } else {
            p = pn.next;
        }
        if !again && p == end {
            break;
        }
    }
    end
}

fn earcut_linked(list: &mut List, ear: Option<usize>, tris: &mut Vec<[usize; 3]>, pass: u8) {
    let Some(mut ear) = ear else { return };
    let mut stop = ear;
    let mut guard = 0usize;
    while list.n(ear).prev != list.n(ear).next {
        guard += 1;
        if guard > 10_000_000 {
            return;
        }
        let prev = list.n(ear).prev;
        let next = list.n(ear).next;
        if is_ear(list, ear) {
            tris.push([list.n(prev).i, list.n(ear).i, list.n(next).i]);
            list.remove(ear);
            ear = list.n(next).next;
            stop = list.n(next).next;
            continue;
        }
        ear = next;
        if ear == stop {
            match pass {
                0 => {
                    let f = filter_points(list, ear, None);
                    earcut_linked(list, Some(f), tris, 1);
                }
                1 => {
                    let f = filter_points(list, ear, None);
                    let c = cure_local_intersections(list, f, tris);
                    earcut_linked(list, Some(c), tris, 2);
                }
                _ => split_earcut(list, ear, tris),
            }
            return;
        }
    }
}

fn is_ear(list: &List, ear: usize) -> bool {
    let b = list.n(ear);
    let a = list.n(b.prev);
    let c = list.n(b.next);
    if area(a, b, c) >= 0.0 {
        return false;
    }
    let mut p = c.next;
    while p != b.prev {
        let pn = list.n(p);
        if !(a.x == pn.x && a.y == pn.y)
            && point_in_triangle(a.x, a.y, b.x, b.y, c.x, c.y, pn.x, pn.y)
            && area(list.n(pn.prev), pn, list.n(pn.next)) >= 0.0
        {
            return false;
        }
        p = pn.next;
    }
    true
}

fn cure_local_intersections(list: &mut List, start: usize, tris: &mut Vec<[usize; 3]>) -> usize {
    let mut start = start;
    let mut p = start;
    loop {
        let a = list.n(p).prev;
        let b = list.n(list.n(p).next).next;
        let pn = list.n(p).next;
        if !equals(list.n(a), list.n(b))
            && intersects(list.n(a), list.n(p), list.n(pn), list.n(b))
            && locally_inside(list, a, b)
            && locally_inside(list, b, a)
        {
            tris.push([list.n(a).i, list.n(p).i, list.n(b).i]);
            list.remove(p);
            list.remove(pn);
            p = b;
            start = b;
        }
        p = list.n(p).next;
        if p == start {
            break;
        }
    }
    filter_points(list, p, None)
}

fn split_earcut(list: &mut List, start: usize, tris: &mut Vec<[usize; 3]>) {
    let mut a = start;
    loop {
        let mut b = list.n(list.n(a).next).next;
        while b != list.n(a).prev {
            if list.n(a).i != list.n(b).i && is_valid_diagonal(list, a, b) {
                let mut c = split_polygon(list, a, b);
                let an = list.n(a).next;
                a = filter_points(list, a, Some(an));
                let cn = list.n(c).next;
                c = filter_points(list, c, Some(cn));
                earcut_linked(list, Some(a), tris, 0);
                earcut_linked(list, Some(c), tris, 0);
                return;
            }
            b = list.n(b).next;
        }
        a = list.n(a).next;
        if a == start {
            break;
        }
    }
}

fn eliminate_holes(
    list: &mut List,
    coords: &[f64],
    holes: &[usize],
    mut outer: usize,
    n: usize,
) -> usize {
    let mut queue = Vec::new();
    for (k, &start) in holes.iter().enumerate() {
        let end = holes.get(k + 1).copied().unwrap_or(n);
        if let Some(l) = linked_list(list, coords, start, end, false) {
            if l == list.n(l).next {
                list.nodes[l].steiner = true;
            }
            queue.push(get_leftmost(list, l));
        }
    }
    queue.sort_by(|&a, &b| {
        let (na, nb) = (list.n(a), list.n(b));
        na.x.partial_cmp(&nb.x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(na.y.partial_cmp(&nb.y).unwrap_or(std::cmp::Ordering::Equal))
    });
    for h in queue {
        outer = eliminate_hole(list, h, outer);
    }
    outer
}

fn eliminate_hole(list: &mut List, hole: usize, outer: usize) -> usize {
    let Some(bridge) = find_hole_bridge(list, hole, outer) else {
        return outer;
    };
    let bridge_reverse = split_polygon(list, bridge, hole);
    let brn = list.n(bridge_reverse).next;
    filter_points(list, bridge_reverse, Some(brn));
    let bn = list.n(bridge).next;
    filter_points(list, bridge, Some(bn))
}

fn find_hole_bridge(list: &List, hole: usize, outer: usize) -> Option<usize> {
    let mut p = outer;
    let h = *list.n(hole);
    let (hx, hy) = (h.x, h.y);
    let mut qx = f64::NEG_INFINITY;
    let mut m = NONE;
    loop {
        let pn = list.n(p);
        let nx = list.n(pn.next);
        if hy <= pn.y && hy >= nx.y && nx.y != pn.y {
            let x = pn.x + (hy - pn.y) * (nx.x - pn.x) / (nx.y - pn.y);
            if x <= hx && x > qx {
                qx = x;
                m = if pn.x < nx.x { p } else { pn.next };
                if x == hx {
                    return Some(m);
                }
            }
        }
        p = pn.next;
        if p == outer {
            break;
        }
    }
    if m == NONE {
        return None;
    }
    let stop = m;
    let mn = *list.n(m);
    let (mx, my) = (mn.x, mn.y);
    let mut tan_min = f64::INFINITY;
    p = m;
    loop {
        let pn = *list.n(p);
        if hx >= pn.x
            && pn.x >= mx
            && hx != pn.x
            && point_in_triangle(
                if hy < my { hx } else { qx },
                hy,
                mx,
                my,
                if hy < my { qx } else { hx },
                hy,
                pn.x,
                pn.y,
            )
        {
            let tan = (hy - pn.y).abs() / (hx - pn.x);
            if locally_inside(list, p, hole)
                && (tan < tan_min
                    || (tan == tan_min
                        && (pn.x > list.n(m).x
                            || (pn.x == list.n(m).x && sector_contains_sector(list, m, p)))))
            {
                m = p;
                tan_min = tan;
            }
        }
        p = pn.next;
        if p == stop {
            break;
        }
    }
    Some(m)
}

fn sector_contains_sector(list: &List, m: usize, p: usize) -> bool {
    let mn = list.n(m);
    area(list.n(mn.prev), mn, list.n(p)) < 0.0 && area(list.n(p), mn, list.n(mn.next)) < 0.0
}

fn get_leftmost(list: &List, start: usize) -> usize {
    let mut p = start;
    let mut left = start;
    loop {
        let (pn, ln) = (list.n(p), list.n(left));
        if pn.x < ln.x || (pn.x == ln.x && pn.y < ln.y) {
            left = p;
        }
        p = pn.next;
        if p == start {
            break;
        }
    }
    left
}

#[allow(clippy::too_many_arguments)]
fn point_in_triangle(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    cx: f64,
    cy: f64,
    px: f64,
    py: f64,
) -> bool {
    (cx - px) * (ay - py) >= (ax - px) * (cy - py)
        && (ax - px) * (by - py) >= (bx - px) * (ay - py)
        && (bx - px) * (cy - py) >= (cx - px) * (by - py)
}

fn is_valid_diagonal(list: &List, a: usize, b: usize) -> bool {
    let (an, bn) = (list.n(a), list.n(b));
    an.next != b
        && an.prev != b
        && !intersects_polygon(list, a, b)
        && ((locally_inside(list, a, b)
            && locally_inside(list, b, a)
            && middle_inside(list, a, b)
            && (area(list.n(an.prev), an, list.n(bn.prev)) != 0.0
                || area(an, list.n(bn.prev), bn) != 0.0))
            || (equals(an, bn)
                && area(list.n(an.prev), an, list.n(an.next)) > 0.0
                && area(list.n(bn.prev), bn, list.n(bn.next)) > 0.0))
}

fn sign(v: f64) -> i32 {
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}

fn on_segment(p: &Node, q: &Node, r: &Node) -> bool {
    q.x <= p.x.max(r.x) && q.x >= p.x.min(r.x) && q.y <= p.y.max(r.y) && q.y >= p.y.min(r.y)
}

fn intersects(p1: &Node, q1: &Node, p2: &Node, q2: &Node) -> bool {
    let o1 = sign(area(p1, q1, p2));
    let o2 = sign(area(p1, q1, q2));
    let o3 = sign(area(p2, q2, p1));
    let o4 = sign(area(p2, q2, q1));
    if o1 != o2 && o3 != o4 {
        return true;
    }
    (o1 == 0 && on_segment(p1, p2, q1))
        || (o2 == 0 && on_segment(p1, q2, q1))
        || (o3 == 0 && on_segment(p2, p1, q2))
        || (o4 == 0 && on_segment(p2, q1, q2))
}

fn intersects_polygon(list: &List, a: usize, b: usize) -> bool {
    let (an, bn) = (list.n(a), list.n(b));
    let mut p = a;
    loop {
        let pn = list.n(p);
        let nx = list.n(pn.next);
        if pn.i != an.i
            && nx.i != an.i
            && pn.i != bn.i
            && nx.i != bn.i
            && intersects(pn, nx, an, bn)
        {
            return true;
        }
        p = pn.next;
        if p == a {
            break;
        }
    }
    false
}

fn locally_inside(list: &List, a: usize, b: usize) -> bool {
    let an = list.n(a);
    let bn = list.n(b);
    let (prev, next) = (list.n(an.prev), list.n(an.next));
    if area(prev, an, next) < 0.0 {
        area(an, bn, next) >= 0.0 && area(an, prev, bn) >= 0.0
    } else {
        area(an, bn, prev) < 0.0 || area(an, next, bn) < 0.0
    }
}

fn middle_inside(list: &List, a: usize, b: usize) -> bool {
    let (an, bn) = (list.n(a), list.n(b));
    let mut p = a;
    let mut inside = false;
    let px = (an.x + bn.x) / 2.0;
    let py = (an.y + bn.y) / 2.0;
    loop {
        let pn = list.n(p);
        let nx = list.n(pn.next);
        if ((pn.y > py) != (nx.y > py))
            && nx.y != pn.y
            && (px < (nx.x - pn.x) * (py - pn.y) / (nx.y - pn.y) + pn.x)
        {
            inside = !inside;
        }
        p = pn.next;
        if p == a {
            break;
        }
    }
    inside
}

fn split_polygon(list: &mut List, a: usize, b: usize) -> usize {
    let an = *list.n(a);
    let bn = *list.n(b);
    let a2 = list.nodes.len();
    list.nodes.push(Node {
        prev: NONE,
        next: NONE,
        steiner: false,
        ..an
    });
    let b2 = list.nodes.len();
    list.nodes.push(Node {
        prev: NONE,
        next: NONE,
        steiner: false,
        ..bn
    });
    let an_next = an.next;
    let bn_prev = bn.prev;

    list.nodes[a].next = b;
    list.nodes[b].prev = a;

    list.nodes[a2].next = an_next;
    list.nodes[an_next].prev = a2;

    list.nodes[b2].next = a2;
    list.nodes[a2].prev = b2;

    list.nodes[bn_prev].next = b2;
    list.nodes[b2].prev = bn_prev;
    b2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_is_two_triangles() {
        let t = earcut(&[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0], &[]);
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn square_with_hole() {
        let coords = [
            0.0, 0.0, 10.0, 0.0, 10.0, 10.0, 0.0, 10.0, // outer
            3.0, 3.0, 3.0, 7.0, 7.0, 7.0, 7.0, 3.0, // hole
        ];
        let t = earcut(&coords, &[4]);
        assert_eq!(t.len(), 8);
        // Total area = 100 - 16.
        let a: f64 = t
            .iter()
            .map(|t| {
                let p = |i: usize| (coords[i * 2], coords[i * 2 + 1]);
                let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
                ((b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1)).abs() / 2.0
            })
            .sum();
        assert!((a - 84.0).abs() < 1e-9);
    }

    #[test]
    fn concave_l_shape() {
        let coords = [0.0, 0.0, 2.0, 0.0, 2.0, 1.0, 1.0, 1.0, 1.0, 2.0, 0.0, 2.0];
        assert_eq!(earcut(&coords, &[]).len(), 4);
    }
}
