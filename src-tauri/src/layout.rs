//! squarified treemap 布局（Bruls, Huizing & van Wijk, 2000）。
//!
//! 嵌套布局：先在根矩形里给孩子做 squarify，再对每个目录子块递归。
//! 输出扁平的矩形列表（先父后子），前端按顺序绘制即可获得正确的遮挡关系。
//! 同一层内按大小从大到小排列；可用空间、不可访问两类伪块不论大小固定排在末尾。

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

#[derive(Clone, Copy, Debug)]
struct R {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[allow(clippy::too_many_arguments)]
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
        arena,
        root,
        0.0,
        0.0,
        width,
        height,
        0,
        parent_size,
        max_depth,
        max_rects,
        show_free,
        show_unaccessible,
        &mut out,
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
    let mut kids: Vec<Item> = node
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
            Item {
                id: c,
                size,
                rank: trailing_rank(n.kind),
            }
        })
        .collect();
    // 待扫描目录（扫描开始时预列、尚未开始扫描，大小未知）需要占位才能可见：
    // 优先取「已开始扫描的兄弟目录」的平均大小（同为目录，最有参考价值）；
    // 一个目录都还没开始时，把其余已知条目（含可用空间等伪节点）的总量平分给它们；
    // 都没有则等分。
    if kids.iter().any(|k| arena[k.id as usize].pending) {
        let (dir_sum, dir_cnt) = kids
            .iter()
            .filter(|k| {
                let n = &arena[k.id as usize];
                !n.pending && n.kind == Kind::Dir
            })
            .fold((0u64, 0usize), |(s, n), k| (s + k.size, n + 1));
        let pending_cnt = kids
            .iter()
            .filter(|k| arena[k.id as usize].pending)
            .count()
            .max(1) as u64;
        let placeholder = if dir_cnt > 0 && dir_sum > 0 {
            dir_sum / dir_cnt as u64
        } else {
            (kids.iter().map(|k| k.size).sum::<u64>() / pending_cnt).max(1)
        };
        for k in &mut kids {
            if arena[k.id as usize].pending {
                k.size = placeholder;
            }
        }
    }
    // 不可访问区域大小未知：至少占本层布局总量的 0.5%（与 squarify 的评分单位一致）。
    // 可用空间与待扫描占位会把总量撑得远大于父目录的真实大小，只按后者给面积，
    // 扫描刚开始时它就会被挤成一条几乎看不见的细线。
    let known_total: u64 = kids
        .iter()
        .filter(|k| {
            let n = &arena[k.id as usize];
            !(n.kind == Kind::Unaccessible && n.size == 0)
        })
        .map(|k| k.size)
        .sum();
    let min_visible = (known_total / 200).max(1);
    for k in &mut kids {
        let n = &arena[k.id as usize];
        if n.kind == Kind::Unaccessible && n.size == 0 {
            k.size = k.size.max(min_visible);
        }
    }
    // 排列顺序：普通条目按大小降序在前；可用空间、不可访问不论大小都固定排在末尾
    kids.sort_by(|a, b| a.rank.cmp(&b.rank).then(b.size.cmp(&a.size)));
    for (cid, r) in squarify(&kids, ix, iy, iw, ih) {
        if out.len() >= max_rects {
            break;
        }
        recurse(
            arena,
            cid,
            r.x,
            r.y,
            r.w,
            r.h,
            depth + 1,
            node.size,
            max_depth,
            max_rects,
            show_free,
            show_unaccessible,
            out,
        );
    }
}

/// 末尾排序级别：普通条目为 0；可用空间为 1；不可访问为 2。
/// 这两类伪块不论大小都排在所有普通条目之后（「永远显示在末尾」）。
fn trailing_rank(kind: Kind) -> u8 {
    match kind {
        Kind::Free => 1,
        Kind::Unaccessible => 2,
        _ => 0,
    }
}

/// 参与同一层布局的一个子块。
struct Item {
    id: u32,
    /// 布局用大小：待扫描目录为占位值，大小未知的不可访问为最小可见面积
    size: u64,
    /// 末尾排序级别（见 `trailing_rank`）
    rank: u8,
}

/// 已归一化面积的一个子块。
#[derive(Clone, Copy)]
struct Placed {
    id: u32,
    area: f64,
    /// 末尾伪块（可用空间 / 不可访问）
    trailing: bool,
}

/// 排好序但尚未换算成坐标的一行。
struct Row {
    items: Vec<Placed>,
    area: f64,
    /// 起行时剩余矩形的长边：之后评估「并入这一行」时要用同一个值
    span: f64,
}

impl Row {
    fn thickness(&self) -> f64 {
        self.area / self.span
    }

    /// 行里有没有看得见的普通条目——不足半像素宽的条目怎么放都看不见，不算数
    fn shows_real(&self) -> bool {
        let t = self.thickness();
        t >= 0.5 && self.items.iter().any(|s| !s.trailing && s.area >= 0.5 * t)
    }
}

/// 细条惩罚系数：一个方块的「难看程度」= 长宽比 + 该系数 / 最短边像素数。
/// 几个像素宽的细条在长宽比上和一条宽带差不多，实际既看不清也点不中，所以额外扣分
/// （最短边 10px 约等于长宽比 40，20px 约等于 20，80px 约等于 5）。
const SLIVER_PENALTY: f64 = 400.0;

/// 伪块的落脚处。
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    /// 并入当前行
    Cur,
    /// 并入最后一个看得见普通条目的行（它排在当前行之前）
    LastReal,
    /// 另起一行
    New,
    /// 当前行并回上一个普通行，再另起一行
    Merge,
    /// 当前行连同伪块一起并回上一个普通行
    MergeJoin,
}

/// 经典 squarified 算法：贪心地组「行」，使每行内矩形的最差长宽比最小。
/// `items` 的顺序即布局顺序（大的在前、伪块在末尾），本函数不再排序。
///
/// 伪块（可用空间 / 不可访问）排在序列末尾：按经典贪心，排在最后的小块很容易独自
/// 落成一条细线，大块又会把同行的小方块挤成细条。所以每个伪块都在几个落脚处里择优
/// （见 `Spot`），标准是尾部几行里「最难看的方块」（`row_score`）尽可能不难看。
fn squarify(items: &[Item], x: f64, y: f64, w: f64, h: f64) -> Vec<(u32, R)> {
    if items.is_empty() || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let total: f64 = items.iter().map(|it| it.size as f64).sum();
    let area = w * h;

    let mut slots: Vec<Placed> = items
        .iter()
        .map(|it| Placed {
            id: it.id,
            area: if total <= 0.0 {
                area / items.len() as f64
            } else if it.size == 0 {
                // 零大小条目给一个极小占位面积，避免归一化时出现除零
                total * 1e-9
            } else {
                it.size as f64
            },
            trailing: it.rank > 0,
        })
        .collect();
    let sum: f64 = slots.iter().map(|s| s.area).sum();
    for s in slots.iter_mut() {
        s.area *= area / sum;
    }
    // 连半像素见方都占不到的条目（零大小文件等）怎么摆都看不见，不参与布局
    slots.retain(|s| s.area >= 0.25);
    let kept: f64 = slots.iter().map(|s| s.area).sum();
    if kept <= 0.0 {
        return Vec::new();
    }
    for s in slots.iter_mut() {
        s.area *= area / kept;
    }
    // 评分用的面积单位：整块区域的 0.5%（不可访问的最小可见面积）
    let unit = area / 200.0;

    // 第一遍：组行。行沿剩余矩形的长边铺开，厚度 = 行面积 / 长边。
    let mut rows: Vec<Row> = Vec::new();
    let mut i = 0;
    // 当前行刚因「连同伪块并回上一行」而空出：后续伪块可以继续跟进那一行，而不是直接另起一行
    let mut merged = false;
    'rows: while i < slots.len() {
        // 已提交的各行铺开之后剩余的矩形（伪块可能改写前面的行，所以每次重算）
        let (mut rw, mut rh) = (w, h);
        for r in &rows {
            let t = r.area / rw.max(rh);
            if rw >= rh {
                rh -= t;
            } else {
                rw -= t;
            }
        }
        if rw <= 0.5 || rh <= 0.5 {
            break; // 剩余条目都小于半个像素，丢弃
        }
        let horiz = rw >= rh;
        let span = if horiz { rw } else { rh };
        let mut row = Row {
            items: Vec::new(),
            area: 0.0,
            span,
        };
        let mut best = f64::INFINITY;
        while i < slots.len() {
            let slot = slots[i];
            if !slot.trailing {
                let joined = row.area + slot.area;
                // 不足半像素宽的条目直接收下：它看不见，也不该左右这一行的取舍
                if slot.area < 0.5 * joined / span {
                    row.items.push(slot);
                    row.area = joined;
                    i += 1;
                    continue;
                }
                let wr = worst_ratio(&row.items, slot.area, joined, span);
                if !row.items.is_empty() && wr > best {
                    break;
                }
                best = wr;
                row.items.push(slot);
                row.area = joined;
                i += 1;
                continue;
            }
            let empty = row.items.is_empty();
            if empty && !merged {
                // 行首：此前已判定它另起一行（或根本没有普通行），直接落座
                row.items.push(slot);
                row.area += slot.area;
                i += 1;
                continue;
            }
            // 伪块择优：逐个评估候选落脚处，取代价最小的（代价相同取先评估的）
            let a = slot.area;
            let mut with_it = row.items.clone();
            with_it.push(slot);
            let cur_score = if empty {
                0.0
            } else {
                row_score(&row.items, row.area, span, unit)
            };
            let real = rows.iter().rposition(|r| r.shows_real());
            // 当前行只剩看不见的发丝条目：并回上一个普通行——它们反正看不见，
            // 留着反而会在铺矩形时因不足半像素被整行丢掉
            if !empty && row.thickness() < 0.5 && row.items.iter().any(|s| !s.trailing) {
                if let Some(k) = real {
                    let last = &mut rows[k];
                    last.items.extend_from_slice(&row.items);
                    last.area += row.area;
                    merged = true;
                    continue 'rows;
                }
            }
            let real_score = real.map_or(0.0, |k| {
                row_score(&rows[k].items, rows[k].area, rows[k].span, unit)
            });
            // 当前行提交后剩余矩形的长边：伪块另起一行时只有这块地方可用
            let t = row.thickness();
            let next_span = if horiz {
                rw.max(rh - t)
            } else {
                rh.max(rw - t)
            };
            let alone = block_score(a, a, next_span, unit);
            // 排在它之后的伪块（通常是个头更小的不可访问块）能落在哪一行取决于它的去处，
            // 所以评估时要连它们一起算，免得它给自己挑了好位置，却把追随者挤成细条。
            let followers = &slots[i + 1..];
            let f_area: f64 = followers.iter().map(|s| s.area).sum();
            let mut with_all = with_it.clone();
            with_all.extend_from_slice(followers);

            let mut choice: Option<(f64, Spot)> = None;
            let mut consider = |cost: f64, spot: Spot| {
                if choice.is_none_or(|(c, _)| cost < c) {
                    choice = Some((cost, spot));
                }
            };
            if !empty {
                consider(
                    row_score(&with_all, row.area + a + f_area, span, unit).max(real_score),
                    Spot::Cur,
                );
            }
            if let Some(k) = real {
                let last = &rows[k];
                // 它另起一行时追随者的着落：跟进新行（视作一个整块）或并入最后一个普通行，取较好的
                let followers_cost = |into_merged: bool| -> f64 {
                    if followers.is_empty() {
                        return 0.0;
                    }
                    let with_it_row = block_score(a + f_area, a + f_area, next_span, unit);
                    let mut tail = last.items.clone();
                    if into_merged {
                        tail.extend_from_slice(&row.items);
                    }
                    tail.extend_from_slice(followers);
                    let area = last.area + f_area + if into_merged { row.area } else { 0.0 };
                    with_it_row.min(row_score(&tail, area, last.span, unit))
                };
                let mut tail = last.items.clone();
                tail.push(slot);
                let to_real = row_score(&tail, last.area + a, last.span, unit);
                if empty {
                    // 当前行刚因「并入上一行」而空出：后续伪块可以继续跟进那一行
                    consider(to_real, Spot::LastReal);
                    consider(real_score.max(alone), Spot::New);
                } else if row.shows_real() {
                    // 当前行有看得见的普通条目：它自己也算尾部的一部分，另起一行时保持原样
                    consider(
                        cur_score
                            .max(real_score)
                            .max(alone)
                            .max(followers_cost(false)),
                        Spot::New,
                    );
                    tail.pop();
                    tail.extend_from_slice(&row.items);
                    let tail_area = last.area + row.area;
                    consider(
                        row_score(&tail, tail_area, last.span, unit)
                            .max(alone)
                            .max(followers_cost(true)),
                        Spot::Merge,
                    );
                    tail.push(slot);
                    tail.extend_from_slice(followers);
                    consider(
                        row_score(&tail, tail_area + a + f_area, last.span, unit),
                        Spot::MergeJoin,
                    );
                } else {
                    consider(to_real.max(cur_score), Spot::LastReal);
                    consider(cur_score.max(real_score).max(alone), Spot::New);
                }
            } else {
                consider(cur_score.max(alone), Spot::New);
            }
            let Some((_, spot)) = choice else {
                unreachable!()
            };
            match spot {
                Spot::Cur => {
                    row.items = with_it;
                    row.area += a;
                    i += 1;
                }
                Spot::LastReal => {
                    let last = &mut rows[real.unwrap()];
                    last.items.push(slot);
                    last.area += a;
                    i += 1;
                }
                Spot::New => {
                    if !empty {
                        break;
                    }
                    // 刚空出来的行由它重新起头
                    row.items.push(slot);
                    row.area += a;
                    merged = false;
                    i += 1;
                }
                Spot::Merge => {
                    let last = &mut rows[real.unwrap()];
                    last.items.extend_from_slice(&row.items);
                    last.area += row.area;
                    continue 'rows; // 前面的行变厚了，按新的剩余矩形重新起行
                }
                Spot::MergeJoin => {
                    let last = &mut rows[real.unwrap()];
                    last.items.extend_from_slice(&row.items);
                    last.items.push(slot);
                    last.area += row.area + a;
                    merged = true;
                    i += 1;
                    continue 'rows; // 当前行已空出，按新的剩余矩形重新评估后续伪块
                }
            }
        }
        if row.items.is_empty() {
            break;
        }
        rows.push(row);
    }

    // 第二遍：逐行铺满矩形
    let mut out: Vec<(u32, R)> = Vec::with_capacity(items.len());
    let mut rx = x;
    let mut ry = y;
    let mut rw = w;
    let mut rh = h;
    for row in &rows {
        if rw <= 0.5 || rh <= 0.5 {
            break;
        }
        let horiz = rw >= rh;
        let span = if horiz { rw } else { rh };
        let t = row.area / span;
        if horiz {
            let mut cx = rx;
            for s in &row.items {
                let cw = s.area / t;
                out.push((
                    s.id,
                    R {
                        x: cx,
                        y: ry,
                        w: cw,
                        h: t,
                    },
                ));
                cx += cw;
            }
            ry += t;
            rh -= t;
        } else {
            let mut cy = ry;
            for s in &row.items {
                let ch = s.area / t;
                out.push((
                    s.id,
                    R {
                        x: rx,
                        y: cy,
                        w: t,
                        h: ch,
                    },
                ));
                cy += ch;
            }
            rx += t;
            rw -= t;
        }
    }
    out
}

/// 行内单个矩形的长宽比：沿行方向长 a / t，垂直行方向长 t（t = total / span）。
fn item_ratio(a: f64, total: f64, span: f64) -> f64 {
    if total <= 0.0 || span <= 0.0 {
        return f64::INFINITY;
    }
    let x = a * span * span / (total * total);
    if x > 1.0 {
        x
    } else {
        1.0 / x
    }
}

/// 一行矩形里最差的长宽比。不足半像素宽的条目看不见，不计——否则一根发丝
/// 就会卡住组行（行每变厚一点它的长宽比都更差）。
fn row_ratio(row: &[Placed], total: f64, span: f64) -> f64 {
    if total <= 0.0 || span <= 0.0 {
        return f64::INFINITY;
    }
    let t = total / span;
    row.iter()
        .filter(|s| s.area >= 0.5 * t)
        .map(|s| item_ratio(s.area, total, span))
        .fold(0.0, f64::max)
}

/// 在一行里追加一个面积为 new_a 的矩形后，这一行的最差长宽比。
fn worst_ratio(row: &[Placed], new_a: f64, total: f64, span: f64) -> f64 {
    row_ratio(row, total, span).max(item_ratio(new_a, total, span))
}

/// 一个方块在行里的「难看程度」：长宽比 + 细条惩罚（最短边越短罚得越重），
/// 再按大小打折——占整块区域 x% 的方块只算 x / 0.5 的份量：很小的方块再难看，
/// 也不该压过大方块的取舍。`unit` 即整块区域的 0.5%（不可访问的最小可见面积）。
fn block_score(a: f64, total: f64, span: f64, unit: f64) -> f64 {
    let t = total / span;
    let weight = (a / unit).min(1.0);
    (item_ratio(a, total, span) + SLIVER_PENALTY / (a / t).min(t)) * weight
}

/// 一行里最难看的方块得分。只用于给末尾伪块挑落脚处，普通条目组行仍只看长宽比。
fn row_score(row: &[Placed], total: f64, span: f64, unit: f64) -> f64 {
    if total <= 0.0 || span <= 0.0 {
        return f64::INFINITY;
    }
    let t = total / span;
    row.iter()
        // 不足半像素的条目怎么放都看不见，不参与评分（整行不足半像素厚同理）
        .filter(|s| t >= 0.5 && s.area >= 0.5 * t)
        .map(|s| block_score(s.area, total, span, unit))
        .fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::aggregate_sizes;

    fn dir(name: &str, parent: Option<u32>, children: Vec<u32>) -> Node {
        Node {
            name: name.into(),
            parent,
            kind: Kind::Dir,
            size: 0,
            children,
            pending: false,
        }
    }
    fn file(name: &str, parent: u32, size: u64) -> Node {
        Node {
            name: name.into(),
            parent: Some(parent),
            kind: Kind::File,
            size,
            children: vec![],
            pending: false,
        }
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
            assert!(
                r.x + r.w <= 1000.01 && r.y + r.h <= 800.01,
                "rect out of bounds: {r:?}"
            );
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
            Node {
                name: "root".into(),
                parent: None,
                kind: Kind::Dir,
                size: 30_000_000,
                children: vec![1, 2, 3],
                pending: false,
            },
            Node {
                name: "files".into(),
                parent: Some(0),
                kind: Kind::Dir,
                size: 30_000_000,
                children: vec![4],
                pending: false,
            },
            Node {
                name: "可用空间".into(),
                parent: Some(0),
                kind: Kind::Free,
                size: 50_000_000,
                children: vec![],
                pending: false,
            },
            Node {
                name: "不可访问".into(),
                parent: Some(0),
                kind: Kind::Unaccessible,
                size: 0,
                children: vec![],
                pending: false,
            },
            Node {
                name: "f".into(),
                parent: Some(1),
                kind: Kind::File,
                size: 30_000_000,
                children: vec![],
                pending: false,
            },
        ];
        // 可用空间不参与聚合：根大小保持 30M（scan.rs 增量聚合语义）

        // 关闭两个开关：伪节点完全不出现
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10000, false, false);
        assert!(rects
            .iter()
            .all(|r| r.kind != Kind::Free && r.kind != Kind::Unaccessible));

        // 打开开关：两者出现；不可访问获得最小可见面积
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10000, true, true);
        let free = rects
            .iter()
            .find(|r| r.kind == Kind::Free)
            .expect("free 应显示");
        let unacc = rects
            .iter()
            .find(|r| r.kind == Kind::Unaccessible)
            .expect("unaccessible 应显示");
        assert!(free.w * free.h > 100.0);
        assert!(unacc.w * unacc.h > 100.0, "不可访问应获得最小可见面积");
        let _ = &mut arena;
    }

    /// 回归（D5）：max_rects 是硬上限——兄弟很多时不能超出（原实现只在入口检查一次）。
    #[test]
    fn audit_layout_respects_max_rects_hard_cap() {
        let mut arena = vec![dir("root", None, (1..=3000u32).collect())];
        for i in 0..3000u32 {
            arena.push(file(&format!("f{i}"), 0, 10));
        }
        arena[0].size = 30_000;
        let rects = layout(&arena, 0, 1280.0, 720.0, 3, 2000, false, false);
        assert!(
            rects.len() <= 2000,
            "矩形数超过 max_rects 硬上限：{}",
            rects.len()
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

        let rects = layout(&arena, 0, 1024.0, 768.0, 3, 2500, true, true);
        // 顶层三个子块面积之和 ≈ 根的内面积（空目录也占位）
        let inner_area = (1024.0 - PAD_SIDE * 2.0) * (768.0 - PAD_TOP - PAD_SIDE);
        let top: f64 = rects
            .iter()
            .filter(|r| r.depth == 1)
            .map(|r| r.w * r.h)
            .sum();
        assert!((top - inner_area).abs() / inner_area < 0.02);
        for r in &rects {
            assert!(r.w.is_finite() && r.h.is_finite() && r.w > 0.0 && r.h > 0.0);
            assert!(r.x >= -0.01 && r.y >= -0.01);
            assert!(r.x + r.w <= 1024.01 && r.y + r.h <= 768.01);
        }
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn title_strip_fits_largest_adaptive_label() {
        // 前端标签字号上限 14px（块高 / 3，限 9–14）；名称行 = 上边距 2 + 行高 1.33 × 字号
        const LABEL_MAX: f64 = 14.0;
        assert!(
            2.0 + LABEL_MAX * 1.33 <= PAD_TOP,
            "标题条放不下最大字号的名称行"
        );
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
        let arena = vec![
            dir("root", None, vec![1, 2, 3]),
            pend("a"),
            pend("b"),
            pend("c"),
        ];
        let rects = layout(&arena, 0, 800.0, 600.0, 2, 10_000, false, false);
        let top: Vec<&RectNode> = rects.iter().filter(|r| r.depth == 1).collect();
        assert_eq!(top.len(), 3);
        assert!(top.iter().all(|r| r.pending));
        let areas: Vec<f64> = top.iter().map(|r| r.w * r.h).collect();
        let avg = areas.iter().sum::<f64>() / 3.0;
        for a in &areas {
            assert!(
                (a - avg).abs() / avg < 0.05,
                "待扫描目录应平分面积: {areas:?}"
            );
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
        let total: f64 = rects
            .iter()
            .filter(|r| r.depth == 1)
            .map(|r| r.w * r.h)
            .sum();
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
        let total: f64 = rects
            .iter()
            .filter(|r| r.depth == 1)
            .map(|r| r.w * r.h)
            .sum();
        let frac = free.w * free.h / total;
        assert!((frac - 0.5).abs() < 0.05, "可用空间占比应接近一半: {frac}");
    }

    /// 一级目录规模的条目：12 个从大到小（合计 26750），即 recurse 排好序后传入的样子
    const LEVEL1: [u64; 12] = [
        10_000, 6_000, 4_000, 2_500, 1_500, 1_000, 600, 400, 300, 200, 150, 100,
    ];

    /// 末尾可选挂上可用空间（rank 1）与不可访问（rank 2）
    fn items(sizes: &[u64], free: Option<u64>, unacc: Option<u64>) -> Vec<Item> {
        let mut v: Vec<Item> = sizes
            .iter()
            .enumerate()
            .map(|(i, s)| Item {
                id: i as u32,
                size: *s,
                rank: 0,
            })
            .collect();
        if let Some(f) = free {
            v.push(Item {
                id: v.len() as u32,
                size: f,
                rank: 1,
            });
        }
        if let Some(u) = unacc {
            v.push(Item {
                id: v.len() as u32,
                size: u,
                rank: 2,
            });
        }
        v
    }

    /// squarify 的输出必须恰好铺满矩形：面积和相等、互不重叠、不越界
    fn assert_tiles(rects: &[(u32, R)], x: f64, y: f64, w: f64, h: f64) {
        let sum: f64 = rects.iter().map(|r| r.1.w * r.1.h).sum();
        assert!(
            (sum - w * h).abs() <= 1e-6 * w * h,
            "面积和 {sum} != {}",
            w * h
        );
        for (_, r) in rects {
            assert!(
                r.w.is_finite() && r.h.is_finite() && r.w > 0.0 && r.h > 0.0,
                "非法尺寸 {r:?}"
            );
            assert!(r.x >= x - 1e-6 && r.y >= y - 1e-6, "越界 {r:?}");
            assert!(
                r.x + r.w <= x + w + 1e-6 && r.y + r.h <= y + h + 1e-6,
                "越界 {r:?}"
            );
        }
        for (i, (_, a)) in rects.iter().enumerate() {
            for (_, b) in &rects[i + 1..] {
                let apart = a.x + a.w <= b.x + 1e-6
                    || b.x + b.w <= a.x + 1e-6
                    || a.y + a.h <= b.y + 1e-6
                    || b.y + b.h <= a.y + 1e-6;
                assert!(apart, "重叠 {a:?} {b:?}");
            }
        }
    }

    /// 伪块必须排在所有普通条目之后
    fn assert_trailing(rects: &[(u32, R)], list: &[Item]) {
        let pos = |id: u32| {
            rects
                .iter()
                .position(|r| r.0 == id)
                .unwrap_or_else(|| panic!("节点 {id} 没有出现"))
        };
        let last_real = list
            .iter()
            .filter(|it| it.rank == 0)
            .map(|it| pos(it.id))
            .max()
            .unwrap();
        for it in list.iter().filter(|it| it.rank > 0) {
            assert!(pos(it.id) > last_real, "伪块 {} 排在了普通条目之前", it.id);
        }
    }

    fn rect_of(rects: &[(u32, R)], id: u32) -> R {
        rects
            .iter()
            .find(|r| r.0 == id)
            .unwrap_or_else(|| panic!("节点 {id} 没有出现"))
            .1
    }

    #[test]
    fn trailing_blocks_follow_all_real_blocks() {
        let n = LEVEL1.len() as u32;
        // 宽窗口（行自上而下）与高窗口（行自左而右），顺序与位置规则相同
        for (w, h) in [(1276.0, 696.0), (696.0, 1276.0)] {
            // 可用空间比全部普通条目加起来还大：独占最后一行，不抢首位
            let list = items(&LEVEL1, Some(30_000), Some(133));
            let rects = squarify(&list, 0.0, 0.0, w, h);
            assert_tiles(&rects, 0.0, 0.0, w, h);
            assert_trailing(&rects, &list);
            let free = rect_of(&rects, n);
            let unacc = rect_of(&rects, n + 1);
            let wide = w >= h;
            let real_edge = rects
                .iter()
                .filter(|r| r.0 < n)
                .map(|(_, r)| if wide { r.y + r.h } else { r.x + r.w })
                .fold(0.0, f64::max);
            if wide {
                assert!(
                    free.y >= real_edge - 1e-6,
                    "可用空间应在所有普通条目下方: {free:?}"
                );
                assert!(free.w >= w - 1e-6, "可用空间应铺满整行: {free:?}");
            } else {
                assert!(
                    free.x >= real_edge - 1e-6,
                    "可用空间应在所有普通条目右侧: {free:?}"
                );
                assert!(free.h >= h - 1e-6, "可用空间应铺满整列: {free:?}");
            }
            // 不可访问只占约 0.5% 面积，挤不进可用空间那一行：就近并入最后一个普通行，
            // 而不是独自落成一条细线
            assert!(
                unacc.w.min(unacc.h) >= 30.0,
                "不可访问被拉成了细条: {unacc:?}"
            );
        }
    }

    #[test]
    fn small_trailing_blocks_join_last_row() {
        let n = LEVEL1.len() as u32;
        // 可用空间很小（约为普通条目总和的 1%）：并入最后一行，排在最后一个小方块之后，
        // 不可访问再排在它后面——仍是 可用空间 → 不可访问
        let list = items(&LEVEL1, Some(300), Some(133));
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        assert_trailing(&rects, &list);
        let pos = |id: u32| rects.iter().position(|r| r.0 == id).unwrap();
        assert!(
            pos(n - 1) < pos(n) && pos(n) < pos(n + 1),
            "末尾顺序应为 普通 → 可用空间 → 不可访问"
        );
        let (last, free, unacc) = (
            rect_of(&rects, n - 1),
            rect_of(&rects, n),
            rect_of(&rects, n + 1),
        );
        let same_row = |a: R, b: R| (a.y - b.y).abs() < 1e-6 && (a.h - b.h).abs() < 1e-6;
        assert!(
            same_row(free, last),
            "可用空间应与最后的普通条目同行: {free:?}"
        );
        assert!(same_row(unacc, free), "不可访问应与可用空间同行: {unacc:?}");
        assert!(
            free.w.min(free.h) >= 30.0 && unacc.w.min(unacc.h) >= 30.0,
            "{free:?} {unacc:?}"
        );

        // 可用空间偏大（约占两成）：它带着最后几个小方块独占一行，不可访问跟在这一行末尾
        let list = items(&LEVEL1, Some(4_000), Some(133));
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        assert_trailing(&rects, &list);
        let (free, unacc) = (rect_of(&rects, n), rect_of(&rects, n + 1));
        assert!(same_row(unacc, free), "不可访问应与可用空间同行: {unacc:?}");
        assert!(
            unacc.x >= free.x + free.w - 1e-6,
            "不可访问应排在可用空间之后"
        );
        assert!(
            free.w.min(free.h) >= 60.0 && unacc.w.min(unacc.h) >= 30.0,
            "{free:?} {unacc:?}"
        );
    }

    /// 贴近真实磁盘的一级条目（MB）：几个大目录、几个中等目录、一堆很小的根文件
    const C_DRIVE: [u64; 15] = [
        120_000, 35_000, 25_000, 16_000, 8_000, 6_000, 6_000, 3_000, 500, 8, 4, 1, 0, 0, 0,
    ];

    #[test]
    fn free_block_thickens_a_hairline_tail_row() {
        // 没有可用空间时，排在后面的中等条目（3000）只能挤成一条 10px 高的细行；
        // 可用空间（20G）排到末尾后并入这一行，把它撑成正常的一行，自己也不再是细条
        let list = items(&C_DRIVE, Some(20_000), Some(1_100));
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        let pos = |id: u32| rects.iter().position(|r| r.0 == id).unwrap();
        let last_real = (0..12u32).map(pos).max().unwrap();
        assert!(
            last_real < pos(15) && pos(15) < pos(16),
            "末尾顺序应为 普通 → 可用空间 → 不可访问"
        );
        let (mid, free, unacc) = (rect_of(&rects, 7), rect_of(&rects, 15), rect_of(&rects, 16));
        assert!(mid.h >= 60.0, "中等条目仍被挤成细行: {mid:?}");
        let same_row = |a: R, b: R| (a.y - b.y).abs() < 1e-6 && (a.h - b.h).abs() < 1e-6;
        assert!(
            same_row(free, mid) && same_row(unacc, free),
            "{mid:?} {free:?} {unacc:?}"
        );
        assert!(free.x >= mid.x + mid.w - 1e-6, "可用空间应排在普通条目之后");
        assert!(
            unacc.w.min(unacc.h) >= 30.0,
            "不可访问被拉成了细条: {unacc:?}"
        );
    }

    #[test]
    fn hairline_entries_do_not_block_trailing_blocks() {
        // 零大小条目不参与布局；看得见的普通条目全在前，伪块在后
        let real: Vec<u64> = vec![
            900_000, 400_000, 250_000, 120_000, 60_000, 30_000, 12_000, 5_000, 900, 300, 40, 6, 0,
            0,
        ];
        let mut list = items(&real, Some(1_500_000), Some(8_000));
        list.push(Item {
            id: 16,
            size: 8_000,
            rank: 2,
        });
        list.push(Item {
            id: 17,
            size: 8_000,
            rank: 2,
        });
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        let pos = |id: u32| rects.iter().position(|r| r.0 == id);
        for id in [12u32, 13] {
            assert_eq!(pos(id), None, "零大小条目不应参与布局");
        }
        // 看得见的普通条目（不足 2px 宽的发丝不算）必须全部排在伪块之前
        let last_real = (0..12u32)
            .filter(|&id| pos(id).is_some())
            .map(|id| (id, rect_of(&rects, id)))
            .filter(|(_, r)| r.w.min(r.h) >= 2.0)
            .map(|(id, _)| pos(id).unwrap())
            .max()
            .unwrap();
        let free = rect_of(&rects, 14);
        assert!(
            pos(14).unwrap() > last_real,
            "可用空间应排在看得见的普通条目之后"
        );
        assert!(
            free.w >= 1270.0 && free.y + free.h >= 696.0 - 1e-6,
            "可用空间应独占最后一行: {free:?}"
        );
        // 三个不可访问块挤不进可用空间那一行：并入最后一个普通行，且不成细条
        let mut xs = Vec::new();
        for id in [15u32, 16, 17] {
            let r = rect_of(&rects, id);
            assert!(
                pos(id).unwrap() > last_real,
                "不可访问应排在看得见的普通条目之后"
            );
            assert!(r.w.min(r.h) >= 30.0, "不可访问被拉成了细条: {r:?}");
            xs.push(r.x);
        }
        assert!(
            xs[0] < xs[1] && xs[1] < xs[2],
            "不可访问之间应保持先后: {xs:?}"
        );
    }

    #[test]
    fn trailing_block_does_not_strand_the_smallest_row() {
        // 可用空间约等于普通条目总和的一半：最小的那个条目（100）如果独自留在
        // 上一行会被挤成 8px 宽的细条，应把它并回前一行
        let list = items(&LEVEL1, Some(15_000), Some(133));
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        assert_trailing(&rects, &list);
        let smallest = rect_of(&rects, LEVEL1.len() as u32 - 1);
        let free = rect_of(&rects, LEVEL1.len() as u32);
        assert!(
            smallest.w.min(smallest.h) >= 15.0,
            "最小的普通条目被挤成细条: {smallest:?}"
        );
        assert!(
            free.y >= smallest.y + smallest.h - 1e-6,
            "可用空间应在最后一行: {free:?}"
        );
    }

    #[test]
    fn hairline_leftover_row_is_merged_not_dropped() {
        // 最后一个普通条目独自成行，只有 0.26px 高：铺矩形时不足半像素的行会被整行丢掉。
        // 现在它先并回上一个普通行，面积不缺、不可访问块落在这一行末尾
        let real: [u64; 19] = [
            1000, 600, 400, 250, 150, 100, 60, 40, 30, 20, 15, 10, 8, 6, 5, 4, 3, 2, 1,
        ];
        let list = items(&real, None, Some(13));
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        assert_trailing(&rects, &list);
        let (prev, last, unacc) = (rect_of(&rects, 6), rect_of(&rects, 18), rect_of(&rects, 19));
        assert!(
            (prev.y - last.y).abs() < 1e-6,
            "发丝条目应并回上一个普通行: {prev:?} {last:?}"
        );
        assert!(
            unacc.y == last.y && unacc.x >= last.x + last.w - 1e-6,
            "不可访问应在这一行末尾: {unacc:?}"
        );
        assert!(
            unacc.w.min(unacc.h) >= 30.0,
            "不可访问被拉成了细条: {unacc:?}"
        );
    }

    #[test]
    fn trailing_block_takes_a_leftover_row_back_with_it() {
        // 最后一个普通条目独自占一行，是一条 1276×1 的细带；不可访问块挤进去也罢、
        // 另起一行也罢都是细条，于是把这一行连同自己并回上一个普通行——
        // 大家都是正常形状，自己仍排在最后
        let real: [u64; 11] = [1000, 888, 836, 284, 138, 78, 58, 26, 18, 13, 5];
        let alone = squarify(&items(&real, None, None), 0.0, 0.0, 1276.0, 696.0);
        assert!(
            rect_of(&alone, 10).h < 2.0,
            "前提：最小的条目独自成一条细带"
        );
        let list = items(&real, None, Some(17));
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        assert_trailing(&rects, &list);
        let (prev, last, unacc) = (rect_of(&rects, 9), rect_of(&rects, 10), rect_of(&rects, 11));
        assert!(
            (prev.y - last.y).abs() < 1e-6 && last.h >= 60.0,
            "细带应连同不可访问并回上一行: {prev:?} {last:?}"
        );
        assert!(
            unacc.y == last.y && unacc.x >= last.x + last.w - 1e-6,
            "不可访问应在这一行末尾: {unacc:?}"
        );
        assert!(
            unacc.w.min(unacc.h) >= 30.0,
            "不可访问被拉成了细条: {unacc:?}"
        );
    }

    #[test]
    fn trailing_block_accounts_for_its_followers() {
        // 可用空间（约占 2%）自己另起一行会更方正，但跟在它后面的三个不可访问块
        // 就只能陪它挤成细条；评估时把追随者算进来，它就会选择并入最后一个小方块所在行
        let real: Vec<u64> = (0..25)
            .map(|i| 10_000.0 / ((i + 1) as f64).powf(0.9))
            .map(|v| v.round() as u64)
            .collect();
        let total: u64 = real.iter().sum();
        let mut list = items(&real, Some(total / 50), Some(133));
        list.push(Item {
            id: 27,
            size: 133,
            rank: 2,
        });
        list.push(Item {
            id: 28,
            size: 133,
            rank: 2,
        });
        let rects = squarify(&list, 0.0, 0.0, 1276.0, 696.0);
        assert_tiles(&rects, 0.0, 0.0, 1276.0, 696.0);
        assert_trailing(&rects, &list);
        let free = rect_of(&rects, 25);
        let mut xs = Vec::new();
        for id in [26u32, 27, 28] {
            let r = rect_of(&rects, id);
            assert!(
                (r.y - free.y).abs() < 1e-6,
                "不可访问应与可用空间同行: {r:?}"
            );
            assert!(r.w.min(r.h) >= 30.0, "不可访问被拉成了细条: {r:?}");
            xs.push(r.x);
        }
        assert!(
            xs[0] >= free.x + free.w - 1e-6 && xs[0] < xs[1] && xs[1] < xs[2],
            "末尾顺序应为 可用空间 → 不可访问"
        );
    }

    #[test]
    fn unaccessible_without_free_is_not_a_sliver() {
        let n = LEVEL1.len() as u32;
        // 没有可用空间（非整卷扫描或开关关闭）时，不可访问同样排在最后且不成细条
        for (w, h) in [(1276.0, 696.0), (696.0, 1276.0)] {
            let list = items(&LEVEL1, None, Some(133));
            let rects = squarify(&list, 0.0, 0.0, w, h);
            assert_tiles(&rects, 0.0, 0.0, w, h);
            assert_trailing(&rects, &list);
            let unacc = rect_of(&rects, n);
            assert!(
                unacc.w.min(unacc.h) >= 30.0,
                "不可访问被拉成了细条: {unacc:?}"
            );
        }
    }

    #[test]
    fn unaccessible_keeps_min_visible_area_when_free_space_dominates() {
        // 扫描刚开始：一级目录只有少量已发现文件，可用空间却已是大头（待扫描目录的
        // 占位又按已知总量平分），父目录的真实大小远小于本层布局总量。
        // 不可访问块的最小可见面积必须按布局总量算，否则会被挤成一条细线。
        let mut arena: Vec<Node> = vec![Node {
            name: "root".into(),
            parent: None,
            kind: Kind::Dir,
            size: 0,
            children: (1..=14).collect(),
            pending: false,
        }];
        for (i, s) in LEVEL1.iter().enumerate() {
            arena.push(Node {
                name: format!("d{i}"),
                parent: Some(0),
                kind: Kind::Dir,
                size: *s,
                children: vec![],
                pending: false,
            });
        }
        arena.push(Node {
            name: "可用空间".into(),
            parent: Some(0),
            kind: Kind::Free,
            size: 430_000_000_000,
            children: vec![],
            pending: false,
        });
        arena.push(Node {
            name: "不可访问".into(),
            parent: Some(0),
            kind: Kind::Unaccessible,
            size: 0,
            children: vec![],
            pending: false,
        });
        arena[0].size = LEVEL1.iter().sum();
        for (w, h) in [(1056.0, 666.0), (666.0, 1056.0)] {
            let rects = layout(&arena, 0, w, h, 2, 10_000, true, true);
            let inner = (w - PAD_SIDE * 2.0) * (h - PAD_TOP - PAD_SIDE);
            let unacc = rects
                .iter()
                .find(|r| r.kind == Kind::Unaccessible)
                .expect("不可访问应显示");
            // 0.5% 的方块夹在 99% 的可用空间里，形状不可避免偏细；关键是面积仍达到
            // 最小可见面积、短边不是亚像素级，而不是被挤得完全看不见
            assert!(
                unacc.w.min(unacc.h) >= 4.0,
                "不可访问被拉成了细条: {unacc:?}"
            );
            assert!(
                unacc.w * unacc.h >= 0.8 * inner / 200.0,
                "不可访问面积低于最小可见面积: {unacc:?}"
            );
            let last_real = rects
                .iter()
                .rposition(|r| r.kind != Kind::Free && r.kind != Kind::Unaccessible)
                .unwrap();
            let pos = rects
                .iter()
                .position(|r| r.kind == Kind::Unaccessible)
                .unwrap();
            assert!(pos > last_real, "不可访问应排在所有普通条目之后");
        }
    }

    #[test]
    fn trailing_only_items_still_tile() {
        // 只剩伪块的退化情形（普通条目被开关过滤掉）：依然铺满、不产生 NaN
        for (w, h) in [(1276.0, 696.0), (300.0, 200.0)] {
            let list = items(&[], Some(30_000), Some(133));
            let rects = squarify(&list, 0.0, 0.0, w, h);
            assert_eq!(rects.len(), 2);
            assert_tiles(&rects, 0.0, 0.0, w, h);
        }
    }

    #[test]
    fn free_and_unaccessible_always_trail_in_layout() {
        // 可用空间是最大的一块，也排在最后；扫描刚开始（一级目录全是占位）时同样如此
        let mut arena: Vec<Node> = vec![Node {
            name: "root".into(),
            parent: None,
            kind: Kind::Dir,
            size: 0,
            children: (1..=14).collect(),
            pending: false,
        }];
        for (i, s) in LEVEL1.iter().enumerate() {
            arena.push(Node {
                name: format!("d{i}"),
                parent: Some(0),
                kind: Kind::Dir,
                size: *s,
                children: vec![],
                pending: false,
            });
        }
        arena.push(Node {
            name: "可用空间".into(),
            parent: Some(0),
            kind: Kind::Free,
            size: 30_000,
            children: vec![],
            pending: false,
        });
        arena.push(Node {
            name: "不可访问".into(),
            parent: Some(0),
            kind: Kind::Unaccessible,
            size: 0,
            children: vec![],
            pending: false,
        });
        arena[0].size = LEVEL1.iter().sum();
        let check = |rects: &[RectNode]| {
            let top: Vec<&RectNode> = rects.iter().filter(|r| r.depth == 1).collect();
            assert_eq!(top.len(), 14);
            let last_real = top.iter().rposition(|r| r.kind == Kind::Dir).unwrap();
            for (i, r) in top.iter().enumerate() {
                if r.kind != Kind::Dir {
                    assert!(i > last_real, "{:?} 排在了普通条目之前", r.kind);
                }
            }
        };
        for (w, h) in [(1280.0, 720.0), (720.0, 1280.0), (900.0, 620.0)] {
            check(&layout(&arena, 0, w, h, 2, 10_000, true, true));
        }

        for n in arena.iter_mut().skip(1).filter(|n| n.kind == Kind::Dir) {
            n.pending = true;
            n.size = 0;
        }
        arena[0].size = 0;
        check(&layout(&arena, 0, 1280.0, 720.0, 2, 10_000, true, true));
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
        assert!(
            json.len() < 400_000,
            "单帧 JSON 超预算: {} bytes",
            json.len()
        );
    }
}
