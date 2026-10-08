//! Morph's statistics.
//!
//! Pure functions: no IO, no clock. Every result is checked against the
//! Python implementation's recorded output in `fixtures/golden/`.

pub mod special;
pub mod anytime;
pub mod boundary;
pub mod comparison;
pub mod classify;
