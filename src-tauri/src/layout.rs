//! squarified treemap 布局（Bruls, Huizing & van Wijk, 2000）。
//!
//! 嵌套布局：先在根矩形里给孩子做 squarify，再对每个目录子块递归。
//! 输出扁平的矩形列表（先父后子），前端按顺序绘制即可获得正确的遮挡关系。

use serde::{Deserialize, Serialize};

use crate::state::{Kind, Node};

/// 目录标题条高度：上边距 2 + 最大标签字号 14px 的行高（约 1.33 倍 = 19）+ 下方留白 1。
///
/// 前端标签字号 = clamp(块高 / 3, 9, 14)。能展开子块的目录高度至少为
/// `PAD_TOP + MIN_INNER_H + PAD_SIDE` = 42px ≥ 3 × 14，此时字号恒为上限 14px，
/// 因此目录名称行必然完整落在标题条内，不会被后绘制的子块遮挡。
/// （`src/lib/mock.ts` 的浏览器 Mock 布局需保持同一值。）
const PAD_TOP: f64 = 22.0;
const PAD_SIDE: f64 = 2.0;
const MIN_INNER_W: f64 = 16.0;
const MIN_INNER_H: f64 = 18.0;
const MIN_INNER_AREA: f64 = 600.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RectNode {
    pub id: u32,
    pub name: String,
    pub size: u64,
    pub parent_size: u64,
    pub is_dir: bool,
    pub kind: Kind,
    pub depth: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// 扫描过程中的临时数据：大小为已扫描部分的下界
    pub provisional: bool,
    /// 待扫描目录：已发现但尚未开始扫描，大小为占位值
    pub pending: bool,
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
    show_free: bool,
    show_unaccessible: bool,
) -> Vec<RectNode> {
    let mut out = Vec::new();
    let parent_size = arena[root as usize].size;
    recurse(
        arena, root, 0.0, 0.0, width, height, 0, parent_size, max_depth, max_rects, show_free,
        show_unaccessible, &mut out,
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
    show_free: bool,
    show_unaccessible: bool,
    out: &mut Vec<RectNode>,
) {
    let node = &arena[id as usize];
    out.push(RectNode {
        id,
        name: node.name.clone(),
        size: node.size,
        parent_size,
        is_dir: node.kind == Kind::Dir,
        kind: node.kind,
        depth,
        x,
        y,
        w,
        h,
        provisional: false,
        pending: node.kind == Kind::Dir && node.pending,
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
    let mut kids: Vec<(u32, u64)> = node
        .children
        .iter()
        .filter(|&&c| match arena[c as usize].kind {
            Kind::Free => show_free,
            Kind::Unaccessible => show_unaccessible,
            _ => true,
        })
        .map(|&c| {
            let n = &arena[c as usize];
            // 不可访问区域大小未知：给父目录总量的 0.5% 作为最小可见面积
            let size = if n.kind == Kind::Unaccessible && n.size == 0 {
                (node.size / 200).max(1)
            } else {
                n.size
            };
            (c, size)
        })
        .collect();
    // 待扫描目录（扫描开始时预列、尚未开始扫描，大小未知）需要占位才能可见：
    // 优先取「已开始扫描的兄弟目录」的平均大小（同为目录，最有参考价值）；
    // 一个目录都还没开始时，把其余已知条目（含可用空间等伪节点）的总量平分给它们；
    // 都没有则等分。
    if kids.iter().any(|&(c, _)| arena[c as usize].pending) {
        let (dir_sum, dir_cnt) = kids
            .iter()
            .filter(|&&(c, _)| {
                let n = &arena[c as usize];
                !n.pending && n.kind == Kind::Dir
            })
            .fold((0u64, 0usize), |(s, n), (_, sz)| (s + sz, n + 1));
        let pending_cnt = kids
            .iter()
            .filter(|&&(c, _)| arena[c as usize].pending)
            .count()
            .max(1) as u64;
        let placeholder = if dir_cnt > 0 && dir_sum > 0 {
            dir_sum / dir_cnt as u64
        } else {
            (kids.iter().map(|(_, sz)| sz).sum::<u64>() / pending_cnt).max(1)
        };
        for k in &mut kids {
            if arena[k.0 as usize].pending {
                k.1 = placeholder;
            }
        }
    }
    kids.sort_by(|a, b| b.1.cmp(&a.1));
    for (cid, r) in squarify(&kids, ix, iy, iw, ih) {
        recurse(
            arena, cid, r.x, r.y, r.w, r.h, depth + 1, node.size, max_depth, max_rects, show_free,
            show_unaccessible, out,
        );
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
        Node { name: name.into(), parent, kind: Kind::Dir, size: 0, children, pending: false }
    }
    fn file(name: &str, parent: u32, size: u64) -> Node {
        Node { name: name.into(), parent: Some(parent), kind: Kind::File, size, children: vec![], pending: false }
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

        let rects = layout(&arena, 0, 1000.0, 800.0, 4, 10000, false, false);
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
    fn free_and_unaccessible_kinds_filter() {
        let mut arena = vec![
            Node { name: "root".into(), parent: None, kind: Kind::Dir, size: 30_000_000, children: vec![1, 2, 3], pending: false },
            Node { name: "files".into(), parent: Some(0), kind: Kind::Dir, size: 30_000_000, children: vec![4], pending: false },
            Node { name: "可用空间".into(), parent: Some(0), kind: Kind::Free, size: 50_000_000, children: vec![], pending: false },
            Node { name: "不可访问".into(), parent: Some(0), kind: Kind::Unaccessible, size: 0, children: vec![], pending: false },
            Node { name: "f".into(), parent: Some(1), kind: Kind::File, size: 30_000_000, children: vec![], pending: false },
        ];
        // 可用空间不参与聚合：根大小保持 30M（scan.rs 增量聚合语义）

        // 关闭两个开关：伪节点完全不出现
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10000, false, false);
        assert!(rects.iter().all(|r| r.kind != Kind::Free && r.kind != Kind::Unaccessible));

        // 打开开关：两者出现；不可访问获得最小可见面积
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10000, true, true);
        let free = rects.iter().find(|r| r.kind == Kind::Free).expect("free 应显示");
        let unacc = rects.iter().find(|r| r.kind == Kind::Unaccessible).expect("unaccessible 应显示");
        assert!(free.w * free.h > 100.0);
        assert!(unacc.w * unacc.h > 100.0, "不可访问应获得最小可见面积");
        let _ = &mut arena;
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

        let rects = layout(&arena, 0, 1024.0, 768.0, 3, 2500, true, true);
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
    fn title_strip_fits_largest_adaptive_label() {
        // 前端标签字号上限 14px（块高 / 3，限 9–14）；名称行 = 上边距 2 + 行高 1.33 × 字号
        const LABEL_MAX: f64 = 14.0;
        assert!(2.0 + LABEL_MAX * 1.33 <= PAD_TOP, "标题条放不下最大字号的名称行");
        // 可展开子块的目录最小高度对应的字号必须已是上限：字号在展开后不会溢出标题条
        let min_expanding_h = PAD_TOP + MIN_INNER_H + PAD_SIDE;
        assert!((min_expanding_h / 3.0).round() >= LABEL_MAX);

        // 实际布局：凡有子块的目录，其高度都不小于该下限
        let mut arena = vec![
            dir("root", None, vec![1, 2, 3]),
            dir("a", Some(0), vec![3, 4]),
            file("x", 0, 60_000_000),
            file("y", 1, 20_000_000),
            file("z", 1, 10_000_000),
        ];
        aggregate_sizes(&mut arena);
        let rects = layout(&arena, 0, 1024.0, 768.0, 4, 10_000, false, false);
        let mut expanding = 0;
        for (i, r) in rects.iter().enumerate() {
            let has_child = rects.get(i + 1).is_some_and(|n| n.depth == r.depth + 1);
            if has_child {
                expanding += 1;
                assert!(r.h >= min_expanding_h - 0.01, "可展开目录过矮: {r:?}");
            }
        }
        assert!(expanding >= 2, "应至少有两个目录展开了子块");
    }

    #[test]
    fn pending_dirs_get_placeholder_share() {
        let pend = |name: &str| Node {
            name: name.into(),
            parent: Some(0),
            kind: Kind::Dir,
            size: 0,
            children: vec![],
            pending: true,
        };
        // 扫描刚开始：一级目录全部待扫描、大小未知 → 平分面积，且标记为待扫描
        let arena = vec![dir("root", None, vec![1, 2, 3]), pend("a"), pend("b"), pend("c")];
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10_000, false, false);
        let top: Vec<&RectNode> = rects.iter().filter(|r| r.depth == 1).collect();
        assert_eq!(top.len(), 3);
        assert!(top.iter().all(|r| r.pending));
        let areas: Vec<f64> = top.iter().map(|r| r.w * r.h).collect();
        let avg = areas.iter().sum::<f64>() / 3.0;
        for a in &areas {
            assert!((a - avg).abs() / avg < 0.05, "待扫描目录应平分面积: {areas:?}");
        }

        // a 已开始扫描（100MB），b 仍待扫描 → b 按「已开始的兄弟」平均值占位，与 a 等大
        let mut arena = vec![dir("root", None, vec![1, 2]), pend("a"), pend("b")];
        arena[1].pending = false;
        arena[1].size = 100_000_000;
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10_000, false, false);
        let a = rects.iter().find(|r| r.id == 1).unwrap();
        let b = rects.iter().find(|r| r.id == 2).unwrap();
        assert!(!a.pending && b.pending);
        assert!((a.w * a.h - b.w * b.h).abs() / (a.w * a.h) < 0.05);

        // 只知道文件（100MB）、两个目录待扫描：已知总量平分给待扫描目录 → 文件约占一半。
        // （若把文件算进平均值，每个待扫描目录会被当作 100MB，文件只占三分之一；
        //   根目录下有几个很小的文件时占位更会被拉成细条。）
        let arena = vec![
            dir("root", None, vec![1, 2, 3]),
            pend("a"),
            pend("b"),
            file("big.bin", 0, 100_000_000),
        ];
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10_000, false, false);
        let big = rects.iter().find(|r| r.id == 3).unwrap();
        let total: f64 = rects.iter().filter(|r| r.depth == 1).map(|r| r.w * r.h).sum();
        let frac = big.w * big.h / total;
        assert!((frac - 0.5).abs() < 0.05, "文件占比应接近一半: {frac}");

        // 只知道可用空间、目录全部待扫描：以可用空间总量为参照平分（可用空间约占一半）
        let mut arena = vec![
            dir("root", None, vec![1, 2, 3]),
            pend("a"),
            pend("b"),
            Node {
                name: "可用空间".into(),
                parent: Some(0),
                kind: Kind::Free,
                size: 400_000_000_000,
                children: vec![],
                pending: false,
            },
        ];
        arena[0].size = 300_000_000_000;
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10_000, true, false);
        let free = rects.iter().find(|r| r.kind == Kind::Free).unwrap();
        let total: f64 = rects.iter().filter(|r| r.depth == 1).map(|r| r.w * r.h).sum();
        let frac = free.w * free.h / total;
        assert!((frac - 0.5).abs() < 0.05, "可用空间占比应接近一半: {frac}");
    }

    #[test]
    fn zero_size_children_do_not_break_layout() {
        let arena = vec![
            dir("root", None, vec![1, 2, 3]),
            file("empty1", 0, 0),
            file("empty2", 0, 0),
            file("real", 0, 100_000_000),
        ];
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10000, false, false);
        // 零大小文件面积归一化后是亚像素，会被丢弃（进入下一级时
        // total=0 走均分逻辑仍可见）；这里只要求不 panic、无 NaN、不越界
        assert!(rects.len() >= 2);
        assert!(rects.iter().any(|r| r.name == "real"));
        for r in &rects {
            assert!(r.w.is_finite() && r.h.is_finite() && r.w > 0.0 && r.h > 0.0);
            assert!(r.x + r.w <= 800.01 && r.y + r.h <= 600.01);
        }
    }

    /// 实时预览帧预算基准：100 万文件规模下，浅层布局与单帧序列化
    /// 必须远低于帧间隔（200ms）。默认忽略，显式运行：
    /// cargo test -- --ignored --nocapture benchmark_frame_layout
    #[test]
    #[ignore]
    fn benchmark_frame_layout_on_1m_nodes() {
        use std::time::Instant;

        // root → 40 个一级目录 → 各 25 个二级目录 → 各 1000 个文件 ≈ 100 万文件
        let mut arena: Vec<Node> = Vec::with_capacity(1_100_000);
        arena.push(Node {
            name: "root".into(),
            parent: None,
            kind: Kind::Dir,
            size: 0,
            children: Vec::new(),
                pending: false,
        });
        for i in 0..40u32 {
            let top = arena.len() as u32;
            arena.push(Node {
                name: format!("dir_{i}"),
                parent: Some(0),
                kind: Kind::Dir,
                size: 0,
                children: Vec::new(),
                pending: false,
            });
            arena[0].children.push(top);
            for j in 0..25u32 {
                let sub = arena.len() as u32;
                arena.push(Node {
                    name: format!("sub_{i}_{j}"),
                    parent: Some(top),
                    kind: Kind::Dir,
                    size: 0,
                    children: Vec::with_capacity(1000),
                pending: false,
                });
                arena[top as usize].children.push(sub);
                for k in 0..1000u32 {
                    let f = arena.len() as u32;
                    let size = ((k * 7919 % 997) as u64) * 1_000_000;
                    arena.push(Node {
                        name: format!("file_{i}_{j}_{k}.bin"),
                        parent: Some(sub),
                        kind: Kind::File,
                        size,
                        children: Vec::new(),
                pending: false,
                    });
                    arena[sub as usize].children.push(f);
                }
            }
        }
        aggregate_sizes(&mut arena);
        assert_eq!(arena.len(), 1_001_041);

        let t0 = Instant::now();
        let rects = layout(&arena, 0, 1280.0, 720.0, 3, 2000, false, false);
        let layout_ms = t0.elapsed().as_secs_f64() * 1e3;
        let t1 = Instant::now();
        let json = serde_json::to_string(&rects).unwrap();
        let json_ms = t1.elapsed().as_secs_f64() * 1e3;

        println!(
            "nodes={} rects={} layout={:.2}ms json={}bytes({:.0}KB) json={:.2}ms",
            arena.len(),
            rects.len(),
            layout_ms,
            json.len(),
            json.len() as f64 / 1024.0,
            json_ms
        );
        assert!(rects.len() <= 2000, "矩形数超上限: {}", rects.len());
        assert!(layout_ms < 50.0, "实时帧布局耗时过长: {layout_ms}ms");
        assert!(json.len() < 400_000, "单帧 JSON 超预算: {} bytes", json.len());
    }
}
