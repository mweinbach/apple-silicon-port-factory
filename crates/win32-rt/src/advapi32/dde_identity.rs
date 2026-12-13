//! Local DDE conversations retain the guest client's effective identity.
//! No token handle crosses the message boundary. Dynamic tracking follows
//! adjustments to that token, never a replacement token from another client.

use super::{
    current_thread_impersonation_token, new_process_token_handle,
    set_current_thread_impersonation_token, TokenObj, SECURITY_IMPERSONATION, SE_GROUP_ENABLED,
    SE_GROUP_INTEGRITY, SE_PRIVILEGE_ENABLED, TOKEN_IMPERSONATION,
};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct DdeIdentity {
    source: Arc<TokenObj>,
    level: u32,
    effective_only: bool,
}

impl DdeIdentity {
    pub(crate) fn capture(level: u32, dynamic: bool, effective_only: bool) -> Result<Self, u32> {
        let source =
            current_thread_impersonation_token().unwrap_or_else(|| new_process_token_handle(8));
        if level == 0
            || source.anonymous
            || level > SECURITY_IMPERSONATION
            || level > source.imp_level
        {
            return Err(1346); // ERROR_BAD_IMPERSONATION_LEVEL
        }
        let source = if dynamic {
            source
        } else {
            source.duplicate(TOKEN_IMPERSONATION, level, 8, source.snapshot())
        };
        Ok(Self {
            source,
            level,
            effective_only,
        })
    }

    pub(crate) fn apply(&self) {
        let mut state = self.source.snapshot();
        if self.effective_only {
            const DENY_ONLY: u32 = 0x10;
            state
                .privileges
                .retain(|(_, attributes)| *attributes & SE_PRIVILEGE_ENABLED != 0);
            state.groups.retain(|(_, attributes)| {
                *attributes & (SE_GROUP_ENABLED | DENY_ONLY | SE_GROUP_INTEGRITY) != 0
            });
        }
        // Preserve the client's restrictions and never mutate its state.
        let token = self
            .source
            .duplicate(TOKEN_IMPERSONATION, self.level, 8, state);
        set_current_thread_impersonation_token(Some(token));
    }
}
