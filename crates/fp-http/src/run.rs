//! Running filesystem and database work on the blocking pool (one place; was copied per module).

use std::sync::Arc;

use crate::error::ApiError;
use crate::{AppState, Ctx};

/// Run `f` on the blocking pool.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
}

/// Run `f` on the blocking pool while the indexer pauses (files change under it).
pub(crate) async fn blocking_busy<T: Send + 'static>(
    st: &AppState,
    ctx: &Arc<Ctx>,
    f: impl FnOnce(&AppState, &Ctx) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let (st, ctx) = (st.clone(), ctx.clone());
    blocking(move || {
        let _busy = st.busy();
        f(&st, &ctx)
    })
    .await
}
