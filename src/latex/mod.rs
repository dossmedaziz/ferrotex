//! What the editor knows about LaTeX source, worked out from the text alone. Positions are byte
//! offsets into the text unless they say otherwise.

pub mod catalog;
pub mod complete;
pub mod environments;
pub mod locate;
