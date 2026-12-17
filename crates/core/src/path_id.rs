use serde::{Deserialize, Serialize};

/// A path identity scoped to its owning path sublayer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PathId {
    /// Original row of a path saved before paths had identities.
    Legacy(u64),
    /// Identity from the project allocator.
    Stored(u64),
}
