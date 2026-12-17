//! The one asset the user deleted last, kept so the message that reports the delete can bring it back

use std::sync::Arc;

use texturecraft_core::ResourceSource;

use crate::brush_preset_cmds::UserBrush;

/// What a delete took away; the next delete replaces it, and a project change drops it with the session
#[derive(Clone, Debug)]
pub enum TrashedAsset {
    /// A project image: its bytes (shared with the undo history, not copied) and where it was imported from
    ProjectImage {
        name: String,
        bytes: Arc<Vec<u8>>,
        source: Option<ResourceSource>,
        folder: Option<String>,
        flattened: bool,
        /// An SVG resource's settings and file
        svg: Option<(texturecraft_core::SvgSettings, Arc<Vec<u8>>)>,
        /// A text resource's settings, boxed so a deleted brush or file stays small
        text: Option<Box<texturecraft_core::TextSettings>>,
        /// The UV tile set it was a tile of, and its tile number
        tile: Option<(String, u32)>,
    },
    /// A saved brush that was deleted, or `replaced` by another under its name, and its place in the list
    SavedBrush { brush: Box<UserBrush>, index: usize, replaced: bool },
    /// A saved smart material or smart mask file that was deleted: where it was and what it held
    LibraryFile { path: std::path::PathBuf, bytes: Arc<Vec<u8>> },
}

impl TrashedAsset {
    /// The name the message shows
    pub fn name(&self) -> &str {
        match self {
            Self::ProjectImage { name, .. } => name,
            Self::SavedBrush { brush, .. } => &brush.name,
            Self::LibraryFile { path, .. } => path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default(),
        }
    }
}
