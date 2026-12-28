//! Test fixture: writes a cell_cache.rkyv for cell ids 1001.. with two painted layers.
use shared::{CachedLand, CellCache, TerrainLayer, TerrainWeight};

fn main() {
    let out = std::env::args().nth(1).expect("output path");
    let count: u32 = std::env::args().nth(2).expect("cell count").parse().unwrap();
    let ids: Vec<u32> = (0..count).map(|i| 1001 + i).chain(3001..3005).collect();
    let cells = ids
        .iter()
        .enumerate()
        .map(|(i, &cell_id)| CachedLand {
            cell_id,
            width: 33,
            height: 33,
            heights: vec![0.0; 33 * 33],
            normals: vec![0; 33 * 33 * 3],
            vertex_colors: vec![255; 33 * 33 * 3],
            layers: (0..4u8)
                .flat_map(|q| {
                    [
                        TerrainLayer { texture_form_id: 0x100, quadrant: q, layer: 0, is_base: true, weights: vec![] },
                        TerrainLayer {
                            texture_form_id: 0x200,
                            quadrant: q,
                            layer: 0,
                            is_base: false,
                            weights: (0..289u16).filter(|v| v % 17 < 8).map(|v| TerrainWeight { vertex: v, opacity: 1.0 }).collect(),
                        },
                    ]
                })
                .collect(),
            // Every fifth cell has water just above its lowest point.
            water_height: (cell_id < 3000 && i % 5 == 0).then_some(-1500.0),
            water_type_form_id: None,
        })
        .collect();
    let cache = CellCache { version: shared::CELL_CACHE_VERSION, cells };
    let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&cache).unwrap();
    std::fs::write(out, &bytes).unwrap();
}
