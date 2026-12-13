//! Environment helpers.
//!
//! An empty value counts as unset: deployment files tend to have
//! `SESSION_SECRET=` in them, and an empty secret must never become a valid one.

pub fn non_empty(name: &str) -> Option<String> {
  std::env::var(name)
    .ok()
    .filter(|value| !value.trim().is_empty())
}
