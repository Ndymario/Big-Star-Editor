//! More-or-less general-purpose utility functions.

pub mod bits;
pub mod cur;
#[macro_use]
pub mod fields;
pub mod bivec;
pub mod bimap;
pub mod fixed;
pub mod view;
pub mod tree;

pub use self::bivec::BiVec;
pub use self::bimap::BiMap;
