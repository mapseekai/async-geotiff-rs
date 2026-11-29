pub mod colormap;
pub mod encode;
pub mod expression;
mod pipeline;

#[doc(inline)]
pub use pipeline::{render, CompiledTileStyle};
