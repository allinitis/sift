//! sift-core: the part of sift that knows nothing about windows or
//! terminals. The CLI and the gpui app are both thin layers over this.

pub mod diff;
pub mod dupes;
pub mod format;
pub mod junk;
pub mod kinds;
pub mod platform;
pub mod query;
pub mod scan;
pub mod selftest;
pub mod space;
pub mod store;
pub mod tree;

pub use scan::{scan, Progress, ScanOptions};
pub use tree::{Kind, Node, NodeId, ScanMeta, Tree, ROOT};
