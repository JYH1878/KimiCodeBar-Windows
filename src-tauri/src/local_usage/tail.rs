//! 文件续读与文件身份（从 local_usage.rs 抽出）。
//!
//! 续读前先回答「这个路径上的文件，还是上次读到一半的那个吗」：
//! 1. **身份**：NTFS 文件索引 + 卷序列号（改名、大小写变体下不变，删除重建后改变）；
//!    取不到索引的文件系统退文件头指纹；
//! 2. **锚点**：回读偏移前最后 ANCHOR_BYTES 字节，核对「已计入部分的结尾」没变——
//!    原地截断重写（身份不变）靠这一步发现；
//! 3. **整段前缀哈希**：身份或锚点对不上时，把新文件 [0, offset) 与已计入前缀比对，
//!    逐字节相同（搬家 / 换卷 / 整文件重写后追加）照旧续读，否则从头重读。
//!
//! 去重只认来源 / 文件 / 事件身份，**从不按行内容哈希**：同一行内容出现两次是两条
//! 各自发生的记录，照常各计一次（regression_tests 的 identical_* 样本钉住这一条）。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::state::{FileCursor, FileIdent, LogKind};

/// 锚点长度：续读前回读偏移之前这么多字节
pub(super) const ANCHOR_BYTES: u64 = 4096;
/// 无文件索引的文件系统上，取文件头这么多字节做弱身份
pub(super) const HEAD_BYTES: u64 = 4096;
/// 单次读取上限（防御损坏的 metadata 把内存打爆；日志远达不到）
const MAX_READ_BYTES: u64 = 512 * 1024 * 1024;

// FNV-1a 64：纯字节流哈希，可从种子续算；自己实现以保证落盘哈希跨 Rust 版本稳定
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv_bytes(seed: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(seed, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

pub(super) fn fnv_of(bytes: &[u8]) -> u64 {
    fnv_bytes(FNV_OFFSET, bytes)
}

/// 文件身份：Windows 取文件索引 + 卷序列号（GetFileInformationByHandle），Unix 取 inode + dev。
/// 部分文件系统（9P / 旧 SMB / FAT）回 0：按「取不到」处理，续读时退文件头指纹
fn ident_of(file: &File) -> FileIdent {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: info 是有效的出参缓冲区；句柄取自打开成功的 File，调用期间有效
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        if ok == 0 {
            return FileIdent::default();
        }
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        FileIdent {
            index: (index != 0).then_some(index),
            volume: (info.dwVolumeSerialNumber != 0).then_some(info.dwVolumeSerialNumber),
            head: None,
            head_len: None,
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = file.metadata() else {
            return FileIdent::default();
        };
        FileIdent {
            index: (meta.ino() != 0).then_some(meta.ino()),
            volume: Some(meta.dev() as u32),
            head: None,
            head_len: None,
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        FileIdent::default()
    }
}

/// 打开文件取身份与长度；打不开（占用/权限/正在删除）为 None
pub(super) fn open_ident(path: &Path) -> Option<(FileIdent, u64)> {
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    Some((ident_of(&file), len))
}

/// 文件头指纹：前 `n` 字节（n ≤ HEAD_BYTES）的哈希与实际读到的字节数；读不到为 None
fn head_hash(file: &mut File, n: u32) -> Option<(u64, u32)> {
    let n = n.min(HEAD_BYTES as u32);
    let bytes = read_range(file, 0, u64::from(n)).ok()?;
    let head = fnv_of(&bytes);
    (head != 0).then_some((head, bytes.len() as u32))
}

/// 现文件的文件头指纹（前 `n` 字节；内容认领按旧游标记录的长度比对）
pub(super) fn head_of(path: &Path, n: u32) -> Option<(u64, u32)> {
    let mut file = File::open(path).ok()?;
    head_hash(&mut file, n)
}

/// 现文件 [0, offset) 的内容哈希（内容认领时与旧游标的已计入前缀比对）
pub(super) fn prefix_hash_of(path: &Path, offset: u64) -> Option<u64> {
    let mut file = File::open(path).ok()?;
    read_range(&mut file, 0, offset)
        .ok()
        .map(|bytes| fnv_of(&bytes))
}

fn read_range(file: &mut File, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
    if end <= start {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(start))?;
    let want = (end - start).min(MAX_READ_BYTES);
    let mut buf = Vec::with_capacity(want.min(1 << 20) as usize);
    file.take(want).read_to_end(&mut buf)?;
    Ok(buf)
}

/// 续读判定（纯函数，便于单测）
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Resume {
    /// 从头读（新文件 / 截断 / 内容确实不同）
    StartOver,
    /// 从旧偏移续读（身份一致且锚点未变）
    Continue,
    /// 身份或锚点对不上：需比对整段已计入前缀后再定
    VerifyPrefix,
}

/// `prior_offset == 0`、长度小于偏移（截断）→ 从头读；否则身份与锚点都一致才直接续读
pub(super) fn resume_decision(
    prior_offset: u64,
    len: u64,
    ident_same: bool,
    anchor_same: bool,
) -> Resume {
    if prior_offset == 0 || len < prior_offset {
        Resume::StartOver
    } else if ident_same && anchor_same {
        Resume::Continue
    } else {
        Resume::VerifyPrefix
    }
}

/// 新锚点（纯函数）：`before` = 续读起点之前已在手的那段字节，`consumed` = 本轮消费的字节，
/// `new_offset` = 新偏移；锚点 = 结尾至新偏移的 ANCHOR_BYTES 字节的哈希
fn anchor_of(before: &[u8], consumed: &[u8], new_offset: u64) -> u64 {
    if new_offset == 0 {
        return 0;
    }
    let want = ANCHOR_BYTES.min(new_offset) as usize;
    let from_before = want.saturating_sub(consumed.len());
    let seed = fnv_of(&before[before.len().saturating_sub(from_before)..]);
    fnv_bytes(seed, &consumed[consumed.len().saturating_sub(want)..])
}

/// 身份是否与旧游标一致（`now` 无文件索引时按需补文件头指纹）。
/// 双方都有索引：只认索引；任一方缺索引：文件头指纹按旧游标记录的长度比对，
/// 一致才算一致（内容层面的弱证据）
fn ident_consistent(prior: FileIdent, now: &mut FileIdent, file: &mut File, len: u64) -> bool {
    if let (Some(old_index), Some(new_index)) = (prior.index, now.index) {
        return old_index == new_index && prior.volume == now.volume;
    }
    if now.head.is_none() {
        let n = prior.head_len.unwrap_or(HEAD_BYTES.min(len) as u32);
        match head_hash(file, n) {
            Some((head, head_len)) => {
                now.head = Some(head);
                now.head_len = Some(head_len);
            }
            None => return false,
        }
    }
    prior.head.is_some() && prior.head == now.head && prior.head_len == now.head_len
}

/// 一次续读的结果
pub(super) struct TailRead {
    pub from_start: bool,
    /// 新增的完整行（空行已滤）
    pub lines: Vec<String>,
    pub line_prefixes: Vec<u64>,
    /// 新游标（身份 / 前缀哈希 / 锚点齐全，下次续读据此验证）
    pub cursor: FileCursor,
    /// 文件尾部残行字节数（> 0 = 有写入中的残行，未消费，留待下轮）
    pub partial_tail: u64,
}

/// 打开 `path`，按「身份 + 锚点 + 前缀」判定续读起点，读出新增完整行。
/// 打不开返回 None（调用方保留旧游标，下轮重试）。
/// 旧形态 / 不可验证的游标（无内容哈希）直接信任偏移——与 v1.12.0 行为一致——
/// 并一次性回读前缀补全验证信息
pub(super) fn tail_file(
    path: &Path,
    kind: LogKind,
    prior: Option<&FileCursor>,
) -> Option<TailRead> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut ident = ident_of(&file);
    // 可验证的游标按格式认领；旧形态（裸偏移）游标没有格式信息，按路径直接沿用
    let prior = prior
        .copied()
        .filter(|cursor| cursor.kind == kind || !cursor.is_verifiable());

    let from_start = |file: &mut File| -> Option<Segments> {
        let buf = read_range(file, 0, len).ok()?;
        Some(Segments {
            start: 0,
            base_hash: FNV_OFFSET,
            before: Vec::new(),
            buf,
            head: None,
        })
    };
    let segments = match prior.filter(|cursor| cursor.offset > 0 && len >= cursor.offset) {
        // 无游标 / 偏移为 0 / 截断（长度 < 偏移）：从头读
        None => from_start(&mut file)?,
        Some(cursor) => {
            // 旧形态游标（无内容哈希）：信任偏移，回读前缀补全
            let (resume, mut window) = if !cursor.is_verifiable() {
                (Resume::Continue, Vec::new())
            } else {
                // 可验证的游标：回读「锚点区 + 新增字节」，核对锚点与身份
                let anchor_len = ANCHOR_BYTES.min(cursor.offset);
                let whole = read_range(&mut file, cursor.offset - anchor_len, len).ok()?;
                let anchor_same = fnv_of(&whole[..anchor_len as usize]) == cursor.anchor;
                let ident_same = ident_consistent(cursor.ident, &mut ident, &mut file, len);
                (
                    resume_decision(cursor.offset, len, ident_same, anchor_same),
                    whole,
                )
            };
            match resume {
                Resume::StartOver => from_start(&mut file)?,
                Resume::Continue => {
                    if !cursor.is_verifiable() {
                        let prefix = read_range(&mut file, 0, cursor.offset).ok()?;
                        let buf = read_range(&mut file, cursor.offset, len).ok()?;
                        Segments {
                            start: cursor.offset,
                            base_hash: fnv_of(&prefix),
                            before: prefix[anchor_start(cursor.offset, prefix.len())..].to_vec(),
                            buf,
                            head: head_of_slice(&prefix),
                        }
                    } else {
                        // window = 锚点区 + 新增字节：锚点区留在 before（不含新增字节）
                        let anchor_len = ANCHOR_BYTES.min(cursor.offset) as usize;
                        let buf = window.split_off(anchor_len);
                        Segments {
                            start: cursor.offset,
                            base_hash: cursor.prefix_hash,
                            before: window,
                            buf,
                            head: cursor.ident.head.zip(cursor.ident.head_len),
                        }
                    }
                }
                // 身份或锚点变了：可能换了文件，也可能只是搬家 / 换卷——比对整段已计入前缀
                Resume::VerifyPrefix => {
                    let prefix = read_range(&mut file, 0, cursor.offset).ok()?;
                    if fnv_of(&prefix) != cursor.prefix_hash {
                        from_start(&mut file)?
                    } else {
                        let buf = read_range(&mut file, cursor.offset, len).ok()?;
                        Segments {
                            start: cursor.offset,
                            base_hash: cursor.prefix_hash,
                            before: prefix[anchor_start(cursor.offset, prefix.len())..].to_vec(),
                            buf,
                            head: head_of_slice(&prefix),
                        }
                    }
                }
            }
        }
    };
    Some(assemble(kind, len, ident, segments))
}

/// 一轮读取拿到的字节段
struct Segments {
    /// 消费起点（0 = 从头读）
    start: u64,
    /// 已计入前缀 [0, start) 的哈希（续读时作种子；从头读时是 FNV 初始值）
    base_hash: u64,
    /// 起点之前在手的字节（算新锚点用；从头读时为空）
    before: Vec<u8>,
    /// [start, len) 的全部字节（含残尾）
    buf: Vec<u8>,
    /// 续读时沿用的文件头指纹（本轮读过整个前缀时现算，否则取旧游标的）
    head: Option<(u64, u32)>,
}

/// 已计入前缀的文件头指纹：开头至多 HEAD_BYTES 字节（前缀不足 4096 时是整个前缀）
fn head_of_slice(prefix: &[u8]) -> Option<(u64, u32)> {
    let n = HEAD_BYTES.min(prefix.len() as u64) as usize;
    Some((fnv_of(&prefix[..n]), n as u32))
}

/// 由一段读取结果组装续读结论：只消费到最后一个换行（残尾下次再读），
/// 新游标带身份 / 前缀哈希 / 新锚点
fn assemble(kind: LogKind, len: u64, mut ident: FileIdent, segments: Segments) -> TailRead {
    let Segments {
        start,
        base_hash,
        before,
        buf,
        head,
    } = segments;
    // 只消费到最后一个换行：残尾（写入中途的行）下次再读
    let consumed_len = buf
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |pos| pos + 1);
    let mut lines = Vec::new();
    let mut line_prefixes = Vec::new();
    let mut prefix = base_hash;
    for raw in buf[..consumed_len].split_inclusive(|&b| b == b'\n') {
        prefix = fnv_bytes(prefix, raw);
        let line = String::from_utf8_lossy(raw);
        let line = line.strip_suffix('\n').unwrap_or(&line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line.trim().is_empty() {
            lines.push(line.to_owned());
            line_prefixes.push(prefix);
        }
    }
    let consumed = &buf[..consumed_len];
    let new_offset = start + consumed_len as u64;

    // 文件头指纹只覆盖「已计入前缀的开头」（至多 HEAD_BYTES 字节）——日志只追加，
    // 这段字节之后不再变，副本认领按同一长度比对才对得上。从头读时取自已消费字节；
    // 续读时沿用（旧游标没有且本轮没读前缀就留空，下轮 VerifyPrefix 时补上）
    if start == 0 {
        let n = (HEAD_BYTES as usize).min(consumed_len);
        ident.head = Some(fnv_of(&consumed[..n]));
        ident.head_len = Some(n as u32);
    } else if let Some((head, head_len)) = head {
        ident.head = Some(head);
        ident.head_len = Some(head_len);
    }

    TailRead {
        from_start: start == 0,
        cursor: FileCursor {
            offset: new_offset,
            ident,
            prefix_hash: prefix,
            anchor: anchor_of(&before, consumed, new_offset),
            kind,
        },
        partial_tail: len - new_offset,
        lines,
        line_prefixes,
    }
}

/// `before` 切片的起点：前缀缓冲区末尾至多 ANCHOR_BYTES 字节
fn anchor_start(offset: u64, prefix_len: usize) -> usize {
    prefix_len.saturating_sub(ANCHOR_BYTES.min(offset) as usize)
}

/// 既有测试兼容入口（测试专用）：从 offset 续读（等价信任偏移的旧形态游标）
#[cfg(test)]
pub(super) fn read_new_lines(path: &Path, offset: u64) -> std::io::Result<(Vec<String>, u64)> {
    let prior = FileCursor {
        kind: LogKind::Kimi,
        ..FileCursor::legacy(offset)
    };
    match tail_file(path, LogKind::Kimi, Some(&prior)) {
        Some(tail) => Ok((tail.lines, tail.cursor.offset)),
        // 与旧实现同款错误语义：打不开 / 元数据读不到 → 原样抛 IO 错误
        None => Err(std::io::Error::other(format!(
            "无法读取 {}",
            path.display()
        ))),
    }
}

/// 状态键：路径的规范文本——统一分隔符、去掉 verbatim 前缀（`\\?\` / `\\?\UNC\`）、
/// 折叠重复分隔符；不做大小写折叠（WSL 侧 Linux 路径大小写敏感；盘符路径的大小写
/// 变体由文件身份去重兜住）
pub(super) fn path_key(path: &Path) -> String {
    let raw = path.to_string_lossy().into_owned();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw
    };
    let mut key = String::with_capacity(stripped.len());
    let mut prev_sep = false;
    for ch in stripped.chars() {
        let is_sep = ch == '\\' || ch == '/';
        if !is_sep {
            key.push(ch);
            prev_sep = false;
            continue;
        }
        // 首个分隔符照收；UNC 开头的第二个反斜杠（key 恰为一个 `\`）保留；其余重复分隔符折叠
        if key == "\\" || !prev_sep {
            key.push('\\');
        }
        prev_sep = true;
    }
    // 去掉结尾分隔符（盘符根 "C:\" 保留）
    if key.len() > 1 && key.ends_with('\\') && !key.ends_with(":\\") {
        key.pop();
    }
    key
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kimicodebar-tail-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 现文件的空身份（无索引、无指纹，等 ident_consistent 按需补）
    fn ident_now(path: &Path) -> (FileIdent, File, u64) {
        let file = File::open(path).unwrap();
        let len = file.metadata().unwrap().len();
        (FileIdent::default(), file, len)
    }

    /// 取不到文件索引的文件系统（部分 UNC / 9P）：身份退文件头指纹。指纹按建游标时
    /// 记录的长度比对——小文件（不足 4096 字节）一追加，前 head_len 字节不变，仍是同一文件
    #[test]
    fn head_identity_survives_append_and_rejects_other_content() {
        let dir = scratch("head");
        let path = dir.join("wire.jsonl");
        let first = format!("{}\n", "a".repeat(300));
        std::fs::write(&path, &first).unwrap();
        let read = tail_file(&path, LogKind::Kimi, None).unwrap();
        assert_eq!(read.cursor.offset, 301);
        let prior = FileIdent {
            index: None,
            volume: None,
            ..read.cursor.ident
        };
        assert_eq!(prior.head_len, Some(301), "小文件：指纹覆盖整个已计入前缀");
        assert_eq!(prior.head, Some(fnv_of(first.as_bytes())));

        // 追加到超过 4096 字节：前 301 字节没变 → 同一文件，指纹与长度原样沿用
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            file.write_all("line\n".repeat(1000).as_bytes()).unwrap();
        }
        let (mut now, mut file, len) = ident_now(&path);
        assert!(len > HEAD_BYTES);
        assert!(ident_consistent(prior, &mut now, &mut file, len));
        assert_eq!((now.head, now.head_len), (prior.head, prior.head_len));

        // 旧游标没记长度（只有哈希）：按当前的 min(4096, 文件长度) 补算后比对
        let bare = FileIdent {
            head_len: None,
            ..prior
        };
        let (mut now, mut file, len) = ident_now(&path);
        assert!(!ident_consistent(bare, &mut now, &mut file, len));

        // 开头不同 = 另一个文件
        std::fs::write(&path, format!("{}\n", "z".repeat(300))).unwrap();
        let (mut now, mut file, len) = ident_now(&path);
        assert!(!ident_consistent(prior, &mut now, &mut file, len));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 双方都有文件索引：只认索引，不读文件头
    #[test]
    fn strong_identity_wins_without_reading_head() {
        let dir = scratch("strong");
        let path = dir.join("wire.jsonl");
        std::fs::write(&path, "whatever\n").unwrap();
        let (mut now, mut file, len) = ident_now(&path);
        let prior = FileIdent {
            index: Some(7),
            volume: Some(3),
            head: Some(1),
            head_len: Some(1),
        };
        now.index = Some(7);
        now.volume = Some(3);
        assert!(ident_consistent(prior, &mut now, &mut file, len));
        assert_eq!(now.head, None, "强身份一致时不读文件头");
        now.index = Some(8);
        assert!(!ident_consistent(prior, &mut now, &mut file, len));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
