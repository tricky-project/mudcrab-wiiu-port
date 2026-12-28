//! Skyrim's raw records as Mudcrab's converter stores them (`records.data`: every subrecord,
//! decompressed), for the details its tables leave out: NPC appearance, outfits, armour, races.

use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;
use std::rc::Rc;

pub struct Record {
    pub kind: String,
    pub subs: Vec<([u8; 4], Vec<u8>)>,
}

impl Record {
    pub fn first(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        self.subs.iter().find(|(t, _)| t == tag).map(|(_, d)| d.as_slice())
    }
    pub fn all<'a>(&'a self, tag: &'a [u8; 4]) -> impl Iterator<Item = &'a [u8]> + 'a {
        self.subs.iter().filter(move |(t, _)| t == tag).map(|(_, d)| d.as_slice())
    }
    pub fn form(&self, tag: &[u8; 4]) -> Option<u32> {
        self.first(tag).filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())).filter(|&v| v != 0)
    }
    pub fn zstring(&self, tag: &[u8; 4]) -> Option<String> {
        let d = self.first(tag)?;
        let end = d.iter().position(|&b| b == 0).unwrap_or(d.len());
        let s = String::from_utf8_lossy(&d[..end]).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
    pub fn f32(&self, tag: &[u8; 4]) -> Option<f32> {
        self.first(tag).filter(|d| d.len() >= 4).map(|d| f32::from_le_bytes(d[..4].try_into().unwrap()))
    }
}

pub struct Records<'a> {
    db: &'a Connection,
    cache: HashMap<u32, Option<Rc<Record>>>,
    has_map: bool,
}

impl<'a> Records<'a> {
    pub fn new(db: &'a Connection) -> Result<Self, String> {
        let tables: i64 = db
            .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'records'", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if tables == 0 {
            return Err("the world database has no raw records table (convert again with a current Mudcrab)".into());
        }
        let has_map: i64 = db
            .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'formid_map'", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        Ok(Records { db, cache: HashMap::new(), has_map: has_map > 0 })
    }

    pub fn get(&mut self, id: u32) -> Option<Rc<Record>> {
        if let Some(r) = self.cache.get(&id) {
            return r.clone();
        }
        let row: Option<(String, Vec<u8>)> = self
            .db
            .query_row("SELECT record_type, data FROM records WHERE form_id = ?1", [id as i64], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .ok()
            .flatten();
        let rec = row.and_then(|(kind, data)| {
            let mut aligned = rkyv::util::AlignedVec::<16>::with_capacity(data.len());
            aligned.extend_from_slice(&data);
            let parsed = rkyv::from_bytes::<shared::records::ArchivedRecordData, rkyv::rancor::Error>(&aligned).ok()?;
            Some(Rc::new(Record { kind, subs: parsed.subrecords.into_iter().map(|s| (s.tag, s.data)).collect() }))
        });
        self.cache.insert(id, rec.clone());
        rec
    }

    /// The plugin a form comes from and its id within that plugin (for FaceGen file names).
    pub fn origin(&self, id: u32) -> (String, u32) {
        if self.has_map {
            let row: Option<(String, i64)> = self
                .db
                .query_row("SELECT plugin_name, internal_id FROM formid_map WHERE form_id = ?1", [id as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .ok()
                .flatten();
            if let Some((plugin, internal)) = row {
                return (plugin.to_ascii_lowercase(), internal as u32 & 0x00FF_FFFF);
            }
        }
        let plugin = match id >> 24 {
            0 => "skyrim.esm",
            1 => "update.esm",
            2 => "dawnguard.esm",
            3 => "hearthfires.esm",
            4 => "dragonborn.esm",
            _ => "skyrim.esm",
        };
        (plugin.to_string(), id & 0x00FF_FFFF)
    }
}
