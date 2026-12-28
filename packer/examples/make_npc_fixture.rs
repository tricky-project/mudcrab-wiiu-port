//! Test fixture: raw records for a few NPCs (race, naked body, outfit with a levelled item,
//! a templated NPC drawn from a levelled character), stored as Mudcrab's converter stores them.
use rusqlite::{params, Connection};
use shared::records::{ArchivedRecordData, ArchivedSubRecord};

fn sub(tag: &[u8; 4], data: Vec<u8>) -> ArchivedSubRecord {
    ArchivedSubRecord { tag: *tag, data }
}
fn z(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}
fn u(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}
fn acbs(female: bool, template_flags: u16) -> Vec<u8> {
    let mut d = vec![0u8; 24];
    d[0..4].copy_from_slice(&(female as u32).to_le_bytes());
    d[18..20].copy_from_slice(&template_flags.to_le_bytes());
    d
}
fn lvlo(form: u32) -> Vec<u8> {
    let mut d = vec![0u8; 12];
    d[0..2].copy_from_slice(&1u16.to_le_bytes());
    d[4..8].copy_from_slice(&form.to_le_bytes());
    d[8..10].copy_from_slice(&1u16.to_le_bytes());
    d
}

fn main() {
    let db = Connection::open(std::env::args().nth(1).expect("database")).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS records (form_id INTEGER PRIMARY KEY, record_type TEXT NOT NULL, cell_id INTEGER, worldspace_id INTEGER, load_order INTEGER NOT NULL, data BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS formid_map (form_id INTEGER PRIMARY KEY, plugin_name TEXT NOT NULL, internal_id INTEGER NOT NULL, record_type TEXT NOT NULL);",
    )
    .unwrap();
    let race = 0x13746u32;
    let mut race_data = vec![0u8; 128];
    race_data[16..20].copy_from_slice(&1.0f32.to_le_bytes());
    race_data[20..24].copy_from_slice(&0.97f32.to_le_bytes());
    let records: Vec<(u32, &str, Vec<ArchivedSubRecord>)> = vec![
        (race, "RACE", vec![sub(b"EDID", z("NordRace")), sub(b"DATA", race_data), sub(b"ANAM", z("Actors\\Character\\Character Assets\\skeleton.nif")), sub(b"WNAM", u(0x5000))]),
        (0x5000, "ARMO", vec![sub(b"EDID", z("SkinNaked")), sub(b"MODL", u(0x5001)), sub(b"MODL", u(0x5002))]),
        (0x5001, "ARMA", vec![sub(b"BOD2", u(0x4)), sub(b"RNAM", u(race)), sub(b"MOD2", z("Actors\\Character\\Character Assets\\FemaleBody_1.nif")), sub(b"MOD3", z("Actors\\Character\\Character Assets\\FemaleBody_1.nif"))]),
        (0x5002, "ARMA", vec![sub(b"BOD2", u(0x8)), sub(b"RNAM", u(race)), sub(b"MOD2", z("Actors\\Character\\Character Assets\\FemaleHands_1.nif")), sub(b"MOD3", z("Actors\\Character\\Character Assets\\FemaleHands_1.nif"))]),
        (0x5100, "ARMO", vec![sub(b"EDID", z("ArmorIronCuirass")), sub(b"MODL", u(0x5101))]),
        (0x5101, "ARMA", vec![sub(b"BOD2", u(0x4)), sub(b"RNAM", u(0x19)), sub(b"MOD2", z("CreationClub\\BGSSSE052\\Armor\\Iron\\IronTorsoM_1.nif")), sub(b"MOD3", z("CreationClub\\BGSSSE052\\Armor\\Iron\\IronTorsoF_1.nif"))]),
        (0x5300, "LVLI", vec![sub(b"EDID", z("LItemArmorCuirass")), sub(b"LVLO", lvlo(0x5100))]),
        (0x5200, "OTFT", vec![sub(b"EDID", z("GuardOutfit")), sub(b"INAM", [0x5300u32].iter().flat_map(|v| v.to_le_bytes()).collect())]),
        // A guard with a FaceGen head (the sample head is Update.esm's 00002ECF).
        (0x0100_2ECF, "NPC_", vec![sub(b"EDID", z("TestGuard")), sub(b"ACBS", acbs(false, 0)), sub(b"RNAM", u(race)), sub(b"DOFT", u(0x5200)), sub(b"NAM6", 1.0f32.to_le_bytes().to_vec()), sub(b"CNTO", [0x13989u32.to_le_bytes(), 1u32.to_le_bytes()].concat()), sub(b"SNAM", [0x5400u32.to_le_bytes().to_vec(), vec![0, 0, 0, 0]].concat())]),
        (0x5400, "FACT", vec![sub(b"EDID", z("GuardFactionWhiterun"))]),
        (0x13989, "WEAP", vec![sub(b"EDID", z("SteelSword")), sub(b"MODL", z("Weapons\\Steel\\SteelSword.nif")), sub(b"DNAM", { let mut d = vec![0u8; 100]; d[0] = 1; d }), sub(b"DATA", { let mut d = vec![0u8; 10]; d[8] = 8; d })]),
        // The player's steel armour, first person (stand-in meshes: the fixture's hands).
        (0x13952, "ARMO", vec![sub(b"EDID", z("ArmorSteelCuirassA")), sub(b"MODL", u(0x5501))]),
        (0x13953, "ARMO", vec![sub(b"EDID", z("ArmorSteelGauntletsA")), sub(b"MODL", u(0x5502))]),
        (0x5501, "ARMA", vec![sub(b"BOD2", u(0x4)), sub(b"RNAM", u(0x19)), sub(b"MOD4", z("Actors\\Character\\Character Assets\\FemaleBody_1.nif"))]),
        (0x5502, "ARMA", vec![sub(b"BOD2", u(0x8)), sub(b"RNAM", u(0x19)), sub(b"MOD4", z("Actors\\Character\\Character Assets\\FemaleHands_1.nif"))]),
        // A woman drawn from a levelled character: traits and outfit come from the template.
        (0x7000, "NPC_", vec![sub(b"EDID", z("TestCitizen")), sub(b"ACBS", acbs(false, 0x101)), sub(b"TPLT", u(0x7100))]),
        (0x7100, "LVLN", vec![sub(b"EDID", z("LCharCitizen")), sub(b"LVLO", lvlo(0x7001))]),
        (0x7001, "NPC_", vec![sub(b"EDID", z("CitizenF")), sub(b"ACBS", acbs(true, 0)), sub(b"RNAM", u(race)), sub(b"NAM7", 30.0f32.to_le_bytes().to_vec())]),
        // A chicken: not humanoid, left out.
        (0x8001, "RACE", vec![sub(b"EDID", z("ChickenRace")), sub(b"ANAM", z("Actors\\Chicken\\Character Assets\\skeleton.nif"))]),
        (0x8000, "NPC_", vec![sub(b"EDID", z("Chicken")), sub(b"ACBS", acbs(false, 0)), sub(b"RNAM", u(0x8001))]),
    ];
    for (id, kind, subs) in records {
        let data = rkyv::to_bytes::<rkyv::rancor::Error>(&ArchivedRecordData { subrecords: subs }).unwrap();
        db.execute("INSERT OR REPLACE INTO records VALUES (?1, ?2, NULL, NULL, 0, ?3)", params![id as i64, kind, data.to_vec()]).unwrap();
    }
    db.execute("INSERT OR REPLACE INTO formid_map VALUES (?1, 'Update.esm', ?2, 'NPC_')", params![0x0100_2ECFi64, 0x2ECFi64]).unwrap();
    println!("records written");
}
