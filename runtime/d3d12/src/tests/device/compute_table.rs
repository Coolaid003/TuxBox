use super::*;
use tuxbox_dxbc::rootsig::{RootSig, parse_rts0};

const TABLE: u32 = 0;
const CONSTANTS: u32 = 1;
const ROOT_SRV: u32 = 3;

#[test]
fn an_original_root_keeps_sparse_consumer_records_without_declared_holes() {
    let binding = |slot| tuxbox_dxbc::compute_table::Binding { table: 1, kind: 0, register: slot, space: 2, slot };
    let table = OriginalTable::new(vec![0, 9], vec![(1, 2..3), (1, 8..9)], &[binding(2), binding(8)]).unwrap();
    assert_eq!(table.lengths, [0, 9]);
    assert!(table.active[0].is_empty());
    assert_eq!(table.active[1], [2..3, 8..9]);
    assert_eq!(table.views, [(1, 2..3), (1, 8..9)]);
}

#[test]
#[cfg_attr(miri, ignore = "calls GetErrorInfo, which Miri cannot emulate")]
fn original_footprints_refuse_overflow_or_inconsistent_parameters_and_lengths() {
    let binding = |table, slot| tuxbox_dxbc::compute_table::Binding { table, kind: 1, register: 3, space: 2, slot };
    for bindings in [[binding(1, u32::MAX)], [binding(2, 0)], [binding(1, 9)]] {
        assert!(OriginalTable::new(vec![0, 9], Vec::new(), &bindings).is_err());
    }
}

/// A version 1.1 RTS0 with the given root flags and parameter types: tables of
/// four SRVs, four root constants at b0, root SRVs at t0.
fn root(flags: u32, kinds: &[u32]) -> RootSig {
    let header = 24 + 12 * kinds.len() as u32;
    let mut words = vec![2, kinds.len() as u32, 24, 0, 0, flags];
    let mut body: Vec<u32> = Vec::new();
    for &kind in kinds {
        let at = header + 4 * body.len() as u32;
        words.extend([kind, 0, at]);
        match kind {
            TABLE => body.extend([1, at + 8, 0, 4, 0, 0, 0, 0]),
            CONSTANTS => body.extend([0, 0, 4]),
            _ => body.extend([0, 0, 0]),
        }
    }
    words.extend(body);
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    parse_rts0(&bytes).expect("a valid test root")
}

#[test]
fn ordinary_single_table_raster_constants_take_the_corroborated_path() {
    assert!(corroborated_raster_root(&root(1, &[TABLE, CONSTANTS])));
    assert!(corroborated_raster_root(&root(0, &[TABLE, CONSTANTS, CONSTANTS])));
    // Bare-table roots keep the existing path that can read their reflection
    // without user-data records. Heap-indexed roots keep scalar-index recovery.
    assert!(!corroborated_raster_root(&root(0, &[TABLE])));
    assert!(!corroborated_raster_root(&root(0x400, &[TABLE, CONSTANTS])));
    assert!(!corroborated_raster_root(&root(0x800, &[TABLE, CONSTANTS])));
    assert!(!corroborated_raster_root(&root(0, &[TABLE, ROOT_SRV])));
    assert!(!corroborated_raster_root(&root(0, &[TABLE, CONSTANTS, TABLE])));
    // Existing multi-table roots retain descriptor and constant tails.
    assert!(corroborated_raster_root(&root(0, &[TABLE, TABLE, ROOT_SRV, CONSTANTS])));
}

#[test]
fn bindless_compute_roots_have_no_tables_and_index_the_heap() {
    assert!(bindless_compute_root(&root(0x400, &[CONSTANTS])));
    assert!(bindless_compute_root(&root(0x400, &[CONSTANTS, ROOT_SRV])));
    assert!(bindless_compute_root(&root(0x400, &[])));
    // Without the flag the program cannot reach the heap by index.
    assert!(!bindless_compute_root(&root(0, &[CONSTANTS])));
    // The appended index map needs two of the root's 64 DWORDs: 15 constant
    // parameters of four and a root SRV leave exactly that.
    let full = |extra: &[u32]| root(0x400, &[&[CONSTANTS; 15][..], extra].concat());
    assert!(bindless_compute_root(&full(&[ROOT_SRV])));
    assert!(!bindless_compute_root(&full(&[CONSTANTS])));
    // A table keeps the existing reflected paths.
    assert!(!bindless_compute_root(&root(0x400, &[TABLE, CONSTANTS])));
}

#[test]
fn tabled_compute_roots_that_index_the_heap_take_the_index_map() {
    assert!(heap_indexed_tabled_root(&root(0x400, &[TABLE]), Extras::default()));
    assert!(heap_indexed_tabled_root(&root(0x400, &[TABLE, TABLE, CONSTANTS]), Extras::default()));
    assert!(!heap_indexed_tabled_root(&root(0, &[TABLE]), Extras::default()));
    // 15 constant parameters of four and two tables leave exactly the map's
    // two DWORDs; a third table leaves one.
    let full = |extra: &[u32]| root(0x400, &[&[CONSTANTS; 15][..], extra].concat());
    assert!(heap_indexed_tabled_root(&full(&[TABLE, TABLE]), Extras::default()));
    assert!(!heap_indexed_tabled_root(&full(&[TABLE, TABLE, TABLE]), Extras::default()));
    // Appending both the index map (2 DWORDs) and the stride table (2 DWORDs)
    // requires 4 free DWORDs (budget <= 60).
    let strides = Extras { strides: true, heap_writes: false, reads: false };
    assert!(heap_indexed_tabled_root(&full(&[]), strides));
    assert!(!heap_indexed_tabled_root(&full(&[TABLE]), strides));
    // The heap write bitmap is appended only where it fits: asking for it
    // never keeps a root from the index map.
    let bitmap = Extras { strides: false, heap_writes: true, reads: false };
    assert!(heap_indexed_tabled_root(&full(&[TABLE, TABLE]), bitmap));
    assert!(heap_indexed_tabled_root(&full(&[]), Extras { strides: true, heap_writes: true, reads: false }));
}

#[test]
fn read_residency_takes_the_bitmap_only_where_the_root_indexes_the_heap() {
    let reads = Extras { strides: false, heap_writes: false, reads: true };
    // CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED (0x400): the program can read any view.
    assert!(reads.bitmap(0x400) && reads.any(0x400));
    // A root that only binds tables names its views already.
    assert!(!reads.bitmap(0) && !reads.any(0));
    // Stores take it whatever the root.
    assert!(Extras { strides: false, heap_writes: true, reads: false }.bitmap(0));
    assert!(!Extras::default().bitmap(0x400));
}
