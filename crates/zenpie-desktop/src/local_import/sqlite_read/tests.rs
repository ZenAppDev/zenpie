use super::*;
use std::process::Command;

fn encode_varint(mut v: u64) -> Vec<u8> {
    let mut bytes = [0u8; 9];
    let mut len = 0;
    if v <= 0x7f {
        return vec![v as u8];
    }
    if (v & 0xff00_0000_0000_0000) != 0 {
        bytes[8] = (v & 0xff) as u8;
        v >>= 8;
        for i in (0..8).rev() {
            bytes[i] = ((v & 0x7f) as u8) | 0x80;
            v >>= 7;
        }
        return bytes.to_vec();
    }
    let mut tmp = [0u8; 8];
    while v > 0 {
        tmp[len] = (v & 0x7f) as u8;
        v >>= 7;
        len += 1;
    }
    let mut out = Vec::with_capacity(len);
    for i in (0..len).rev() {
        let b = tmp[i] | if i > 0 { 0x80 } else { 0 };
        out.push(b);
    }
    out
}

fn build_record(cols: &[CellValue]) -> Vec<u8> {
    let mut header_types = Vec::new();
    let mut body = Vec::new();
    for c in cols {
        match c {
            CellValue::Null => header_types.extend_from_slice(&encode_varint(0)),
            CellValue::Int(0) => header_types.extend_from_slice(&encode_varint(8)),
            CellValue::Int(1) => header_types.extend_from_slice(&encode_varint(9)),
            CellValue::Int(n) => {
                header_types.extend_from_slice(&encode_varint(6));
                body.extend_from_slice(&n.to_be_bytes());
            }
            CellValue::Text(s) => {
                let st = 13 + (s.len() as u64) * 2;
                header_types.extend_from_slice(&encode_varint(st));
                body.extend_from_slice(s.as_bytes());
            }
            CellValue::Blob(b) => {
                let st = 12 + (b.len() as u64) * 2;
                header_types.extend_from_slice(&encode_varint(st));
                body.extend_from_slice(b);
            }
            CellValue::Float => {
                header_types.extend_from_slice(&encode_varint(7));
                body.extend_from_slice(&0.0f64.to_be_bytes());
            }
        }
    }
    let mut hdr_len = header_types.len() + 1;
    loop {
        let enc = encode_varint(hdr_len as u64);
        let actual = enc.len() + header_types.len();
        if actual == hdr_len {
            let mut out = enc;
            out.extend_from_slice(&header_types);
            out.extend_from_slice(&body);
            return out;
        }
        hdr_len = actual;
    }
}

fn build_leaf_table_page(page_size: usize, is_page_one: bool, cells: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut page = vec![0u8; page_size];
    let hdr_off = if is_page_one {
        page[..16].copy_from_slice(SQLITE_MAGIC);
        page[16..18].copy_from_slice(&(page_size as u16).to_be_bytes());
        page[18] = 1;
        page[19] = 1;
        page[20] = 0;
        page[21] = 64;
        page[22] = 32;
        page[23] = 32;
        page[56..60].copy_from_slice(&1u32.to_be_bytes()); // UTF-8
        100
    } else {
        0
    };
    page[hdr_off] = 0x0D;
    page[hdr_off + 3..hdr_off + 5].copy_from_slice(&(cells.len() as u16).to_be_bytes());

    let mut cursor = page_size;
    let ptr_start = hdr_off + 8;
    for (idx, (rowid, payload)) in cells.iter().enumerate() {
        let mut cell = encode_varint(payload.len() as u64);
        cell.extend_from_slice(&encode_varint(*rowid));
        cell.extend_from_slice(payload);
        cursor -= cell.len();
        page[cursor..cursor + cell.len()].copy_from_slice(&cell);
        let p = ptr_start + idx * 2;
        page[p..p + 2].copy_from_slice(&(cursor as u16).to_be_bytes());
    }
    page[hdr_off + 5..hdr_off + 7].copy_from_slice(&(cursor as u16).to_be_bytes());
    page
}

fn build_synthetic_wal(page_size: usize, frames: &[(u32, u32, &[u8])]) -> Vec<u8> {
    let mut wal = vec![0u8; 32];
    wal[0..4].copy_from_slice(&WAL_MAGIC_LE.to_be_bytes());
    wal[4..8].copy_from_slice(&WAL_FORMAT_VERSION.to_be_bytes());
    wal[8..12].copy_from_slice(&(page_size as u32).to_be_bytes());
    let salt1: u32 = 0x1122_3344;
    let salt2: u32 = 0x5566_7788;
    wal[16..20].copy_from_slice(&salt1.to_be_bytes());
    wal[20..24].copy_from_slice(&salt2.to_be_bytes());
    let (h0, h1) = wal_checksum(&wal[..24], (0, 0), false);
    wal[24..28].copy_from_slice(&h0.to_be_bytes());
    wal[28..32].copy_from_slice(&h1.to_be_bytes());

    let mut running = (h0, h1);
    for &(page_no, db_size, data) in frames {
        let mut fh = [0u8; 24];
        fh[0..4].copy_from_slice(&page_no.to_be_bytes());
        fh[4..8].copy_from_slice(&db_size.to_be_bytes());
        fh[8..12].copy_from_slice(&salt1.to_be_bytes());
        fh[12..16].copy_from_slice(&salt2.to_be_bytes());
        running = wal_checksum(&fh[..8], running, false);
        running = wal_checksum(data, running, false);
        fh[16..20].copy_from_slice(&running.0.to_be_bytes());
        fh[20..24].copy_from_slice(&running.1.to_be_bytes());
        wal.extend_from_slice(&fh);
        wal.extend_from_slice(data);
    }
    wal
}

#[test]
fn reads_synthetic_sqlite_with_wal_overlay_and_ignores_uncommitted_tail() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("sample.sqlite3");
    let page_size = 4096;

    let master_rec = build_record(&[
        CellValue::Text("table".into()),
        CellValue::Text("auth_kv".into()),
        CellValue::Text("auth_kv".into()),
        CellValue::Int(2),
        CellValue::Text("CREATE TABLE auth_kv (key TEXT PRIMARY KEY, value TEXT)".into()),
    ]);
    let page1 = build_leaf_table_page(page_size, true, &[(1, master_rec)]);
    let page2_old = build_leaf_table_page(
        page_size,
        false,
        &[
            (
                1,
                build_record(&[
                    CellValue::Text("alpha:token".into()),
                    CellValue::Text(r#"{"access":"old"}"#.into()),
                ]),
            ),
            (
                2,
                build_record(&[
                    CellValue::Text("other:key".into()),
                    CellValue::Text("ignored".into()),
                ]),
            ),
        ],
    );

    let mut db_bytes = Vec::with_capacity(page_size * 2);
    db_bytes.extend_from_slice(&page1);
    db_bytes.extend_from_slice(&page2_old);
    fs::write(&db_path, &db_bytes).expect("write db");

    // WAL overrides page 2 with committed frame, followed by an uncommitted frame that must be ignored.
    let page2_committed = build_leaf_table_page(
        page_size,
        false,
        &[(
            1,
            build_record(&[
                CellValue::Text("alpha:token".into()),
                CellValue::Text(r#"{"access":"from-wal"}"#.into()),
            ]),
        )],
    );
    let page2_uncommitted = build_leaf_table_page(
        page_size,
        false,
        &[(
            1,
            build_record(&[
                CellValue::Text("alpha:token".into()),
                CellValue::Text(r#"{"access":"uncommitted"}"#.into()),
            ]),
        )],
    );
    let wal_bytes = build_synthetic_wal(
        page_size,
        &[(2, 2, &page2_committed), (2, 0, &page2_uncommitted)],
    );
    fs::write(sidecar_path(&db_path, "-wal"), &wal_bytes).expect("write wal");

    let keys = vec!["alpha:token".to_string(), "missing:key".to_string()];
    let got = read_sqlite_kv(
        &db_path,
        &SqliteKvQuery {
            table: "auth_kv",
            key_column: "key",
            value_column: "value",
            keys: &keys,
            max_db_bytes: 1024 * 1024,
            max_value_bytes: 64 * 1024,
        },
    )
    .expect("read sqlite kv");
    assert_eq!(got.len(), 1);
    assert_eq!(
        got.get("alpha:token").map(String::as_str),
        Some(r#"{"access":"from-wal"}"#)
    );
}

#[test]
fn parses_quoted_and_multiline_create_table_ddl() {
    let ddl = r#"
        CREATE TABLE "auth_kv" (
            -- primary key column
            "key" TEXT PRIMARY KEY,
            [value] TEXT NOT NULL,
            updated_at INTEGER DEFAULT (0),
            CONSTRAINT pk_auth CHECK (length("key") > 0)
        )
    "#;
    let parsed = parse_create_table_columns(ddl).expect("parse ddl");
    assert_eq!(parsed.names, vec!["key", "value", "updated_at"]);
    assert!(!parsed.without_rowid);
}

#[test]
fn interop_with_system_sqlite3_wal_overflow_and_multipage_btree() {
    if Command::new("sqlite3").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("interop.sqlite3");
    let large_token = "T".repeat(12_000); // forces multi-page overflow chain on 4096-byte pages
    let mut script = String::from(
        "PRAGMA page_size = 4096;\n\
         PRAGMA journal_mode = WAL;\n\
         PRAGMA wal_autocheckpoint = 0;\n\
         CREATE TABLE auth_kv (key TEXT PRIMARY KEY, value TEXT);\n",
    );
    // Populate 220 rows so the table splits into interior + leaf B-Tree pages.
    for i in 0..220 {
        script.push_str(&format!(
            "INSERT INTO auth_kv (key, value) VALUES ('filler:{i:03}', '{}');\n",
            "x".repeat(120)
        ));
    }
    script.push_str(&format!(
        "INSERT INTO auth_kv (key, value) VALUES ('target:large', '{{\"access\":\"{large_token}\"}}');\n"
    ));
    script.push_str(
        "INSERT INTO auth_kv (key, value) VALUES ('target:reg', '{\"id\":\"id-1\",\"val\":\"v-1\"}');\n",
    );
    script.push_str("INSERT INTO auth_kv (key, value) VALUES ('zz:trailing', 'not-read');\n");

    let status = Command::new("sqlite3")
        .arg(&db_path)
        .arg(&script)
        .status()
        .expect("run sqlite3");
    assert!(status.success(), "sqlite3 setup must succeed");

    // Keep an uncheckpointed WAL update to prove WAL frames take precedence.
    let update_status = Command::new("sqlite3")
        .arg(&db_path)
        .arg("PRAGMA wal_autocheckpoint = 0; UPDATE auth_kv SET value = '{\"id\":\"id-wal\",\"val\":\"v-wal\"}' WHERE key = 'target:reg';")
        .status()
        .expect("run sqlite3 wal update");
    assert!(update_status.success());

    let keys = vec![
        "target:large".to_string(),
        "target:reg".to_string(),
        "filler:150".to_string(),
    ];
    let got = read_sqlite_kv(
        &db_path,
        &SqliteKvQuery {
            table: "auth_kv",
            key_column: "key",
            value_column: "value",
            keys: &keys,
            max_db_bytes: 16 * 1024 * 1024,
            max_value_bytes: 256 * 1024,
        },
    )
    .expect("read real sqlite3 db");
    assert_eq!(
        got.get("target:large").map(String::as_str),
        Some(format!(r#"{{"access":"{large_token}"}}"#).as_str())
    );
    assert_eq!(
        got.get("target:reg").map(String::as_str),
        Some(r#"{"id":"id-wal","val":"v-wal"}"#)
    );
    assert_eq!(got.get("filler:150").map(String::len), Some(120));
}
