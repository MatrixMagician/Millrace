use std::sync::Arc;

/// The kinds of the program's log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Normal,
    Info,
    Warning,
    Critical,
}

/// Where services say what happened. Cheap to clone.
#[derive(Clone)]
pub struct Reporter(Arc<dyn Fn(Severity, String) + Send + Sync>);

impl Reporter {
    pub fn new(report: impl Fn(Severity, String) + Send + Sync + 'static) -> Self {
        Self(Arc::new(report))
    }

    pub(crate) fn add(&self, severity: Severity, text: impl Into<String>) {
        (self.0)(severity, text.into());
    }
}
