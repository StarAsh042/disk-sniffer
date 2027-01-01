//! NTFS `$MFT` 直读（秒扫）：直接解析主文件表建立整卷文件树，不再逐目录遍历。
//!
//! 仅在 Windows、卷根、NTFS、且进程能打开卷句柄（管理员）时可用；
//! 任何一步失败都返回 None，由调用方回退到 jwalk 遍历。

use std::collections::{HashMap, VecDeque};

use crate::state::{aggregate_sizes, Kind, Node};

/// 文件引用的低 48 位是记录号，高 16 位是序列号。
const FILE_REF_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
/// NTFS 根目录固定是 5 号记录。
const ROOT_RECORD: u64 = 5;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_END: u32 = 0xFFFF_FFFF;

/// 从一条 MFT 记录解析出的条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MftEntry {
    pub record: u64,
    pub parent: u64,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// MFT 扫描出来的树（与 jwalk 扫描结果同构）。
pub struct VolumeTree {
    pub arena: Vec<Node>,
    pub root: u32,
    pub files: u64,
    pub dirs: u64,
    /// 无法挂到根上的记录数（父记录不存在 / 环路）
    pub errors: u64,
}

fn u16_at(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn u64_at(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16_lossy(&units)
}

/// 应用 NTFS 更新序列（fixup）：每个扇区末尾两字节是校验值，替换成 USA 里的原值。
fn apply_fixup(buf: &mut [u8]) -> Option<()> {
    if buf.len() < 8 {
        return None;
    }
    let usa_off = u16_at(buf, 4) as usize;
    let usa_cnt = u16_at(buf, 6) as usize;
    if usa_cnt < 2 || usa_off + usa_cnt * 2 > buf.len() {
        return None;
    }
    let check = [buf[usa_off], buf[usa_off + 1]];
    let sector = buf.len() / (usa_cnt - 1);
    for i in 1..usa_cnt {
        let pos = (i * sector).checked_sub(2)?;
        if pos + 2 > buf.len() {
            return None;
        }
        if buf[pos] != check[0] || buf[pos + 1] != check[1] {
            return None; // 不是有效记录（未初始化 / 损坏）
        }
        buf[pos] = buf[usa_off + i * 2];
        buf[pos + 1] = buf[usa_off + i * 2 + 1];
    }
    Some(())
}

/// 解析一条 FILE 记录；不是有效记录时返回 None。
pub fn parse_record(record: u64, buf: &[u8]) -> Option<MftEntry> {
    if buf.len() < 48 || &buf[0..4] != b"FILE" {
        return None;
    }
    let flags = u16_at(buf, 22);
    if flags & 0x0001 == 0 {
        return None; // 已删除 / 未使用
    }
    let is_dir = flags & 0x0002 != 0;
    let mut fixed = buf.to_vec();
    apply_fixup(&mut fixed)?;
    let used = (u32_at(&fixed, 24) as usize).min(fixed.len());
    let mut off = u16_at(&fixed, 20) as usize;
    let mut best_name: Option<(u8, String, u64)> = None;
    let mut fname_size = 0u64;
    let mut data_size: Option<u64> = None;
    while off + 16 <= used {
        let typ = u32_at(&fixed, off);
        if typ == ATTR_END {
            break;
        }
        let len = u32_at(&fixed, off + 4) as usize;
        if len < 16 || off + len > fixed.len() {
            break;
        }
        let non_res = fixed[off + 8];
        let name_len = fixed[off + 9] as usize;
        if typ == ATTR_FILE_NAME && non_res == 0 {
            // 属性体至少要有 vlen/voff 两个字段（头 16 + 8 字节）
            if len >= 24 {
                let vlen = u32_at(&fixed, off + 16) as usize;
                let voff = u16_at(&fixed, off + 20) as usize;
                if voff + vlen <= len && vlen >= 66 {
                    let v = &fixed[off + voff..off + voff + vlen];
                    let ref_parent = u64_at(v, 0) & FILE_REF_MASK;
                    fname_size = u64_at(v, 48);
                    let nlen = v[64] as usize;
                    let ns = v[65];
                    if 66 + nlen * 2 <= v.len() {
                        let name = utf16(&v[66..66 + nlen * 2]);
                        // 命名空间优先级：Win32&DOS > Win32 > POSIX > DOS
                        let pri = match ns {
                            3 => 3,
                            1 => 2,
                            0 => 1,
                            _ => 0,
                        };
                        if best_name.as_ref().is_none_or(|(p, _, _)| pri > *p) {
                            best_name = Some((pri, name, ref_parent));
                        }
                    }
                }
            }
        } else if typ == ATTR_DATA && name_len == 0 {
            let size = if non_res == 0 {
                (len >= 20).then(|| u32_at(&fixed, off + 16) as u64)
            } else {
                (len >= 56).then(|| u64_at(&fixed, off + 48))
            };
            if let Some(size) = size {
                data_size = Some(data_size.map_or(size, |s| s.max(size)));
            }
        }
        off += len;
    }
    let (_, name, parent) = best_name?;
    Some(MftEntry {
        record,
        parent,
        name,
        is_dir,
        size: if is_dir {
            0
        } else {
            data_size.unwrap_or(fname_size)
        },
    })
}

/// 解析非驻留属性的 runlist，返回 (起始 VCN, 起始 LCN, 簇数)。
pub fn parse_runs(data: &[u8]) -> Vec<(u64, u64, u64)> {
    let mut runs = Vec::new();
    let mut vcn = 0u64;
    let mut lcn = 0i64;
    let mut i = 0usize;
    while i < data.len() {
        let header = data[i];
        i += 1;
        if header == 0 {
            break;
        }
        let len_size = (header & 0x0F) as usize;
        let off_size = (header >> 4) as usize;
        if len_size == 0 || i + len_size + off_size > data.len() {
            break;
        }
        let mut len = 0u64;
        for j in 0..len_size {
            len |= (data[i + j] as u64) << (8 * j);
        }
        i += len_size;
        if off_size == 0 {
            // 稀疏段：不分配 LCN（不产生 extent），但 VCN 照常推进
            vcn += len;
            continue;
        }
        let mut raw = 0u64;
        for j in 0..off_size {
            raw |= (data[i + j] as u64) << (8 * j);
        }
        i += off_size;
        // 符号扩展
        let off = if off_size < 8 && raw & (1u64 << (8 * off_size - 1)) != 0 {
            (raw | (!0u64 << (8 * off_size))) as i64
        } else {
            raw as i64
        };
        lcn += off;
        if lcn >= 0 {
            runs.push((vcn, lcn as u64, len));
        }
        vcn += len;
    }
    runs
}

/// 把 MFT 条目组织成 arena：从根目录广度优先，保证子节点下标大于父节点下标。
/// `root_name` 是根节点显示名（如 `C:`）。
pub fn build_arena(entries: Vec<MftEntry>, root_name: &str) -> VolumeTree {
    let mut by_record: HashMap<u64, MftEntry> =
        entries.into_iter().map(|e| (e.record, e)).collect();
    by_record.remove(&ROOT_RECORD);
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for (rec, e) in &by_record {
        if e.parent != *rec {
            children.entry(e.parent).or_default().push(*rec);
        }
    }
    for kids in children.values_mut() {
        kids.sort_by(|a, b| by_record[a].name.cmp(&by_record[b].name));
    }

    let mut arena: Vec<Node> = Vec::with_capacity(by_record.len() + 1);
    arena.push(Node {
        name: root_name.to_string(),
        parent: None,
        kind: Kind::Dir,
        size: 0,
        children: Vec::new(),
        pending: false,
    });
    let mut queue: VecDeque<(u64, u32)> = VecDeque::new();
    queue.push_back((ROOT_RECORD, 0));
    let (mut files, mut dirs) = (0u64, 1u64); // dirs 含根目录
    while let Some((rec, parent_idx)) = queue.pop_front() {
        let kids = children.remove(&rec).unwrap_or_default();
        for c in kids {
            let Some(e) = by_record.remove(&c) else {
                continue;
            };
            let id = arena.len() as u32;
            arena.push(Node {
                name: e.name,
                parent: Some(parent_idx),
                kind: if e.is_dir { Kind::Dir } else { Kind::File },
                size: if e.is_dir { 0 } else { e.size },
                children: Vec::new(),
                pending: false,
            });
            arena[parent_idx as usize].children.push(id);
            if e.is_dir {
                dirs += 1;
                queue.push_back((c, id));
            } else {
                files += 1;
            }
        }
    }
    // 挂不到根上的记录（孤儿 / 环路）：保留在 arena 之外，只计数
    let errors = by_record.len() as u64;
    // 大小沿父链聚合（arena 顺序保证子节点在父节点之后）
    aggregate_sizes(&mut arena);
    VolumeTree {
        arena,
        root: 0,
        files,
        dirs,
        errors,
    }
}

/// 在已建好的 arena 上应用排除规则（名称匹配任意层级，或相对卷根的路径前缀），
/// 返回剪枝后的 arena（大小已重新聚合）。根节点永远保留。
fn prune_excluded(arena: Vec<Node>, root_path: &str, excludes: &[String]) -> Vec<Node> {
    if excludes.is_empty() {
        return arena;
    }
    let (names, prefixes): (Vec<&String>, Vec<&String>) = excludes
        .iter()
        .filter(|r| !r.trim().is_empty())
        .partition(|r| !r.contains(['\\', '/', ':']));
    let names: Vec<String> = names.iter().map(|s| s.trim().to_lowercase()).collect();
    let mut prefix_roots: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for p in prefixes {
        if let Some(id) = resolve_prefix(&arena, root_path, p) {
            prefix_roots.insert(id);
        }
    }
    let mut drop = vec![false; arena.len()];
    for i in 1..arena.len() {
        let n = &arena[i];
        let parent_dropped = n.parent.is_some_and(|p| drop[p as usize]);
        let name_hit = names.iter().any(|x| n.name.to_lowercase() == *x);
        drop[i] = parent_dropped || name_hit || prefix_roots.contains(&(i as u32));
    }
    // 重建：保持原顺序（父仍在子之前），重映射 id 并重新聚合大小
    let mut remap = vec![u32::MAX; arena.len()];
    let mut kept: Vec<Node> = Vec::with_capacity(arena.len());
    for (i, n) in arena.into_iter().enumerate() {
        if drop[i] {
            continue;
        }
        let id = kept.len() as u32;
        remap[i] = id;
        let parent = n.parent.map(|p| remap[p as usize]);
        // 目录大小清零后重新聚合（原 arena 已聚合过，直接再加会重复计数）；
        // children 必须清空重建，否则旧的子 id 会和新 id 一起留下，同一子树被画两次
        let size = if n.kind == Kind::Dir { 0 } else { n.size };
        kept.push(Node {
            parent,
            size,
            children: Vec::new(),
            ..n
        });
        if let Some(p) = parent {
            kept[p as usize].children.push(id);
        }
    }
    aggregate_sizes(&mut kept);
    kept
}

/// 把「卷根路径 + 相对路径」的排除前缀解析成节点 id。
fn resolve_prefix(arena: &[Node], root_path: &str, pat: &str) -> Option<u32> {
    let p = pat.trim().trim_end_matches(['\\', '/']).to_lowercase();
    let root = root_path.trim_end_matches(['\\', '/']).to_lowercase();
    let rel = if p.starts_with(&root) {
        &p[root.len()..]
    } else {
        p.as_str()
    };
    let mut cur = 0u32;
    for comp in rel.split(['\\', '/']).filter(|c| !c.is_empty()) {
        let comp = comp.trim_end_matches(':');
        if comp.is_empty() {
            continue;
        }
        cur = *arena[cur as usize]
            .children
            .iter()
            .find(|&&c| arena[c as usize].name.to_lowercase() == comp)?;
    }
    Some(cur)
}

// ---------- Windows 卷读取 ----------

#[cfg(windows)]
mod volume {
    use super::*;
    use std::fs::File;
    use std::os::windows::fs::FileExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    /// FSCTL_GET_NTFS_VOLUME_DATA
    const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;

    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            handle: *mut core::ffi::c_void,
            code: u32,
            in_buf: *mut core::ffi::c_void,
            in_size: u32,
            out_buf: *mut core::ffi::c_void,
            out_size: u32,
            returned: *mut u32,
            overlapped: *mut core::ffi::c_void,
        ) -> i32;
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct NtfsVolumeData {
        volume_serial: i64,
        number_sectors: i64,
        total_clusters: i64,
        free_clusters: i64,
        total_reserved: i64,
        bytes_per_sector: u32,
        bytes_per_cluster: u32,
        bytes_per_file_record: u32,
        clusters_per_file_record: u32,
        mft_valid_data_length: i64,
        mft_start_lcn: i64,
        mft2_start_lcn: i64,
        mft_zone_start: i64,
        mft_zone_end: i64,
    }

    fn read_exact_at(f: &File, buf: &mut [u8], offset: u64) -> Option<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let n = f.seek_read(&mut buf[done..], offset + done as u64).ok()?;
            if n == 0 {
                return None;
            }
            done += n;
        }
        Some(())
    }

    fn open_volume(root: &Path) -> Option<File> {
        let s = root.to_string_lossy();
        let b = s.as_bytes();
        if b.len() < 2 || b[1] != b':' {
            return None;
        }
        let path = format!("\\\\.\\{}:", b[0] as char);
        std::fs::OpenOptions::new().read(true).open(path).ok()
    }

    fn volume_data(f: &File) -> Option<NtfsVolumeData> {
        let mut vd = NtfsVolumeData::default();
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                FSCTL_GET_NTFS_VOLUME_DATA,
                std::ptr::null_mut(),
                0,
                &mut vd as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<NtfsVolumeData>() as u32,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }
        Some(vd)
    }

    /// 解析 $MFT 自己的 DATA runlist（读 0 号记录）。
    fn mft_runs(f: &File, vd: &NtfsVolumeData) -> Option<Vec<(u64, u64, u64)>> {
        let record = vd.bytes_per_file_record as usize;
        let cluster = vd.bytes_per_cluster as u64;
        let mut buf = vec![0u8; record];
        read_exact_at(f, &mut buf, vd.mft_start_lcn as u64 * cluster)?;
        apply_fixup(&mut buf)?;
        let used = (u32_at(&buf, 24) as usize).min(buf.len());
        let mut off = u16_at(&buf, 20) as usize;
        while off + 16 <= used {
            let typ = u32_at(&buf, off);
            if typ == ATTR_END {
                break;
            }
            let len = u32_at(&buf, off + 4) as usize;
            if len < 16 || off + len > buf.len() {
                break;
            }
            if typ == ATTR_DATA && buf[off + 8] == 1 {
                let run_off = u16_at(&buf, off + 32) as usize;
                if run_off < len {
                    return Some(parse_runs(&buf[off + run_off..off + len]));
                }
            }
            off += len;
        }
        None
    }

    /// 顺序读取 $MFT 的全部记录并解析；每读一块通过 `progress(文件, 目录, 字节)` 汇报。
    fn read_entries(
        f: &File,
        vd: &NtfsVolumeData,
        runs: &[(u64, u64, u64)],
        progress: &mut dyn FnMut(u64, u64, u64),
    ) -> Option<Vec<MftEntry>> {
        let record = vd.bytes_per_file_record as usize;
        let cluster = vd.bytes_per_cluster as u64;
        let total = vd.mft_valid_data_length.max(0) as u64;
        let mut entries = Vec::new();
        let (mut nfiles, mut ndirs, mut nbytes) = (0u64, 0u64, 0u64);
        progress(0, 0, 0);
        let mut buf = vec![0u8; 4 * 1024 * 1024];
        for &(vcn, lcn, clusters) in runs {
            let bytes = clusters * cluster;
            let mut done = 0u64;
            while done < bytes {
                let pos = lcn * cluster + done;
                // 流内位置（VCN 起算）用于与 $MFT 数据长度比较；pos 是卷内绝对偏移
                let stream_pos = vcn * cluster + done;
                if stream_pos >= total {
                    break;
                }
                let want = ((bytes - done).min(buf.len() as u64) as usize)
                    .min((total - stream_pos) as usize);
                let n = f.seek_read(&mut buf[..want], pos).ok()?;
                if n == 0 {
                    break;
                }
                let mut i = 0usize;
                while i + record <= n {
                    let recno = (vcn * cluster + done + i as u64) / record as u64;
                    if let Some(e) = parse_record(recno, &buf[i..i + record]) {
                        if e.is_dir {
                            ndirs += 1;
                        } else {
                            nfiles += 1;
                            nbytes += e.size;
                        }
                        entries.push(e);
                    }
                    i += record;
                }
                done += n as u64;
                progress(nfiles, ndirs, nbytes);
            }
        }
        Some(entries)
    }

    /// 卷根 MFT 秒扫；任何一步失败返回 None（调用方回退 jwalk）。
    /// `progress` 在读取过程中按块汇报（文件数、目录数、字节数）。
    pub fn scan_volume(
        root: &Path,
        root_name: &str,
        excludes: &[String],
        progress: &mut dyn FnMut(u64, u64, u64),
    ) -> Option<VolumeTree> {
        let f = open_volume(root)?;
        let vd = volume_data(&f)?;
        let runs = mft_runs(&f, &vd)?;
        let entries = read_entries(&f, &vd, &runs, progress)?;
        let mut t = build_arena(entries, root_name);
        if !excludes.is_empty() {
            t.arena = prune_excluded(t.arena, &root.to_string_lossy(), excludes);
            t.files = t.arena.iter().filter(|n| n.kind == Kind::File).count() as u64;
            t.dirs = t.arena.iter().filter(|n| n.kind == Kind::Dir).count() as u64;
        }
        Some(t)
    }
}

#[cfg(windows)]
pub use volume::scan_volume;

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;
    use std::sync::{Arc, Mutex as StdMutex};

    use crate::scan::{run_scan_with_sink, ScanFramePayload, ScanSink};
    use crate::state::{ScanEngine, ScanProgress, ScanSummary, SessionScanState};

    fn push_attr(buf: &mut Vec<u8>, typ: u32, body: &[u8], non_res: u8) {
        assert_eq!(buf.len() % 8, 0);
        let mut data = body.to_vec();
        while (24 + data.len()) % 8 != 0 {
            data.push(0);
        }
        let len = 24 + data.len();
        buf.extend_from_slice(&typ.to_le_bytes());
        buf.extend_from_slice(&(len as u32).to_le_bytes());
        buf.push(non_res);
        buf.push(0); // name_len
        buf.extend_from_slice(&0u16.to_le_bytes()); // name_off
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        buf.extend_from_slice(&0u16.to_le_bytes()); // attr id
        if non_res == 0 {
            buf.extend_from_slice(&(body.len() as u32).to_le_bytes()); // value_len
            buf.extend_from_slice(&24u16.to_le_bytes()); // value_off
            buf.push(0); // indexed
            buf.push(0); // pad
        }
        buf.extend_from_slice(&data);
    }

    /// 构造一条合法（带 fixup）的文件记录。
    fn synth_record(name: &str, parent: u64, size: u32, dir: bool) -> Vec<u8> {
        let mut rec = vec![0u8; 1024];
        rec[0..4].copy_from_slice(b"FILE");
        rec[4..6].copy_from_slice(&48u16.to_le_bytes()); // usa_offset
        rec[6..8].copy_from_slice(&3u16.to_le_bytes()); // usa_count = 1024/512 + 1
        rec[16..18].copy_from_slice(&1u16.to_le_bytes()); // sequence
        rec[20..22].copy_from_slice(&56u16.to_le_bytes()); // first attr
        rec[22..24].copy_from_slice(&(if dir { 0x0003u16 } else { 0x0001 }).to_le_bytes());
        let mut attrs: Vec<u8> = Vec::new();
        let mut fnv = Vec::new();
        fnv.extend_from_slice(&parent.to_le_bytes());
        fnv.extend_from_slice(&[0u8; 32]); // 时间戳
        fnv.extend_from_slice(&[0u8; 8]); // alloc size
        fnv.extend_from_slice(&(size as u64).to_le_bytes()); // real size
        fnv.extend_from_slice(&[0u8; 8]); // flags + reparse
        let units: Vec<u16> = name.encode_utf16().collect();
        fnv.push(units.len() as u8);
        fnv.push(1); // Win32
        for u in &units {
            fnv.extend_from_slice(&u.to_le_bytes());
        }
        push_attr(&mut attrs, ATTR_FILE_NAME, &fnv, 0);
        if !dir {
            push_attr(&mut attrs, ATTR_DATA, &vec![0u8; size as usize], 0);
        }
        attrs.extend_from_slice(&ATTR_END.to_le_bytes());
        attrs.extend_from_slice(&[0u8; 4]);
        rec[56..56 + attrs.len()].copy_from_slice(&attrs);
        let used = 56 + attrs.len();
        rec[24..28].copy_from_slice(&(used as u32).to_le_bytes());
        rec[28..32].copy_from_slice(&1024u32.to_le_bytes());
        rec[48] = 0xAA;
        rec[49] = 0xAA;
        rec[50] = 0x11;
        rec[51] = 0x22;
        rec[52] = 0x33;
        rec[53] = 0x44;
        rec[510] = 0xAA;
        rec[511] = 0xAA;
        rec[1022] = 0xAA;
        rec[1023] = 0xAA;
        rec
    }

    #[test]
    fn parses_file_record() {
        let rec = synth_record("test.txt", 5, 200, false);
        let e = parse_record(42, &rec).expect("应解析出条目");
        assert_eq!(e.record, 42);
        assert_eq!(e.parent, 5);
        assert_eq!(e.name, "test.txt");
        assert!(!e.is_dir);
        assert_eq!(e.size, 200);
    }

    #[test]
    fn parses_directory_record() {
        let rec = synth_record("照片", 5, 0, true);
        let e = parse_record(7, &rec).expect("应解析出目录");
        assert!(e.is_dir);
        assert_eq!(e.name, "照片");
        assert_eq!(e.size, 0);
    }

    #[test]
    fn skips_deleted_and_bad_records() {
        let mut rec = synth_record("gone.txt", 5, 10, false);
        rec[22] = 0; // 清除 in-use 位
        rec[23] = 0;
        assert_eq!(parse_record(1, &rec), None);
        assert_eq!(parse_record(1, b"XXXX"), None);
        // 扇区尾部的校验值被破坏 → 记录无效
        let mut bad = synth_record("bad.txt", 5, 10, false);
        bad[510] = 0;
        assert_eq!(parse_record(1, &bad), None);
    }

    #[test]
    fn parses_runlist() {
        // 长度 3 簇、偏移 +5；长度 2 簇、偏移 -1；结束
        let data = [0x11, 0x03, 0x05, 0x11, 0x02, 0xFF, 0x00];
        assert_eq!(parse_runs(&data), vec![(0, 5, 3), (3, 4, 2)]);
    }

    #[test]
    fn builds_arena_from_records() {
        let entries = vec![
            MftEntry {
                record: 5,
                parent: 5,
                name: ".".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 100,
                parent: 5,
                name: "dir".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 101,
                parent: 100,
                name: "big.bin".into(),
                is_dir: false,
                size: 500,
            },
            MftEntry {
                record: 102,
                parent: 5,
                name: "small.txt".into(),
                is_dir: false,
                size: 300,
            },
            MftEntry {
                record: 103,
                parent: 999,
                name: "orphan".into(),
                is_dir: false,
                size: 1,
            },
        ];
        let t = build_arena(entries, "C:");
        assert_eq!(t.root, 0);
        assert_eq!(t.files, 2);
        assert_eq!(t.dirs, 2); // 根 + dir
        assert_eq!(t.errors, 1); // orphan
        assert_eq!(t.arena[0].size, 800);
        let dir = t.arena.iter().find(|n| n.name == "dir").unwrap();
        assert_eq!(dir.size, 500);
        // 子节点下标必须大于父节点（聚合依赖这个不变量）
        for (i, n) in t.arena.iter().enumerate() {
            if let Some(p) = n.parent {
                assert!((p as usize) < i);
            }
        }
    }

    /// 排除规则会剪掉命中的子树，大小重新聚合；根节点保留。
    #[test]
    fn excludes_prune_subtrees() {
        let entries = vec![
            MftEntry {
                record: 5,
                parent: 5,
                name: ".".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 100,
                parent: 5,
                name: "skip".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 101,
                parent: 100,
                name: "a.bin".into(),
                is_dir: false,
                size: 400,
            },
            MftEntry {
                record: 102,
                parent: 5,
                name: "keep.bin".into(),
                is_dir: false,
                size: 100,
            },
            MftEntry {
                record: 103,
                parent: 5,
                name: "keepdir".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 104,
                parent: 103,
                name: "b.bin".into(),
                is_dir: false,
                size: 200,
            },
        ];
        let t = build_arena(entries.clone(), "C:");
        assert_eq!(t.arena[0].size, 700);

        // 名称规则（大小写不敏感）：skip 整棵子树消失
        let pruned = prune_excluded(t.arena, "C:\\", &["SKIP".into()]);
        assert!(pruned.iter().all(|n| n.name != "skip"));
        assert!(pruned.iter().any(|n| n.name == "keep.bin"));
        assert_eq!(pruned[0].size, 300);

        // 路径前缀规则：C:\keepdir 整棵子树消失
        let t2 = build_arena(entries, "C:");
        let pruned2 = prune_excluded(t2.arena, "C:\\", &["C:\\keepdir".into()]);
        assert!(pruned2
            .iter()
            .all(|n| n.name != "keepdir" && n.name != "b.bin"));
        assert_eq!(pruned2[0].size, 500);
        for (i, n) in pruned2.iter().enumerate() {
            if let Some(p) = n.parent {
                assert!((p as usize) < i);
            }
            // children 必须是重建后的新 id：不能残留旧 id（否则同一子树会被画两次）
            for &c in &n.children {
                assert_eq!(
                    pruned2[c as usize].parent,
                    Some(i as u32),
                    "children 里有陈旧 id"
                );
            }
            assert_eq!(
                n.children.len(),
                pruned2
                    .iter()
                    .filter(|m| m.parent == Some(i as u32))
                    .count(),
                "children 数与实际子节点数不一致"
            );
        }

        // 空规则原样返回
        let t3 = build_arena(
            vec![MftEntry {
                record: 5,
                parent: 5,
                name: ".".into(),
                is_dir: true,
                size: 0,
            }],
            "C:",
        );
        assert_eq!(prune_excluded(t3.arena, "C:\\", &[]).len(), 1);
    }

    /// 构造 FILE_NAME 属性的值体：parent(8) + 时间戳(32) + alloc(8) + real size(8)
    /// + flags/reparse(8) + name_len(1) + namespace(1) + UTF-16 名称。
    fn fn_body(parent: u64, name: &str, ns: u8, size: u64) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&parent.to_le_bytes());
        v.extend_from_slice(&[0u8; 32]);
        v.extend_from_slice(&[0u8; 8]);
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(&[0u8; 8]);
        let units: Vec<u16> = name.encode_utf16().collect();
        v.push(units.len() as u8);
        v.push(ns);
        for u in &units {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    }

    /// 按 (类型, 属性体, 非驻留标志) 列表拼一条 1024 字节、带 fixup 的 FILE 记录。
    fn record_with(attrs: &[(u32, Vec<u8>, u8)]) -> Vec<u8> {
        let mut rec = vec![0u8; 1024];
        let mut body: Vec<u8> = Vec::new();
        for (typ, data, non_res) in attrs {
            push_attr(&mut body, *typ, data, *non_res);
        }
        body.extend_from_slice(&ATTR_END.to_le_bytes());
        body.extend_from_slice(&[0u8; 4]);
        let used = 56 + body.len();
        assert!(used <= 1024, "记录超长");
        rec[56..used].copy_from_slice(&body);
        rec[0..4].copy_from_slice(b"FILE");
        rec[4..6].copy_from_slice(&48u16.to_le_bytes()); // usa_offset
        rec[6..8].copy_from_slice(&3u16.to_le_bytes()); // usa_count
        rec[16..18].copy_from_slice(&1u16.to_le_bytes()); // sequence
        rec[20..22].copy_from_slice(&56u16.to_le_bytes()); // first attr
        rec[22..24].copy_from_slice(&1u16.to_le_bytes()); // in-use
        rec[24..28].copy_from_slice(&(used as u32).to_le_bytes());
        rec[28..32].copy_from_slice(&1024u32.to_le_bytes());
        rec[48] = 0xAA;
        rec[49] = 0xAA;
        rec[50] = 0x11;
        rec[51] = 0x22;
        rec[52] = 0x33;
        rec[53] = 0x44;
        rec[510] = 0xAA;
        rec[511] = 0xAA;
        rec[1022] = 0xAA;
        rec[1023] = 0xAA;
        rec
    }

    /// 1024 字节记录：首属性占 56..1008（len=952），尾属性只有 16 字节头（1008..1024）。
    fn short_attr_record(typ: u32) -> Vec<u8> {
        let mut rec = vec![0u8; 1024];
        rec[0..4].copy_from_slice(b"FILE");
        rec[4..6].copy_from_slice(&48u16.to_le_bytes()); // usa_offset
        rec[6..8].copy_from_slice(&3u16.to_le_bytes()); // usa_count
        rec[16..18].copy_from_slice(&1u16.to_le_bytes()); // sequence
        rec[20..22].copy_from_slice(&56u16.to_le_bytes()); // first attr
        rec[22..24].copy_from_slice(&1u16.to_le_bytes()); // in-use
        rec[24..28].copy_from_slice(&1024u32.to_le_bytes()); // used
        rec[28..32].copy_from_slice(&1024u32.to_le_bytes()); // alloc
                                                             // attr1 @56：驻留 ATTR_DATA，len=952，value_len/value_off 均为 0
        rec[56..60].copy_from_slice(&ATTR_DATA.to_le_bytes());
        rec[60..64].copy_from_slice(&952u32.to_le_bytes());
        // attr2 @1008：len=16 的短属性，只有 16 字节头、没有属性体
        rec[1008..1012].copy_from_slice(&typ.to_le_bytes());
        rec[1012..1016].copy_from_slice(&16u32.to_le_bytes());
        rec[1016] = if typ == ATTR_DATA { 1 } else { 0 }; // non_res
        rec[1017] = 0; // name_len
        rec[48] = 0xAA;
        rec[49] = 0xAA;
        rec[50] = 0x11;
        rec[51] = 0x22;
        rec[52] = 0x33;
        rec[53] = 0x44;
        rec[510] = 0xAA;
        rec[511] = 0xAA;
        rec[1022] = 0xAA;
        rec[1023] = 0xAA;
        rec
    }

    /// 回归（D1）：属性长度恰好 16 字节时，FILE_NAME / 非驻留 DATA 不能越界读属性体。
    #[test]
    fn audit_parse_record_short_attribute_does_not_panic() {
        for typ in [ATTR_DATA, ATTR_FILE_NAME] {
            let rec = short_attr_record(typ);
            let r = std::panic::catch_unwind(|| parse_record(0, &rec));
            assert!(r.is_ok(), "短属性 type=0x{typ:x} 导致 parse_record panic");
            assert!(r.unwrap().is_none(), "畸形短属性记录应被忽略");
        }
    }

    /// 回归（D2）：退化 usa_count 不能触发 usize 下溢 panic。
    #[test]
    fn audit_apply_fixup_degenerate_usa_count_does_not_panic() {
        // 8 字节缓冲 + usa_cnt=8：若绕过前置边界检查，sector=1 时 i*sector-2 会下溢
        let mut buf = vec![0u8; 8];
        buf[0..4].copy_from_slice(b"FILE");
        buf[6..8].copy_from_slice(&8u16.to_le_bytes());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| apply_fixup(&mut buf)));
        assert!(r.is_ok(), "apply_fixup 不应 panic");
        assert!(r.unwrap().is_none(), "非法 usa_count 应返回 None");
        // 经 parse_record 的路径同样不应 panic
        let r2 = std::panic::catch_unwind(|| parse_record(0, &buf));
        assert!(r2.is_ok(), "parse_record 不应 panic");
    }

    /// 回归（D3）：稀疏段（off_size=0）不占 LCN，但要推进 VCN 且不能中止后续段。
    #[test]
    fn audit_parse_runs_handles_sparse_runs() {
        // 0x11 len=1 off=+5；0x01 len=2（稀疏）；0x11 len=3 off=+1
        let data = [0x11, 0x01, 0x05, 0x01, 0x02, 0x11, 0x03, 0x01];
        assert_eq!(parse_runs(&data), vec![(0, 5, 1), (3, 6, 3)]);
    }

    /// 回归（D4）：parent 必须与选中的 best_name 来自同一条 FILE_NAME 属性。
    #[test]
    fn audit_file_name_parent_matches_best_name() {
        let rec = record_with(&[
            (ATTR_FILE_NAME, fn_body(100, "LongName", 1, 0), 0),
            (ATTR_FILE_NAME, fn_body(200, "LONGNA~1", 2, 0), 0),
        ]);
        let e = parse_record(42, &rec).expect("应解析出条目");
        assert_eq!(e.name, "LongName");
        assert_eq!(
            e.parent, 100,
            "parent 应来自被选中的 LongName 属性（而非后面的 DOS 短名）"
        );
    }

    struct CollectSink {
        summary: StdMutex<Option<ScanSummary>>,
    }

    impl ScanSink for CollectSink {
        fn wants_frames(&self) -> bool {
            false
        }
        fn on_frame(&self, _frame: &ScanFramePayload) {}
        fn on_progress(&self, _progress: &ScanProgress) {}
        fn on_complete(&self, summary: &ScanSummary) {
            *self.summary.lock().unwrap() = Some(summary.clone());
        }
        fn on_error(&self, message: &str) {
            panic!("扫描失败：{message}");
        }
    }

    /// 以 Walk 引擎同步扫描（不依赖 Tauri 事件）。
    fn walk_fixture(root: &Path, excludes: &[String]) -> (ScanSummary, Arc<Vec<Node>>) {
        let st = Arc::new(SessionScanState::new());
        *st.engine.lock().unwrap() = ScanEngine::Walk;
        *st.excludes.lock().unwrap() = excludes.to_vec();
        let sink = Arc::new(CollectSink {
            summary: StdMutex::new(None),
        });
        let dyn_sink: Arc<dyn ScanSink> = sink.clone();
        run_scan_with_sink(
            "audit".into(),
            st.clone(),
            root.to_string_lossy().into_owned(),
            dyn_sink,
        );
        let summary = sink
            .summary
            .lock()
            .unwrap()
            .clone()
            .expect("应收到完成事件");
        let tree = st.tree.lock().unwrap().clone().expect("应发布树");
        (summary, tree.arena.clone())
    }

    /// 除根节点外的相对路径集合（'/' 连接），用于比较两引擎条目是否一致。
    fn relative_paths(arena: &[Node]) -> Vec<String> {
        let mut out = Vec::new();
        for n in arena.iter().filter(|n| n.parent.is_some()) {
            let mut parts = vec![n.name.clone()];
            let mut cur = n.parent;
            while let Some(p) = cur {
                let pn = &arena[p as usize];
                if pn.parent.is_none() {
                    break;
                }
                parts.push(pn.name.clone());
                cur = pn.parent;
            }
            parts.reverse();
            out.push(parts.join("/"));
        }
        out.sort();
        out
    }

    fn parity_entries() -> Vec<MftEntry> {
        vec![
            MftEntry {
                record: 5,
                parent: 5,
                name: ".".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 100,
                parent: 5,
                name: "skip".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 101,
                parent: 100,
                name: "c.bin".into(),
                is_dir: false,
                size: 5,
            },
            MftEntry {
                record: 102,
                parent: 5,
                name: "keepdir".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 103,
                parent: 102,
                name: "d.bin".into(),
                is_dir: false,
                size: 7,
            },
            MftEntry {
                record: 104,
                parent: 5,
                name: "node_modules".into(),
                is_dir: true,
                size: 0,
            },
            MftEntry {
                record: 105,
                parent: 104,
                name: "e.js".into(),
                is_dir: false,
                size: 3,
            },
            MftEntry {
                record: 106,
                parent: 5,
                name: "a.bin".into(),
                is_dir: false,
                size: 10,
            },
        ]
    }

    /// 回归（D12）：Walk 与 MFT 的排除语义必须一致——只匹配扫描根之下，
    /// 扫描根与祖先目录名不参与匹配；名称规则与路径前缀规则结果一致。
    #[test]
    fn audit_exclusion_parity_between_walk_and_mft() {
        let base = std::env::temp_dir().join("disk-sniffer-audit-d12");
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("unique-parent").join("proj");
        std::fs::create_dir_all(root.join("skip")).unwrap();
        std::fs::create_dir_all(root.join("keepdir")).unwrap();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::write(root.join("a.bin"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("skip").join("c.bin"), vec![0u8; 5]).unwrap();
        std::fs::write(root.join("keepdir").join("d.bin"), vec![0u8; 7]).unwrap();
        std::fs::write(root.join("node_modules").join("e.js"), vec![0u8; 3]).unwrap();

        let root_display = root.to_string_lossy().into_owned();
        let rule_sets: Vec<Vec<String>> = vec![
            vec!["skip".into()],
            vec!["node_modules".into()],
            vec!["keepdir".into()],
            vec!["unique-parent".into()],
            vec!["proj".into()],
            vec![format!("{root_display}\\keepdir")],
            vec!["skip".into(), format!("{root_display}\\keepdir")],
        ];
        for excludes in &rule_sets {
            let (summary, walk_arena) = walk_fixture(&root, excludes);
            let mft_arena = prune_excluded(
                build_arena(parity_entries(), "proj").arena,
                &root_display,
                excludes,
            );
            assert_eq!(
                relative_paths(&walk_arena),
                relative_paths(&mft_arena),
                "排除规则 {excludes:?} 下两引擎条目不一致"
            );
            let mft_files = mft_arena.iter().filter(|n| n.kind == Kind::File).count() as u64;
            let mft_dirs = mft_arena.iter().filter(|n| n.kind == Kind::Dir).count() as u64;
            assert_eq!(
                summary.files, mft_files,
                "排除规则 {excludes:?} 下文件数不一致"
            );
            assert_eq!(
                summary.dirs, mft_dirs,
                "排除规则 {excludes:?} 下目录数不一致"
            );
            assert_eq!(
                summary.total_size, mft_arena[0].size,
                "排除规则 {excludes:?} 下总大小不一致"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 真机冒烟：直读本机 C: 卷的 $MFT（需要管理员权限）。默认忽略：
    /// `cargo test --lib mft -- --ignored --nocapture`（debug）
    /// `cargo test --release --lib mft -- --ignored --nocapture`（release）
    /// 2026-12-16 实测 C:：release 6.8s / debug 25.6s，约 91.5 万条目、0 错误。
    #[test]
    #[ignore]
    fn scans_real_volume_via_mft() {
        let t0 = std::time::Instant::now();
        let mut progress_calls = 0u64;
        let t = scan_volume(
            std::path::Path::new("C:\\"),
            "C:",
            &["node_modules".into(), "target".into()],
            &mut |_, _, _| progress_calls += 1,
        )
        .expect("MFT 秒扫应可用（需要管理员）");
        let ms = t0.elapsed().as_millis();
        println!(
            "MFT: {} 条目, {} 文件, {} 目录, {} 错误, {}ms, 进度回调 {} 次",
            t.arena.len(),
            t.files,
            t.dirs,
            t.errors,
            ms,
            progress_calls
        );
        assert!(progress_calls > 0, "MFT 解析期间应有进度回调");
        assert!(t.files > 100, "C: 上应有大量文件");
        assert_eq!(t.arena[t.root as usize].kind, Kind::Dir);
        assert!(t.arena[t.root as usize].size > 0, "根目录总大小应大于 0");
        for (i, n) in t.arena.iter().enumerate() {
            if let Some(p) = n.parent {
                assert!((p as usize) < i);
            }
            // 剪枝重建后 children 不能残留旧 id（否则同一子树会被画两次）
            for &c in &n.children {
                assert_eq!(
                    t.arena[c as usize].parent,
                    Some(i as u32),
                    "children 里有陈旧 id"
                );
            }
        }
    }
}
