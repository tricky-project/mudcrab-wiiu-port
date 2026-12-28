//! Test fixture: copies records of a few types from a plugin into a records table, stored as
//! Mudcrab's converter stores them (for testing the dialogue packer on real data).
use rusqlite::{params, Connection};
use shared::records::{ArchivedRecordData, ArchivedSubRecord};

fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let esm = std::fs::read(args.next().expect("plugin")).unwrap();
    let db = Connection::open(args.next().expect("database")).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS records (form_id INTEGER PRIMARY KEY, record_type TEXT NOT NULL, cell_id INTEGER, worldspace_id INTEGER, load_order INTEGER NOT NULL, data BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS formid_map (form_id INTEGER PRIMARY KEY, plugin_name TEXT NOT NULL, internal_id INTEGER NOT NULL, record_type TEXT NOT NULL);",
    )
    .unwrap();
    let want = ["NPC_", "FLST", "GLOB", "VTYP", "FACT", "CELL", "LCTN", "RACE", "CLAS", "ARMO", "ARMA", "OTFT", "LVLI", "LVLN", "WEAP", "KYWD", "ALCH", "MISC", "INGR", "BOOK", "MGEF", "STAT", "SLGM", "FURN", "CONT", "LGTM", "HDPT", "TXST", "CLFM"];
    let tx = db.unchecked_transaction().unwrap();
    let mut o = 0usize;
    let mut n = 0;
    while o + 24 <= esm.len() {
        let typ = std::str::from_utf8(&esm[o..o + 4]).unwrap_or("????").to_string();
        let size = le32(&esm, o + 4) as usize;
        if typ == "GRUP" {
            o += 24;
            continue;
        }
        let flags = le32(&esm, o + 8);
        let id = le32(&esm, o + 12);
        let raw = &esm[o + 24..o + 24 + size];
        o += 24 + size;
        if !want.contains(&typ.as_str()) {
            continue;
        }
        let body = if flags & 0x40000 != 0 { miniz_oxide::inflate::decompress_to_vec_zlib(&raw[4..]).unwrap() } else { raw.to_vec() };
        let mut subs = Vec::new();
        let mut q = 0;
        let mut big = None;
        while q + 6 <= body.len() {
            let tag: [u8; 4] = body[q..q + 4].try_into().unwrap();
            let mut len = u16::from_le_bytes([body[q + 4], body[q + 5]]) as usize;
            if &tag == b"XXXX" {
                big = Some(le32(&body, q + 6) as usize);
                q += 6 + len;
                continue;
            }
            if let Some(b) = big.take() {
                len = b;
            }
            subs.push(ArchivedSubRecord { tag, data: body[q + 6..q + 6 + len].to_vec() });
            q += 6 + len;
        }
        let data = rkyv::to_bytes::<rkyv::rancor::Error>(&ArchivedRecordData { subrecords: subs }).unwrap();
        tx.execute("INSERT OR REPLACE INTO records VALUES (?1, ?2, NULL, NULL, 0, ?3)", params![id as i64, typ, data.to_vec()]).unwrap();
        tx.execute("INSERT OR REPLACE INTO formid_map VALUES (?1, 'Skyrim.esm', ?2, ?3)", params![id as i64, (id & 0xFFFFFF) as i64, typ]).unwrap();
        n += 1;
    }
    tx.commit().unwrap();
    println!("{n} records written");
}
