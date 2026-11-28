//! squarified treemap 布局（Bruls, Huizing & van Wijk, 2000）。
//!
//! 嵌套布局：先在根矩形里给孩子做 squarify，再对每个目录子块递归。
//! 输出扁平的矩形列表（先父后子），前端按顺序绘制即可获得正确的遮挡关系。

use serde::Serialize;

use crate::state::{Kind, Node};

const PAD_TOP: f64 = 14.0; // 目录标题条高度
const PAD_SIDE: f64 = 2.0;
const MIN_INNER_W: f64 = 16.0;
const MIN_INNER_H: f64 = 18.0;
const MIN_INNER_AREA: f64 = 600.0;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RectNode {
    pub id: u32,
    pub name: String,
    pub size: u64,
    pub parent_size: u64,
    pub is_dir: bool,
    pub depth: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

struct R {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

pub fn layout(
    arena: &[Node],
    root: u32,
    width: f64,
    height: f64,
    max_depth: u32,
    max_rects: usize,
) -> Vec<RectNode> {
    let mut out = Vec::new();
    let parent_size = arena[root as usize].size;
    recurse(
        arena, root, 0.0, 0.0, width, height, 0, parent_size, max_depth, max_rects, &mut out,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn recurse(
    arena: &[Node],
    id: u32,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    depth: u32,
    parent_size: u64,
    max_depth: u32,
    max_rects: usize,
    out: &mut Vec<RectNode>,
) {
    let node = &arena[id as usize];
    out.push(RectNode {
        id,
        name: node.name.clone(),
        size: node.size,
        parent_size,
        is_dir: node.kind == Kind::Dir,
        depth,
        x,
        y,
        w,
        h,
    });
    if out.len() >= max_rects || depth >= max_depth || node.children.is_empty() {
        return;
    }
    let ix = x + PAD_SIDE;
    let iy = y + PAD_TOP;
    let iw = w - PAD_SIDE * 2.0;
    let ih = h - PAD_TOP - PAD_SIDE;
    if iw < MIN_INNER_W || ih < MIN_INNER_H || iw * ih < MIN_INNER_AREA {
        return;
    }
    let mut kids: Vec<(u32, u64)> = node.children.iter().map(|&c| (c, arena[c as usize].size)).collect();
    kids.sort_by(|a, b| b.1.cmp(&a.1));
    for (cid, r) in squarify(&kids, ix, iy, iw, ih) {
        recurse(arena, cid, r.x, r.y, r.w, r.h, depth + 1, node.size, max_depth, max_rects, out);
    }
}

/// 经典 squarified 算法：按大小降序，贪心地组「行」，使每行内矩形的
/// 最差长宽比最小。items 为 (节点 id, 大小)，大小会归一化到矩形面积。
fn squarify(items: &[(u32, u64)], x: f64, y: f64, w: f64, h: f64) -> Vec<(u32, R)> {
    if items.is_empty() || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let total: f64 = items.iter().map(|(_, s)| *s as f64).sum();
    let area = w * h;

    let mut areas: Vec<(u32, f64)> = items
        .iter()
        .map(|&(id, s)| {
            if total <= 0.0 {
                (id, area / items.len() as f64)
            } else if s == 0 {
                // 零大小条目给一个极小占位面积，避免行组装时出现除零
                (id, total * 1e-9)
            } else {
                (id, s as f64)
            }
        })
        .collect();
    let sum: f64 = areas.iter().map(|a| a.1).sum();
    for a in areas.iter_mut() {
        a.1 *= area / sum;
    }
    areas.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());

    let mut out: Vec<(u32, R)> = Vec::with_capacity(areas.len());
    let mut rx = x;
    let mut ry = y;
    let mut rw = w;
    let mut rh = h;
    let mut i = 0;
    while i < areas.len() {
        if rw <= 0.5 || rh <= 0.5 {
            break; // 剩余条目都小于半个像素，丢弃
        }
        let horiz = rw >= rh;
        let span = if horiz { rw } else { rh };

        let mut row: Vec<(u32, f64)> = Vec::new();
        let mut row_area = 0.0;
        let mut best = f64::INFINITY;
        while i < areas.len() {
            let a = areas[i].1;
            let s2 = row_area + a;
            let wr = worst_ratio(&row, a, s2, span);
            if !row.is_empty() && wr > best {
                break;
            }
            best = wr;
            row.push(areas[i]);
            row_area = s2;
            i += 1;
        }

        let t = row_area / span; // 行的厚度
        if horiz {
            let mut cx = rx;
            for (id, a) in &row {
                let cw = a / t;
                out.push((*id, R { x: cx, y: ry, w: cw, h: t }));
                cx += cw;
            }
            ry += t;
            rh -= t;
        } else {
            let mut cy = ry;
            for (id, a) in &row {
                let ch = a / t;
                out.push((*id, R { x: rx, y: cy, w: t, h: ch }));
                cy += ch;
            }
            rx += t;
            rw -= t;
        }
    }
    out
}

/// 一行矩形（沿 span 方向铺开、总厚度 t = total/span）里最差的长宽比。
fn worst_ratio(row: &[(u32, f64)], new_a: f64, total: f64, span: f64) -> f64 {
    if total <= 0.0 || span <= 0.0 {
        return f64::INFINITY;
    }
    let s2 = total * total;
    let mut worst = 0.0f64;
    let mut check = |a: f64| {
        let x = a * span * span / s2;
        let r = if x > 1.0 { x } else { 1.0 / x };
        if r > worst {
            worst = r;
        }
    };
    for (_, a) in row {
        check(*a);
    }
    check(new_a);
    worst
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::aggregate_sizes;

    fn dir(name: &str, parent: Option<u32>, children: Vec<u32>) -> Node {
        Node { name: name.into(), parent, kind: Kind::Dir, size: 0, children }
    }
    fn file(name: &str, parent: u32, size: u64) -> Node {
        Node { name: name.into(), parent: Some(parent), kind: Kind::File, size, children: vec![] }
    }

    #[test]
    fn layout_covers_and_fits() {
        let mut arena = vec![
            dir("root", None, vec![1, 2, 3, 4]),
            dir("a", Some(0), vec![5, 6]),
            dir("b", Some(0), vec![7]),
            dir("c", Some(0), vec![]),
            file("big.bin", 0, 1_000_000),
            file("x", 1, 60_000_000),
            file("y", 1, 2_000_000),
            file("z", 2, 30_000_000),
        ];
        aggregate_sizes(&mut arena);
        assert_eq!(arena[0].size, 93_000_000);
        assert_eq!(arena[1].size, 62_000_000);

        let rects = layout(&arena, 0, 1000.0, 800.0, 4, 10000);
        assert!(!rects.is_empty());
        for r in &rects {
            assert!(r.x >= -0.01 && r.y >= -0.01, "rect out of bounds: {r:?}");
            assert!(r.x + r.w <= 1000.01 && r.y + r.h <= 800.01, "rect out of bounds: {r:?}");
            assert!(r.w > 0.0 && r.h > 0.0);
        }
        // 根的直接子块面积之和应约等于根的内面积
        let inner_area = (1000.0 - PAD_SIDE * 2.0) * (800.0 - PAD_TOP - PAD_SIDE);
        let top: f64 = rects
            .iter()
            .filter(|r| r.depth == 1)
            .map(|r| r.w * r.h)
            .sum();
        assert!(
            (top - inner_area).abs() / inner_area < 0.02,
            "top-level coverage {top} vs {inner_area}"
        );
    }

    #[test]
    fn partial_scan_tree_layout_is_sound() {
        // 模拟扫描进行中的树：部分子树已有文件（大小已增量聚合），部分仍为空
        let mut arena = vec![
            dir("root", None, vec![1, 2, 3]),
            dir("done", Some(0), vec![4, 5]),
            dir("empty", Some(0), vec![]),
            dir("partial", Some(0), vec![6]),
            file("a.bin", 1, 50_000_000),
            file("b.bin", 1, 20_000_000),
            file("c.bin", 3, 10_000_000),
        ];
        aggregate_sizes(&mut arena);
        assert_eq!(arena[0].size, 80_000_000);
        assert_eq!(arena[2].size, 0);

        let rects = layout(&arena, 0, 1024.0, 768.0, 3, 2500);
        // 顶层三个子块面积之和 ≈ 根的内面积（空目录也占位）
        let inner_area = (1024.0 - PAD_SIDE * 2.0) * (768.0 - PAD_TOP - PAD_SIDE);
        let top: f64 = rects.iter().filter(|r| r.depth == 1).map(|r| r.w * r.h).sum();
        assert!((top - inner_area).abs() / inner_area < 0.02);
        for r in &rects {
            assert!(r.w.is_finite() && r.h.is_finite() && r.w > 0.0 && r.h > 0.0);
            assert!(r.x >= -0.01 && r.y >= -0.01);
            assert!(r.x + r.w <= 1024.01 && r.y + r.h <= 768.01);
        }
    }

    #[test]
    fn zero_size_children_do_not_break_layout() {
        let arena = vec![
            dir("root", None, vec![1, 2, 3]),
            file("empty1", 0, 0),
            file("empty2", 0, 0),
            file("real", 0, 100_000_000),
        ];
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10000);
        // 零大小文件面积归一化后是亚像素，会被丢弃（下钻进目录时
        // total=0 走均分逻辑仍可见）；这里只要求不 panic、无 NaN、不越界
        assert!(rects.len() >= 2);
        assert!(rects.iter().any(|r| r.name == "real"));
        for r in &rects {
            assert!(r.w.is_finite() && r.h.is_finite() && r.w > 0.0 && r.h > 0.0);
            assert!(r.x + r.w <= 800.01 && r.y + r.h <= 600.01);
        }
    }
}
