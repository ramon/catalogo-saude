//! What the versioned references in `references/` have in common (ADR 0002).
//! The catalogs read their own references and do not know one another, so the
//! shared shape lives here and not in any of them.

use serde::{Deserialize, Serialize};

/// Source of a classification definition (ADR 0002).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LegendSource {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub url: String,
    pub accessed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cites: Option<String>,
}
