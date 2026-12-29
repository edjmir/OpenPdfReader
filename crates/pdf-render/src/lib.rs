//! Poppler-backed reading and rendering (the "read path").
//!
//! Implements the traits defined in [`pdf_core`]. The UI never uses this crate
//! directly beyond constructing a document; everything else goes through the
//! `pdf_core::PdfDocument` trait.

mod annotations;
mod document;
mod images;
mod links;
mod memory;
mod outline;
mod renderer;
mod signatures;
mod text;

pub use document::PopplerDocument;
