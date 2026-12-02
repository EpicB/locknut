//! Who is acting in the current request.

/// The identity stamped onto audit columns by the repository layer.
#[derive(Debug, Clone, Default)]
pub struct SessionContext {
    /// `None` is "no authenticated actor". Private so that the empty-string convention
    /// in [`actor_id`](Self::actor_id) stays an implementation detail of this file
    /// rather than something every call site has to remember.
    actor_id: Option<String>,
}

impl SessionContext {
    /// A context with no authenticated actor.
    pub fn anonymous() -> Self {
        Self { actor_id: None }
    }

    /// A context acting as `id`.
    pub fn for_actor(id: impl Into<String>) -> Self {
        Self {
            actor_id: Some(id.into()),
        }
    }

    /// Whether an actor is attached to this context.
    pub fn is_authenticated(&self) -> bool {
        self.actor_id.is_some()
    }

    /// The value stamped into `created_by` / `updated_by`.
    pub fn actor_id(&self) -> &str {
        self.actor_id.as_deref().unwrap_or("")
    }
}

#[cfg(test)]
#[path = "../../../tests/core/settings/session.rs"]
mod tests;
