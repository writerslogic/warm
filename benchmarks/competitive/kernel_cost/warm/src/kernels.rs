// The WARM traversal kernels, compiled from the unmodified sources under src/core/qgraph.
// The sources are `pub(crate)`, so they are included by path into this crate with the same
// module nesting (`kernels::{dots,tier,x86,prefetch}` and a sibling `vnni`).
#![allow(dead_code, unused_imports)]

pub(crate) const QUERY_BITS: usize = 4;

#[path = "../../../../../src/core/qgraph/kernels/dots.rs"]
pub(crate) mod dots;
#[path = "../../../../../src/core/qgraph/kernels/prefetch.rs"]
pub(crate) mod prefetch;
#[path = "../../../../../src/core/qgraph/kernels/tier.rs"]
pub(crate) mod tier;
#[path = "../../../../../src/core/qgraph/kernels/x86.rs"]
pub(crate) mod x86;

pub(crate) use dots::*;
pub(crate) use prefetch::*;

pub(crate) fn tier_id() -> u8 {
    tier::get()
}
