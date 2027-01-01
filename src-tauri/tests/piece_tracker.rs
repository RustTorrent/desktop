//! Exercise the vendored scheduler with the desktop client's locked dependency graph.
//! The patched dependency is outside the Cargo workspace, so workspace tests would
//! otherwise skip the tracker modules' own regression tests.
#![allow(dead_code)]

use librqbit::{file_info, spawn_utils, storage};

#[path = "../../vendor/librqbit/src/bitv.rs"]
mod bitv;
#[path = "../../vendor/librqbit/src/chunk_tracker.rs"]
mod chunk_tracker;
#[path = "../../vendor/librqbit/src/piece_tracker.rs"]
mod piece_tracker;
#[path = "../../vendor/librqbit/src/type_aliases.rs"]
mod type_aliases;
#[path = "../../vendor/librqbit/src/vectored_traits.rs"]
mod vectored_traits;
