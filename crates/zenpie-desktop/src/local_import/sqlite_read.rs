//! Pure-Rust, zero-C read-only SQLite3 key-value table reader.
//!
//! Supports standard SQLite Format 3 databases (Table B-Trees `0x05`/`0x0D` and
//! `WITHOUT ROWID` Index B-Trees `0x02`/`0x0A`), multi-page overflow chains, and
//! uncheckpointed WAL (`-wal`) frames without linking `libsqlite3-sys`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
mod ddl;
use self::ddl::parse_create_table_columns;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const WAL_MAGIC_LE: u32 = 0x377f_0682;
const WAL_MAGIC_BE: u32 = 0x377f_0683;
const WAL_FORMAT_VERSION: u32 = 3_007_000;
const MAX_BTREE_DEPTH: usize = 64;
const MAX_OVERFLOW_PAGES: usize = 4_096;

/// Read-only query targeting a single key-value table inside a SQLite3 database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SqliteKvQuery<'a> {
    pub(super) table: &'a str,
    pub(super) key_column: &'a str,
    pub(super) value_column: &'a str,
    pub(super) keys: &'a [String],
    pub(super) max_db_bytes: u64,
    pub(super) max_value_bytes: usize,
}

#[derive(Debug, Clone, PartialEq)]
enum CellValue {
    Null,
    Int(i64),
    Text(String),
    Blob(Vec<u8>),
    Float,
}

impl CellValue {
    fn as_text(&self) -> Option<String> {
        match self {
            Self::Text(s) => Some(s.clone()),
            Self::Blob(b) => std::str::from_utf8(b).ok().map(str::to_string),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }
}

struct SqliteImage {
    db: Vec<u8>,
    wal: Vec<u8>,
    wal_pages: HashMap<u32, usize>,
    page_size: usize,
    usable_size: usize,
    text_encoding: u32,
}

impl SqliteImage {
    fn open(path: &Path, max_db_bytes: u64) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|e| format!("无法访问数据库文件：{e}"))?;
        if !meta.is_file() {
            return Err("目标路径不是普通文件".into());
        }
        if meta.len() < 100 {
            return Err("SQLite 文件过小或尚未初始化".into());
        }
        if meta.len() > max_db_bytes {
            return Err(format!("SQLite 文件体积超过上限（{} 字节）", max_db_bytes));
        }

        let db = fs::read(path).map_err(|e| format!("读取数据库文件失败：{e}"))?;
        if db.len() < 100 || &db[..16] != SQLITE_MAGIC {
            return Err("文件不是有效的 SQLite 3 数据库".into());
        }

        let raw_ps = u16::from_be_bytes([db[16], db[17]]);
        let page_size = if raw_ps == 1 {
            65_536
        } else {
            usize::from(raw_ps)
        };
        if !(512..=65_536).contains(&page_size) || !page_size.is_power_of_two() {
            return Err(format!("SQLite 页大小无效：{page_size}"));
        }
        let reserved = usize::from(db[20]);
        let usable_size = page_size
            .checked_sub(reserved)
            .filter(|&u| u >= 480)
            .ok_or_else(|| "SQLite 页保留区设置无效".to_string())?;
        let text_encoding = u32::from_be_bytes([db[56], db[57], db[58], db[59]]);

        let wal_path = sidecar_path(path, "-wal");
        let (wal, wal_pages) = match fs::metadata(&wal_path) {
            Ok(wm) if wm.is_file() && wm.len() >= 32 && wm.len() <= max_db_bytes => {
                match fs::read(&wal_path) {
                    Ok(bytes) => {
                        let pages = parse_wal_frames(&bytes, page_size);
                        (bytes, pages)
                    }
                    Err(_) => (Vec::new(), HashMap::new()),
                }
            }
            _ => (Vec::new(), HashMap::new()),
        };

        Ok(Self {
            db,
            wal,
            wal_pages,
            page_size,
            usable_size,
            text_encoding,
        })
    }

    fn page(&self, page_no: u32) -> Result<&[u8], String> {
        if page_no == 0 {
            return Err("无效的 SQLite 页号 0".into());
        }
        if let Some(&wal_off) = self.wal_pages.get(&page_no) {
            let end = wal_off
                .checked_add(self.page_size)
                .ok_or_else(|| "WAL 偏移溢出".to_string())?;
            return self
                .wal
                .get(wal_off..end)
                .ok_or_else(|| "WAL 页越界".to_string());
        }
        let start = (page_no as usize - 1)
            .checked_mul(self.page_size)
            .ok_or_else(|| "SQLite 页偏移溢出".to_string())?;
        let end = start
            .checked_add(self.page_size)
            .ok_or_else(|| "SQLite 页偏移溢出".to_string())?;
        self.db
            .get(start..end)
            .ok_or_else(|| format!("SQLite 页 {page_no} 超出文件长度"))
    }

    fn scan_btree(
        &self,
        root_page: u32,
        max_payload_bytes: usize,
        on_row: &mut impl FnMut(Option<i64>, Vec<CellValue>) -> Result<ControlFlow<()>, String>,
    ) -> Result<(), String> {
        let mut visited = BTreeSet::new();
        let _ = self.visit_page(root_page, 0, max_payload_bytes, &mut visited, on_row)?;
        Ok(())
    }

    fn visit_page(
        &self,
        page_no: u32,
        depth: usize,
        max_payload_bytes: usize,
        visited: &mut BTreeSet<u32>,
        on_row: &mut impl FnMut(Option<i64>, Vec<CellValue>) -> Result<ControlFlow<()>, String>,
    ) -> Result<ControlFlow<()>, String> {
        if depth > MAX_BTREE_DEPTH {
            return Err("SQLite B-Tree 深度超过安全上限".into());
        }
        if !visited.insert(page_no) {
            return Err(format!("SQLite B-Tree 检测到环路（页 {page_no}）"));
        }

        let page = self.page(page_no)?;
        let hdr_off = if page_no == 1 { 100 } else { 0 };
        let hdr = page
            .get(hdr_off..)
            .ok_or_else(|| format!("SQLite 页 {page_no} 头截断"))?;
        if hdr.len() < 8 {
            return Err(format!("SQLite 页 {page_no} B-Tree 头不完整"));
        }

        let page_type = hdr[0];
        let cell_count = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));

        match page_type {
            // Interior table B-Tree
            0x05 => {
                if hdr.len() < 12 {
                    return Err("Interior table 页头不完整".into());
                }
                let right_child = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
                let ptr_start = hdr_off + 12;
                let mut children = Vec::with_capacity(cell_count + 1);
                for i in 0..cell_count {
                    let cell_off = read_cell_pointer(page, ptr_start, i)?;
                    let cell = page
                        .get(cell_off..cell_off + 4)
                        .ok_or_else(|| "Interior table cell 截断".to_string())?;
                    children.push(u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]));
                }
                children.push(right_child);
                for child in children {
                    if self
                        .visit_page(child, depth + 1, max_payload_bytes, visited, on_row)?
                        .is_break()
                    {
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            // Leaf table B-Tree
            0x0D => {
                let ptr_start = hdr_off + 8;
                for i in 0..cell_count {
                    let cell_off = read_cell_pointer(page, ptr_start, i)?;
                    let cell = page
                        .get(cell_off..)
                        .ok_or_else(|| "Leaf table cell 偏移越界".to_string())?;
                    let (payload_len_u64, n1) = read_varint(cell)?;
                    let (rowid_u64, n2) = read_varint(
                        cell.get(n1..)
                            .ok_or_else(|| "Leaf table rowid 截断".to_string())?,
                    )?;
                    let payload_len = usize::try_from(payload_len_u64)
                        .map_err(|_| "SQLite 记录长度溢出".to_string())?;
                    if payload_len > max_payload_bytes {
                        continue;
                    }
                    let rest = cell
                        .get(n1 + n2..)
                        .ok_or_else(|| "Leaf table payload 截断".to_string())?;
                    let payload = self.read_payload(rest, payload_len, true)?;
                    let fields = parse_record(&payload, self.text_encoding)?;
                    if on_row(Some(rowid_u64 as i64), fields)?.is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            // Interior index B-Tree (used by WITHOUT ROWID tables)
            0x02 => {
                if hdr.len() < 12 {
                    return Err("Interior index 页头不完整".into());
                }
                let right_child = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
                let ptr_start = hdr_off + 12;
                for i in 0..cell_count {
                    let cell_off = read_cell_pointer(page, ptr_start, i)?;
                    let cell = page
                        .get(cell_off..)
                        .ok_or_else(|| "Interior index cell 越界".to_string())?;
                    if cell.len() < 4 {
                        return Err("Interior index cell 截断".into());
                    }
                    let left_child = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);
                    if self
                        .visit_page(left_child, depth + 1, max_payload_bytes, visited, on_row)?
                        .is_break()
                    {
                        return Ok(ControlFlow::Break(()));
                    }

                    let (payload_len_u64, n1) = read_varint(&cell[4..])?;
                    let payload_len = usize::try_from(payload_len_u64)
                        .map_err(|_| "SQLite 索引记录长度溢出".to_string())?;
                    if payload_len <= max_payload_bytes {
                        let rest = cell
                            .get(4 + n1..)
                            .ok_or_else(|| "Interior index payload 截断".to_string())?;
                        let payload = self.read_payload(rest, payload_len, false)?;
                        let fields = parse_record(&payload, self.text_encoding)?;
                        if on_row(None, fields)?.is_break() {
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                }
                if self
                    .visit_page(right_child, depth + 1, max_payload_bytes, visited, on_row)?
                    .is_break()
                {
                    return Ok(ControlFlow::Break(()));
                }
            }
            // Leaf index B-Tree (used by WITHOUT ROWID tables)
            0x0A => {
                let ptr_start = hdr_off + 8;
                for i in 0..cell_count {
                    let cell_off = read_cell_pointer(page, ptr_start, i)?;
                    let cell = page
                        .get(cell_off..)
                        .ok_or_else(|| "Leaf index cell 偏移越界".to_string())?;
                    let (payload_len_u64, n1) = read_varint(cell)?;
                    let payload_len = usize::try_from(payload_len_u64)
                        .map_err(|_| "SQLite 索引记录长度溢出".to_string())?;
                    if payload_len > max_payload_bytes {
                        continue;
                    }
                    let rest = cell
                        .get(n1..)
                        .ok_or_else(|| "Leaf index payload 截断".to_string())?;
                    let payload = self.read_payload(rest, payload_len, false)?;
                    let fields = parse_record(&payload, self.text_encoding)?;
                    if on_row(None, fields)?.is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            other => {
                return Err(format!(
                    "不支持的 SQLite B-Tree 页类型：0x{other:02x}（页 {page_no}）"
                ));
            }
        }

        Ok(ControlFlow::Continue(()))
    }

    fn read_payload(
        &self,
        local_slice: &[u8],
        payload_len: usize,
        is_table_leaf: bool,
    ) -> Result<Vec<u8>, String> {
        let u = self.usable_size;
        let x = if is_table_leaf {
            u - 35
        } else {
            ((u - 12) * 64 / 255) - 23
        };
        if payload_len <= x {
            return local_slice
                .get(..payload_len)
                .map(|s| s.to_vec())
                .ok_or_else(|| "SQLite 本地记录字节截断".to_string());
        }

        let m = ((u - 12) * 32 / 255) - 23;
        let k = m + ((payload_len - m) % (u - 4));
        let local_len = if k <= x { k } else { m };
        let local = local_slice
            .get(..local_len)
            .ok_or_else(|| "SQLite 溢出记录本地前缀截断".to_string())?;
        let ptr_bytes = local_slice
            .get(local_len..local_len + 4)
            .ok_or_else(|| "SQLite 溢出页指针截断".to_string())?;

        let mut out = Vec::with_capacity(payload_len);
        out.extend_from_slice(local);

        let mut next_page =
            u32::from_be_bytes([ptr_bytes[0], ptr_bytes[1], ptr_bytes[2], ptr_bytes[3]]);
        let mut seen = BTreeSet::new();
        let chunk_cap = u - 4;
        while out.len() < payload_len {
            if next_page == 0 {
                return Err("SQLite 溢出页链提前终止".into());
            }
            if seen.len() >= MAX_OVERFLOW_PAGES || !seen.insert(next_page) {
                return Err("SQLite 溢出页链异常或存在环路".into());
            }
            let ov = self.page(next_page)?;
            let next = u32::from_be_bytes([ov[0], ov[1], ov[2], ov[3]]);
            let take = (payload_len - out.len()).min(chunk_cap);
            let data = ov
                .get(4..4 + take)
                .ok_or_else(|| "SQLite 溢出页数据截断".to_string())?;
            out.extend_from_slice(data);
            next_page = next;
        }
        Ok(out)
    }
}

fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = db_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn wal_checksum(data: &[u8], init: (u32, u32), big_endian: bool) -> (u32, u32) {
    let (mut s0, mut s1) = init;
    for chunk in data.as_chunks::<8>().0 {
        let x0 = if big_endian {
            u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        } else {
            u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        };
        let x1 = if big_endian {
            u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
        } else {
            u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

fn parse_wal_frames(wal: &[u8], page_size: usize) -> HashMap<u32, usize> {
    if wal.len() < 32 {
        return HashMap::new();
    }
    let magic = u32::from_be_bytes([wal[0], wal[1], wal[2], wal[3]]);
    let big_endian = match magic {
        WAL_MAGIC_LE => false,
        WAL_MAGIC_BE => true,
        _ => return HashMap::new(),
    };
    let version = u32::from_be_bytes([wal[4], wal[5], wal[6], wal[7]]);
    let wal_page_size = u32::from_be_bytes([wal[8], wal[9], wal[10], wal[11]]) as usize;
    if version != WAL_FORMAT_VERSION || wal_page_size != page_size {
        return HashMap::new();
    }
    let salt1 = u32::from_be_bytes([wal[16], wal[17], wal[18], wal[19]]);
    let salt2 = u32::from_be_bytes([wal[20], wal[21], wal[22], wal[23]]);
    let hdr_cksum = (
        u32::from_be_bytes([wal[24], wal[25], wal[26], wal[27]]),
        u32::from_be_bytes([wal[28], wal[29], wal[30], wal[31]]),
    );

    let mut running = wal_checksum(&wal[..24], (0, 0), big_endian);
    if running != hdr_cksum {
        return HashMap::new();
    }

    let frame_len = match 24usize.checked_add(page_size) {
        Some(n) => n,
        None => return HashMap::new(),
    };
    let mut committed = HashMap::new();
    let mut pending: Vec<(u32, usize)> = Vec::new();
    let mut off: usize = 32;

    while let Some(end) = off.checked_add(frame_len)
        && end <= wal.len()
    {
        let fh = &wal[off..off + 24];
        let page_data = &wal[off + 24..end];
        let page_no = u32::from_be_bytes([fh[0], fh[1], fh[2], fh[3]]);
        let db_size = u32::from_be_bytes([fh[4], fh[5], fh[6], fh[7]]);
        let fs1 = u32::from_be_bytes([fh[8], fh[9], fh[10], fh[11]]);
        let fs2 = u32::from_be_bytes([fh[12], fh[13], fh[14], fh[15]]);
        let expected = (
            u32::from_be_bytes([fh[16], fh[17], fh[18], fh[19]]),
            u32::from_be_bytes([fh[20], fh[21], fh[22], fh[23]]),
        );

        if page_no == 0 || fs1 != salt1 || fs2 != salt2 {
            break;
        }
        running = wal_checksum(&fh[..8], running, big_endian);
        running = wal_checksum(page_data, running, big_endian);
        if running != expected {
            break;
        }

        pending.push((page_no, off + 24));
        if db_size > 0 {
            for (pno, page_off) in pending.drain(..) {
                committed.insert(pno, page_off);
            }
        }
        off = end;
    }

    committed
}

fn read_cell_pointer(page: &[u8], ptr_start: usize, idx: usize) -> Result<usize, String> {
    let off = ptr_start
        .checked_add(idx * 2)
        .ok_or_else(|| "SQLite cell 指针偏移溢出".to_string())?;
    let bytes = page
        .get(off..off + 2)
        .ok_or_else(|| "SQLite cell 指针数组截断".to_string())?;
    Ok(usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
}

fn read_varint(buf: &[u8]) -> Result<(u64, usize), String> {
    let mut val: u64 = 0;
    for (i, &b) in buf.iter().take(8).enumerate() {
        val = (val << 7) | u64::from(b & 0x7f);
        if (b & 0x80) == 0 {
            return Ok((val, i + 1));
        }
    }
    let ninth = *buf.get(8).ok_or_else(|| "SQLite varint 截断".to_string())?;
    val = (val << 8) | u64::from(ninth);
    Ok((val, 9))
}

fn decode_text(bytes: &[u8], encoding: u32) -> String {
    match encoding {
        2 => {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        3 => {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn sign_extend_be(bytes: &[u8]) -> i64 {
    let negative = bytes.first().is_some_and(|&b| (b & 0x80) != 0);
    let mut acc: i64 = if negative { -1 } else { 0 };
    for &b in bytes {
        acc = (acc << 8) | i64::from(b);
    }
    acc
}

fn parse_record(payload: &[u8], text_encoding: u32) -> Result<Vec<CellValue>, String> {
    let (hdr_len_u64, hdr_start) = read_varint(payload)?;
    let hdr_len = usize::try_from(hdr_len_u64).map_err(|_| "SQLite 记录头长度溢出".to_string())?;
    if hdr_len < hdr_start || hdr_len > payload.len() {
        return Err("SQLite 记录头长度非法".into());
    }

    let mut serials = Vec::new();
    let mut pos = hdr_start;
    while pos < hdr_len {
        let (st, n) = read_varint(&payload[pos..hdr_len])?;
        serials.push(st);
        pos += n;
    }

    let mut values = Vec::with_capacity(serials.len());
    let mut data_pos = hdr_len;
    for st in serials {
        match st {
            0 => values.push(CellValue::Null),
            1 => {
                let b = *payload
                    .get(data_pos)
                    .ok_or_else(|| "SQLite i8 字段截断".to_string())?;
                data_pos += 1;
                values.push(CellValue::Int(i64::from(b as i8)));
            }
            2 => {
                let s = payload
                    .get(data_pos..data_pos + 2)
                    .ok_or_else(|| "SQLite i16 字段截断".to_string())?;
                data_pos += 2;
                values.push(CellValue::Int(sign_extend_be(s)));
            }
            3 => {
                let s = payload
                    .get(data_pos..data_pos + 3)
                    .ok_or_else(|| "SQLite i24 字段截断".to_string())?;
                data_pos += 3;
                values.push(CellValue::Int(sign_extend_be(s)));
            }
            4 => {
                let s = payload
                    .get(data_pos..data_pos + 4)
                    .ok_or_else(|| "SQLite i32 字段截断".to_string())?;
                data_pos += 4;
                values.push(CellValue::Int(sign_extend_be(s)));
            }
            5 => {
                let s = payload
                    .get(data_pos..data_pos + 6)
                    .ok_or_else(|| "SQLite i48 字段截断".to_string())?;
                data_pos += 6;
                values.push(CellValue::Int(sign_extend_be(s)));
            }
            6 => {
                let s = payload
                    .get(data_pos..data_pos + 8)
                    .ok_or_else(|| "SQLite i64 字段截断".to_string())?;
                data_pos += 8;
                values.push(CellValue::Int(sign_extend_be(s)));
            }
            7 => {
                if data_pos + 8 > payload.len() {
                    return Err("SQLite f64 字段截断".into());
                }
                data_pos += 8;
                values.push(CellValue::Float);
            }
            8 => values.push(CellValue::Int(0)),
            9 => values.push(CellValue::Int(1)),
            10 | 11 => return Err(format!("不支持的 SQLite 保留类型：{st}")),
            n if n >= 12 && n % 2 == 0 => {
                let len = usize::try_from((n - 12) / 2)
                    .map_err(|_| "SQLite BLOB 长度溢出".to_string())?;
                let s = payload
                    .get(data_pos..data_pos + len)
                    .ok_or_else(|| "SQLite BLOB 字段截断".to_string())?;
                data_pos += len;
                values.push(CellValue::Blob(s.to_vec()));
            }
            n => {
                let len = usize::try_from((n - 13) / 2)
                    .map_err(|_| "SQLite TEXT 长度溢出".to_string())?;
                let s = payload
                    .get(data_pos..data_pos + len)
                    .ok_or_else(|| "SQLite TEXT 字段截断".to_string())?;
                data_pos += len;
                values.push(CellValue::Text(decode_text(s, text_encoding)));
            }
        }
    }

    Ok(values)
}

/// Read selected `(key, value)` entries from a table in a local SQLite3 database.
pub(super) fn read_sqlite_kv(
    db_path: &Path,
    query: &SqliteKvQuery<'_>,
) -> Result<BTreeMap<String, String>, String> {
    for _ in 0..3 {
        let before = DbSnapshot::capture(db_path)?;
        let found = read_sqlite_kv_once(db_path, query)?;
        if before == DbSnapshot::capture(db_path)? {
            return Ok(found);
        }
    }
    Err("数据库在读取期间持续变化，请稍后重试".into())
}

#[derive(Debug, PartialEq, Eq)]
struct DbSnapshot {
    len: u64,
    modified: Option<std::time::SystemTime>,
    change_counter: [u8; 4],
    wal_len: Option<u64>,
    wal_modified: Option<std::time::SystemTime>,
    journal_len: Option<u64>,
    journal_modified: Option<std::time::SystemTime>,
}

impl DbSnapshot {
    fn capture(db_path: &Path) -> Result<Self, String> {
        let meta = fs::metadata(db_path).map_err(|e| format!("无法访问 SQLite 数据库：{e}"))?;
        let mut header = [0u8; 28];
        fs::File::open(db_path)
            .and_then(|mut f| f.read_exact(&mut header))
            .map_err(|e| format!("读取 SQLite 头失败：{e}"))?;
        let sidecar = |suffix: &str| {
            let meta = fs::metadata(sidecar_path(db_path, suffix)).ok();
            (
                meta.as_ref().map(fs::Metadata::len),
                meta.and_then(|m| m.modified().ok()),
            )
        };
        let (wal_len, wal_modified) = sidecar("-wal");
        let (journal_len, journal_modified) = sidecar("-journal");
        Ok(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            change_counter: [header[24], header[25], header[26], header[27]],
            wal_len,
            wal_modified,
            journal_len,
            journal_modified,
        })
    }
}

fn read_sqlite_kv_once(
    db_path: &Path,
    query: &SqliteKvQuery<'_>,
) -> Result<BTreeMap<String, String>, String> {
    if query.keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let image = SqliteImage::open(db_path, query.max_db_bytes)?;

    // 1. Locate target table root page and DDL from sqlite_master (page 1).
    let mut target_root: Option<u32> = None;
    let mut target_sql: Option<String> = None;
    image.scan_btree(1, 256 * 1024, &mut |_rowid, fields| {
        if fields.len() >= 5
            && fields[0].as_text().as_deref() == Some("table")
            && fields[1]
                .as_text()
                .is_some_and(|n| n.eq_ignore_ascii_case(query.table))
        {
            if let Some(rp) = fields[3].as_i64().and_then(|n| u32::try_from(n).ok()) {
                target_root = Some(rp);
            }
            target_sql = fields[4].as_text();
        }
        Ok(ControlFlow::Continue(()))
    })?;

    let root_page = target_root
        .filter(|&p| p > 0)
        .ok_or_else(|| format!("数据库中未找到表 `{}`", query.table))?;
    let ddl = target_sql.ok_or_else(|| format!("表 `{}` 缺少建表定义", query.table))?;
    let parsed = parse_create_table_columns(&ddl)?;

    // For WITHOUT ROWID tables, SQLite orders primary-key columns first in the index B-Tree,
    // followed by the remaining columns in declaration order.
    let physical_cols: Vec<String> = if parsed.without_rowid && !parsed.primary_key_cols.is_empty()
    {
        let mut cols = parsed.primary_key_cols.clone();
        for name in &parsed.names {
            if !cols.iter().any(|c| c.eq_ignore_ascii_case(name)) {
                cols.push(name.clone());
            }
        }
        cols
    } else {
        parsed.names
    };

    let key_idx = physical_cols
        .iter()
        .position(|c| c.eq_ignore_ascii_case(query.key_column))
        .ok_or_else(|| format!("表 `{}` 中未找到键列 `{}`", query.table, query.key_column))?;
    let val_idx = physical_cols
        .iter()
        .position(|c| c.eq_ignore_ascii_case(query.value_column))
        .ok_or_else(|| format!("表 `{}` 中未找到值列 `{}`", query.table, query.value_column))?;

    let wanted: BTreeSet<&str> = query.keys.iter().map(String::as_str).collect();
    let max_record_bytes = query.max_value_bytes.saturating_add(4_096);
    let mut found = BTreeMap::new();

    image.scan_btree(root_page, max_record_bytes, &mut |_rowid, fields| {
        if found.len() == wanted.len() {
            return Ok(ControlFlow::Break(()));
        }
        let Some(k) = fields.get(key_idx).and_then(CellValue::as_text) else {
            return Ok(ControlFlow::Continue(()));
        };
        if !wanted.contains(k.as_str()) {
            return Ok(ControlFlow::Continue(()));
        }
        if let Some(v) = fields.get(val_idx).and_then(CellValue::as_text)
            && v.len() <= query.max_value_bytes
        {
            found.insert(k, v);
        }
        Ok(if found.len() == wanted.len() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        })
    })?;

    Ok(found)
}

#[cfg(test)]
mod tests;
