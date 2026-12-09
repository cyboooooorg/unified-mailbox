use domain::Mode;
use ports::RepositoryError;

use crate::Deps;

/// The mode in use: the one chosen at runtime, else the `DRY_RUN` default.
pub struct EffectiveMode(Deps);

impl EffectiveMode {
    pub fn new(deps: Deps) -> Self {
        EffectiveMode(deps)
    }

    /// The stored mode, else `Deps.default_mode`.
    pub async fn execute(&self) -> Result<Mode, RepositoryError> {
        Ok(self.0.settings.mode().await?.unwrap_or(self.0.default_mode))
    }
}
