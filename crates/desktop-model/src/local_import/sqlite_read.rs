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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteKvQuery<'a> {
    pub table: &'a str,
    pub key_column: &'a str,
    pub value_column: &'a str,
    pub keys: &'a [String],
    pub max_db_bytes: u64,
    pub max_value_bytes: usize,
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

fn u32_be(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn u32_endian(buf: &[u8], off: usize, big_endian: bool) -> u32 {
    let b = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
    if big_endian {
        u32::from_be_bytes(b)
    } else {
        u32::from_le_bytes(b)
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
            return Err(format!("SQLite 文件体积超过上限（{max_db_bytes} 字节）"));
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
        let usable_size = page_size
            .checked_sub(usize::from(db[20]))
            .filter(|&u| u >= 480)
            .ok_or_else(|| "SQLite 页保留区设置无效".to_string())?;
        let text_encoding = u32_be(&db, 56);
        let wal_path = sidecar_path(path, "-wal");
        let (wal, wal_pages) = match fs::metadata(&wal_path) {
            Ok(wm) if wm.is_file() && wm.len() >= 32 && wm.len() <= max_db_bytes => {
                fs::read(&wal_path).map_or_else(
                    |_| (Vec::new(), HashMap::new()),
                    |bytes| {
                        let pages = parse_wal_frames(&bytes, page_size);
                        (bytes, pages)
                    },
                )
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
        on_row: &mut dyn FnMut(Option<i64>, Vec<CellValue>) -> Result<ControlFlow<()>, String>,
    ) -> Result<(), String> {
        let mut visited = BTreeSet::new();
        let _ = self.visit_page(root_page, 0, max_payload_bytes, &mut visited, on_row)?;
        Ok(())
    }

    fn emit_cell(
        &self,
        rest: &[u8],
        payload_len_u64: u64,
        is_table: bool,
        rowid: Option<i64>,
        max_payload_bytes: usize,
        on_row: &mut dyn FnMut(Option<i64>, Vec<CellValue>) -> Result<ControlFlow<()>, String>,
    ) -> Result<ControlFlow<()>, String> {
        let payload_len =
            usize::try_from(payload_len_u64).map_err(|_| "SQLite 记录长度溢出".to_string())?;
        if payload_len > max_payload_bytes {
            return Ok(ControlFlow::Continue(()));
        }
        let payload = self.read_payload(rest, payload_len, is_table)?;
        on_row(rowid, parse_record(&payload, self.text_encoding)?)
    }

    #[inline(never)]
    fn visit_page(
        &self,
        page_no: u32,
        depth: usize,
        max_payload_bytes: usize,
        visited: &mut BTreeSet<u32>,
        on_row: &mut dyn FnMut(Option<i64>, Vec<CellValue>) -> Result<ControlFlow<()>, String>,
    ) -> Result<ControlFlow<()>, String> {
        if depth > MAX_BTREE_DEPTH {
            return Err("SQLite B-Tree 深度超过安全上限".into());
        }
        if !visited.insert(page_no) {
            return Err(format!("SQLite B-Tree 检测到环路（页 {page_no}）"));
        }
        let page = self.page(page_no)?;
        let hdr_off = usize::from(page_no == 1) * 100;
        let hdr = page
            .get(hdr_off..)
            .ok_or_else(|| format!("SQLite 页 {page_no} 头截断"))?;
        if hdr.len() < 8 {
            return Err(format!("SQLite 页 {page_no} B-Tree 头不完整"));
        }
        let page_type = hdr[0];
        let cell_count = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
        match page_type {
            0x05 => {
                if hdr.len() < 12 {
                    return Err("Interior table 页头不完整".into());
                }
                let ptr_start = hdr_off + 12;
                let mut children = Vec::with_capacity(cell_count + 1);
                for i in 0..cell_count {
                    let off = read_cell_pointer(page, ptr_start, i)?;
                    let cell = page
                        .get(off..off + 4)
                        .ok_or_else(|| "Interior table cell 截断".to_string())?;
                    children.push(u32_be(cell, 0));
                }
                children.push(u32_be(hdr, 8));
                for child in children {
                    if self
                        .visit_page(child, depth + 1, max_payload_bytes, visited, on_row)?
                        .is_break()
                    {
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            0x0D => {
                let ptr_start = hdr_off + 8;
                for i in 0..cell_count {
                    let cell = page
                        .get(read_cell_pointer(page, ptr_start, i)?..)
                        .ok_or_else(|| "Leaf table cell 偏移越界".to_string())?;
                    let (plen, n1) = read_varint(cell)?;
                    let (rowid, n2) = read_varint(
                        cell.get(n1..)
                            .ok_or_else(|| "Leaf table rowid 截断".to_string())?,
                    )?;
                    let rest = cell
                        .get(n1 + n2..)
                        .ok_or_else(|| "Leaf table payload 截断".to_string())?;
                    if self
                        .emit_cell(
                            rest,
                            plen,
                            true,
                            Some(rowid as i64),
                            max_payload_bytes,
                            on_row,
                        )?
                        .is_break()
                    {
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            0x02 => {
                if hdr.len() < 12 {
                    return Err("Interior index 页头不完整".into());
                }
                let right_child = u32_be(hdr, 8);
                let ptr_start = hdr_off + 12;
                for i in 0..cell_count {
                    let cell = page
                        .get(read_cell_pointer(page, ptr_start, i)?..)
                        .ok_or_else(|| "Interior index cell 越界".to_string())?;
                    if cell.len() < 4 {
                        return Err("Interior index cell 截断".into());
                    }
                    let left_child = u32_be(cell, 0);
                    if self
                        .visit_page(left_child, depth + 1, max_payload_bytes, visited, on_row)?
                        .is_break()
                    {
                        return Ok(ControlFlow::Break(()));
                    }
                    let (plen, n1) = read_varint(&cell[4..])?;
                    let rest = cell
                        .get(4 + n1..)
                        .ok_or_else(|| "Interior index payload 截断".to_string())?;
                    if self
                        .emit_cell(rest, plen, false, None, max_payload_bytes, on_row)?
                        .is_break()
                    {
                        return Ok(ControlFlow::Break(()));
                    }
                }
                if self
                    .visit_page(right_child, depth + 1, max_payload_bytes, visited, on_row)?
                    .is_break()
                {
                    return Ok(ControlFlow::Break(()));
                }
            }
            0x0A => {
                let ptr_start = hdr_off + 8;
                for i in 0..cell_count {
                    let cell = page
                        .get(read_cell_pointer(page, ptr_start, i)?..)
                        .ok_or_else(|| "Leaf index cell 偏移越界".to_string())?;
                    let (plen, n1) = read_varint(cell)?;
                    let rest = cell
                        .get(n1..)
                        .ok_or_else(|| "Leaf index payload 截断".to_string())?;
                    if self
                        .emit_cell(rest, plen, false, None, max_payload_bytes, on_row)?
                        .is_break()
                    {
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
                .map(<[u8]>::to_vec)
                .ok_or_else(|| "SQLite 本地记录字节截断".to_string());
        }
        let m = ((u - 12) * 32 / 255) - 23;
        let k = m + ((payload_len - m) % (u - 4));
        let local_len = if k <= x { k } else { m };
        let local = local_slice
            .get(..local_len)
            .ok_or_else(|| "SQLite 溢出记录本地前缀截断".to_string())?;
        let ptr = local_slice
            .get(local_len..local_len + 4)
            .ok_or_else(|| "SQLite 溢出页指针截断".to_string())?;
        let mut out = Vec::with_capacity(payload_len);
        out.extend_from_slice(local);
        let mut next_page = u32_be(ptr, 0);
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
            let take = (payload_len - out.len()).min(chunk_cap);
            out.extend_from_slice(
                ov.get(4..4 + take)
                    .ok_or_else(|| "SQLite 溢出页数据截断".to_string())?,
            );
            next_page = u32_be(ov, 0);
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
        s0 = s0
            .wrapping_add(u32_endian(chunk, 0, big_endian))
            .wrapping_add(s1);
        s1 = s1
            .wrapping_add(u32_endian(chunk, 4, big_endian))
            .wrapping_add(s0);
    }
    (s0, s1)
}

fn parse_wal_frames(wal: &[u8], page_size: usize) -> HashMap<u32, usize> {
    if wal.len() < 32 {
        return HashMap::new();
    }
    let big_endian = match u32_be(wal, 0) {
        WAL_MAGIC_LE => false,
        WAL_MAGIC_BE => true,
        _ => return HashMap::new(),
    };
    if u32_be(wal, 4) != WAL_FORMAT_VERSION || u32_be(wal, 8) as usize != page_size {
        return HashMap::new();
    }
    let (salt1, salt2) = (u32_be(wal, 16), u32_be(wal, 20));
    let mut running = wal_checksum(&wal[..24], (0, 0), big_endian);
    if running != (u32_be(wal, 24), u32_be(wal, 28)) {
        return HashMap::new();
    }
    let Some(frame_len) = 24usize.checked_add(page_size) else {
        return HashMap::new();
    };
    let (mut committed, mut pending, mut off) = (HashMap::new(), Vec::new(), 32usize);
    while let Some(end) = off.checked_add(frame_len)
        && end <= wal.len()
    {
        let (fh, page_data) = (&wal[off..off + 24], &wal[off + 24..end]);
        let (page_no, db_size) = (u32_be(fh, 0), u32_be(fh, 4));
        if page_no == 0 || u32_be(fh, 8) != salt1 || u32_be(fh, 12) != salt2 {
            break;
        }
        running = wal_checksum(
            page_data,
            wal_checksum(&fh[..8], running, big_endian),
            big_endian,
        );
        if running != (u32_be(fh, 16), u32_be(fh, 20)) {
            break;
        }
        pending.push((page_no, off + 24));
        if db_size > 0 {
            committed.extend(pending.drain(..));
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
    let mut val = 0u64;
    for (i, &b) in buf.iter().take(8).enumerate() {
        val = (val << 7) | u64::from(b & 0x7f);
        if (b & 0x80) == 0 {
            return Ok((val, i + 1));
        }
    }
    let ninth = *buf.get(8).ok_or_else(|| "SQLite varint 截断".to_string())?;
    Ok(((val << 8) | u64::from(ninth), 9))
}

fn decode_text(bytes: &[u8], encoding: u32) -> String {
    match encoding {
        2 | 3 => {
            let conv = if encoding == 2 {
                u16::from_le_bytes
            } else {
                u16::from_be_bytes
            };
            let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().copied().map(conv).collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn sign_extend_be(bytes: &[u8]) -> i64 {
    let init = if bytes.first().is_some_and(|&b| (b & 0x80) != 0) {
        -1
    } else {
        0
    };
    bytes.iter().fold(init, |acc, &b| (acc << 8) | i64::from(b))
}

fn parse_record(payload: &[u8], text_encoding: u32) -> Result<Vec<CellValue>, String> {
    let (hdr_len_u64, mut pos) = read_varint(payload)?;
    let hdr_len = usize::try_from(hdr_len_u64).map_err(|_| "SQLite 记录头长度溢出".to_string())?;
    if hdr_len < pos || hdr_len > payload.len() {
        return Err("SQLite 记录头长度非法".into());
    }
    let mut serials = Vec::new();
    while pos < hdr_len {
        let (st, n) = read_varint(&payload[pos..hdr_len])?;
        serials.push(st);
        pos += n;
    }
    let mut values = Vec::with_capacity(serials.len());
    let mut data_pos = hdr_len;
    for st in serials {
        let val = match st {
            0 => CellValue::Null,
            1..=6 => {
                let width = match st {
                    1 => 1,
                    2 => 2,
                    3 => 3,
                    4 => 4,
                    5 => 6,
                    _ => 8,
                };
                let s = payload
                    .get(data_pos..data_pos + width)
                    .ok_or_else(|| "SQLite 整数字段截断".to_string())?;
                data_pos += width;
                CellValue::Int(sign_extend_be(s))
            }
            7 => {
                if data_pos + 8 > payload.len() {
                    return Err("SQLite f64 字段截断".into());
                }
                data_pos += 8;
                CellValue::Float
            }
            8 => CellValue::Int(0),
            9 => CellValue::Int(1),
            10 | 11 => return Err(format!("不支持的 SQLite 保留类型：{st}")),
            n => {
                let is_blob = n % 2 == 0;
                let base = if is_blob { 12 } else { 13 };
                let len = usize::try_from((n - base) / 2)
                    .map_err(|_| "SQLite 字段长度溢出".to_string())?;
                let s = payload
                    .get(data_pos..data_pos + len)
                    .ok_or_else(|| "SQLite 字段截断".to_string())?;
                data_pos += len;
                if is_blob {
                    CellValue::Blob(s.to_vec())
                } else {
                    CellValue::Text(decode_text(s, text_encoding))
                }
            }
        };
        values.push(val);
    }
    Ok(values)
}

pub fn read_sqlite_kv(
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
            let m = fs::metadata(sidecar_path(db_path, suffix)).ok();
            (
                m.as_ref().map(fs::Metadata::len),
                m.and_then(|x| x.modified().ok()),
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
    let (mut target_root, mut target_sql) = (None, None);
    image.scan_btree(1, 256 * 1024, &mut |_rowid, fields| {
        if fields.len() >= 5
            && fields[0].as_text().as_deref() == Some("table")
            && fields[1]
                .as_text()
                .is_some_and(|n| n.eq_ignore_ascii_case(query.table))
        {
            target_root = fields[3].as_i64().and_then(|n| u32::try_from(n).ok());
            target_sql = fields[4].as_text();
        }
        Ok(ControlFlow::Continue(()))
    })?;
    let root_page = target_root
        .filter(|&p| p > 0)
        .ok_or_else(|| format!("数据库中未找到表 `{}`", query.table))?;
    let parsed = parse_create_table_columns(
        &target_sql.ok_or_else(|| format!("表 `{}` 缺少建表定义", query.table))?,
    )?;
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
    let find_col = |want: &str, label: &str| {
        physical_cols
            .iter()
            .position(|c| c.eq_ignore_ascii_case(want))
            .ok_or_else(|| format!("表 `{}` 中未找到{label} `{want}`", query.table))
    };
    let key_idx = find_col(query.key_column, "键列")?;
    let val_idx = find_col(query.value_column, "值列")?;
    let wanted: BTreeSet<&str> = query.keys.iter().map(String::as_str).collect();
    let mut found = BTreeMap::new();
    image.scan_btree(
        root_page,
        query.max_value_bytes.saturating_add(4_096),
        &mut |_rowid, fields| {
            if found.len() == wanted.len() {
                return Ok(ControlFlow::Break(()));
            }
            let Some(k) = fields.get(key_idx).and_then(CellValue::as_text) else {
                return Ok(ControlFlow::Continue(()));
            };
            if wanted.contains(k.as_str())
                && let Some(v) = fields.get(val_idx).and_then(CellValue::as_text)
                && v.len() <= query.max_value_bytes
            {
                found.insert(k, v);
            }
            Ok(if found.len() == wanted.len() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            })
        },
    )?;
    Ok(found)
}
