use serde::{Deserialize, Serialize};

/// Custom Bézier handles as offsets in the path's world or UV space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathTangents {
    pub outgoing: [f32; 3],
    /// Linked handles mirror the outgoing offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoming: Option<[f32; 3]>,
    /// Separate lengths with a direction shared by both handles.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aligned: bool,
}

impl PathTangents {
    pub fn incoming(self) -> [f32; 3] {
        self.incoming.unwrap_or_else(|| self.outgoing.map(|axis| -axis))
    }

    pub fn set_linked(&mut self, linked: bool) {
        self.incoming = (!linked).then(|| self.incoming());
        self.aligned = false;
    }

    pub fn set_aligned(&mut self) {
        self.incoming = Some(opposite_at_length(self.outgoing, self.incoming()));
        self.aligned = true;
    }

    pub fn set_handle(&mut self, incoming: bool, offset: [f32; 3]) {
        if incoming {
            if let Some(handle) = &mut self.incoming {
                *handle = offset;
                if self.aligned {
                    self.outgoing = opposite_at_length(offset, self.outgoing);
                }
            } else {
                self.outgoing = offset.map(|axis| -axis);
            }
        } else {
            self.outgoing = offset;
            if self.aligned
                && let Some(handle) = &mut self.incoming
            {
                *handle = opposite_at_length(offset, *handle);
            }
        }
    }
}

fn opposite_at_length(direction: [f32; 3], other: [f32; 3]) -> [f32; 3] {
    let length = |v: [f32; 3]| v.into_iter().map(|x| f64::from(x).powi(2)).sum::<f64>().sqrt();
    let magnitude = length(direction);
    if magnitude > 0.0 {
        let scale = -length(other) / magnitude;
        direction.map(|axis| (f64::from(axis) * scale) as f32)
    } else {
        other
    }
}
