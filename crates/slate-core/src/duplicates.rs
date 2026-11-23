//! Review candidates only: never removes photos automatically.
use crate::store::AlbumCatalog;
#[derive(Clone)]
pub struct Fingerprint {
    pub id: String,
    pub exact: [u8; 32],
    pub difference: u64,
    pub width: u32,
    pub height: u32,
    pub color: [u8; 3],
}
#[derive(Clone, Debug)]
pub struct DuplicatePair {
    pub first: String,
    pub second: String,
    pub exact: bool,
}
pub fn candidates(items: &[Fingerprint], catalog: &AlbumCatalog) -> Vec<DuplicatePair> {
    let mut result = Vec::new();
    for (row, a) in items.iter().enumerate() {
        for b in &items[row + 1..] {
            let exact = a.exact == b.exact;
            let x = u64::from(a.width) * u64::from(b.height);
            let y = u64::from(b.width) * u64::from(a.height);
            let similar = a.width > 0
                && b.width > 0
                && x > 0
                && y > 0
                && x.abs_diff(y) <= x.max(y) / 20
                && (a.difference ^ b.difference).count_ones() <= 5
                && a.color
                    .iter()
                    .zip(b.color)
                    .all(|(a, b)| a.abs_diff(b) <= 24);
            if (exact || similar) && !catalog.pair_ignored(&a.id, &b.id) {
                result.push(DuplicatePair {
                    first: a.id.clone(),
                    second: b.id.clone(),
                    exact,
                });
                if result.len() == 10_000 {
                    return result;
                }
            }
        }
    }
    result.sort_by_key(|pair| !pair.exact);
    result
}
