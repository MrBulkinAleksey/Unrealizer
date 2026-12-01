//! Fidelity decisions attached to a character conversion.

use serde::Serialize;

/// How severe a conversion decision is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FidelitySeverity {
    /// Informational note, no data lost.
    Info,
    /// A warning about a quality or compatibility concern.
    Warning,
    /// Lossy transformation: some source information was dropped, approximated, or quantized.
    Lossy,
    /// Error: a required decision could not be satisfied.
    Error,
}

/// One recorded conversion decision.
#[derive(Debug, Clone, Serialize)]
pub struct FidelityDecision {
    pub severity: FidelitySeverity,
    /// What asset this decision is about, e.g. "mesh", "skeleton", "animation", "texture".
    pub asset: String,
    /// Which field or aspect, e.g. "influences", "bone:Spine", "frame_rate".
    pub field: Option<String>,
    /// Human-readable description of the decision.
    pub message: String,
}

/// Accumulated fidelity information for a conversion.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FidelityReport {
    pub source: String,
    pub target: String,
    pub decisions: Vec<FidelityDecision>,
    pub preserved: Vec<String>,
    pub dropped: Vec<String>,
    pub defaulted: Vec<String>,
    pub needs_editor_steps: Vec<String>,
}

impl FidelityReport {
    pub fn new(source: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            ..Default::default()
        }
    }

    pub fn note(
        &mut self,
        severity: FidelitySeverity,
        asset: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.decisions.push(FidelityDecision {
            severity,
            asset: asset.into(),
            field: None,
            message: message.into(),
        });
    }

    pub fn note_lit(&mut self, severity: FidelitySeverity, asset: &str, message: &str) {
        self.decisions.push(FidelityDecision {
            severity,
            asset: asset.to_string(),
            field: None,
            message: message.to_string(),
        });
    }

    pub fn preserve(&mut self, note: impl Into<String>) {
        let note = note.into();
        if !self.preserved.contains(&note) {
            self.preserved.push(note);
        }
    }

    pub fn preserve_lit(&mut self, note: &str) {
        if !self.preserved.contains(&note.to_string()) {
            self.preserved.push(note.to_string());
        }
    }

    pub fn loss(
        &mut self,
        severity: FidelitySeverity,
        asset: impl Into<String>,
        message: impl Into<String>,
    ) {
        let asset_str = asset.into();
        let message_str = message.into();
        self.decisions.push(FidelityDecision {
            severity,
            asset: asset_str,
            field: None,
            message: message_str.clone(),
        });
        if severity == FidelitySeverity::Lossy {
            if !self.dropped.contains(&message_str) {
                self.dropped.push(message_str);
            }
        }
    }

    pub fn loss_lit(&mut self, severity: FidelitySeverity, asset: &str, message: &str) {
        self.decisions.push(FidelityDecision {
            severity,
            asset: asset.to_string(),
            field: None,
            message: message.to_string(),
        });
        if severity == FidelitySeverity::Lossy {
            let m = message.to_string();
            if !self.dropped.contains(&m) {
                self.dropped.push(m);
            }
        }
    }

    pub fn error(&mut self, asset: impl Into<String>, message: impl Into<String>) {
        self.decisions.push(FidelityDecision {
            severity: FidelitySeverity::Error,
            asset: asset.into(),
            field: None,
            message: message.into(),
        });
    }

    pub fn error_lit(&mut self, asset: &str, message: &str) {
        self.decisions.push(FidelityDecision {
            severity: FidelitySeverity::Error,
            asset: asset.to_string(),
            field: None,
            message: message.to_string(),
        });
    }

    pub fn has_loss(&self) -> bool {
        self.decisions
            .iter()
            .any(|d| d.severity == FidelitySeverity::Lossy)
    }

    /// Record a defaulted field. Dedupes identical notes.
    pub fn defaulted(&mut self, note: impl Into<String>) {
        let note = note.into();
        if !self.defaulted.contains(&note) {
            self.defaulted.push(note);
        }
    }
}
