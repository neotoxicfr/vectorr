//! Named tuning constants. With the `tune` feature, the bench sweep (`examples/sweep.rs`) can
//! override any of them by name to measure neighbouring values; without it, [`tune`] is the
//! plain default and costs nothing.

#[cfg(feature = "tune")]
mod imp {
    use std::collections::HashMap;
    use std::sync::RwLock;

    static VALUES: RwLock<Option<HashMap<String, f64>>> = RwLock::new(None);

    pub fn tune(name: &str, default: f64) -> f64 {
        VALUES
            .read()
            .expect("tune lock")
            .as_ref()
            .and_then(|m| m.get(name).copied())
            .unwrap_or(default)
    }

    /// Overrides `name` (`None` restores its default).
    pub fn set_tune(name: &str, value: Option<f64>) {
        let mut g = VALUES.write().expect("tune lock");
        let m = g.get_or_insert_with(HashMap::new);
        match value {
            Some(v) => m.insert(name.to_string(), v),
            None => m.remove(name),
        };
    }
}

#[cfg(feature = "tune")]
pub use imp::{set_tune, tune};

/// Value of the tuning constant `name` (its default unless the bench sweep overrides it).
#[cfg(not(feature = "tune"))]
#[inline(always)]
pub fn tune(_name: &str, default: f64) -> f64 {
    default
}
