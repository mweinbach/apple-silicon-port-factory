//! Native amplification and mesh stages. The cache checks the original
//! payload and raster interfaces even when no build tools are available.

mod link;
pub(crate) use link::check_link;
