//! Private operations on the same guest token state used by Advapi32.
//! See Microsoft Learn NtCompareTokens and NtDuplicateToken. The object
//! manager here has no token DACL check for granting additional handle
//! access, so duplication can preserve or narrow the source handle rights.

use super::{
    TokenObj, SECURITY_IMPERSONATION, SE_GROUP_ENABLED, SE_GROUP_INTEGRITY, SE_PRIVILEGE_ENABLED,
    TOKEN_IMPERSONATION, TOKEN_PRIMARY,
};
use crate::handles;
use crate::types::{err::*, HANDLE};
use std::sync::Arc;

const TOKEN_DUPLICATE: u32 = 2;
const TOKEN_QUERY: u32 = 8;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 16;

/// Validate before constructing any guest identity. LowBox creation uses
/// the same source checks but cannot commit without an AppContainer model.
pub(crate) fn prepare_token_duplicate(
    existing: HANDLE,
    access: u32,
    level: Option<u32>,
    effective_only: bool,
    token_type: u32,
) -> Result<impl FnOnce() -> HANDLE, u32> {
    let source = TokenObj::resolve(existing, TOKEN_DUPLICATE)?;
    if !matches!(token_type, TOKEN_PRIMARY | TOKEN_IMPERSONATION) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let level = level.unwrap_or(if source.token_type == TOKEN_IMPERSONATION {
        source.imp_level
    } else {
        SECURITY_IMPERSONATION
    });
    if level > 3
        || source.token_type == TOKEN_IMPERSONATION
            && (token_type == TOKEN_PRIMARY && source.imp_level < SECURITY_IMPERSONATION
                || token_type == TOKEN_IMPERSONATION && level > source.imp_level)
    {
        return Err(1346); // ERROR_BAD_IMPERSONATION_LEVEL
    }
    let requested = TokenObj::access_mask(access & !MAXIMUM_ALLOWED);
    if requested & !source.access != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let rights = if access == 0 || access & MAXIMUM_ALLOWED != 0 {
        source.access
    } else {
        requested
    };
    Ok(move || {
        let mut state = source.snapshot();
        if effective_only {
            // Deny-only and integrity entries remain effective constraints.
            state.groups.retain(|(_, flags)| {
                flags & (SE_GROUP_ENABLED | SE_GROUP_USE_FOR_DENY_ONLY | SE_GROUP_INTEGRITY) != 0
            });
            state
                .privileges
                .retain(|(_, flags)| flags & SE_PRIVILEGE_ENABLED != 0);
        }
        handles::insert(source.duplicate(token_type, level, rights, state))
    })
}

pub(crate) fn compare_guest_tokens(first: HANDLE, second: HANDLE) -> Result<bool, u32> {
    // A duplicate may have a different token ID, owner and default DACL.
    // Compare access-check inputs. Handle access still matters on both
    // handles, even when they point to a single underlying token.
    let a = TokenObj::resolve(first, TOKEN_QUERY)?;
    let b = TokenObj::resolve(second, TOKEN_QUERY)?;
    if a.anonymous != b.anonymous {
        return Ok(false);
    }
    if Arc::ptr_eq(&a.state, &b.state) {
        return Ok(true);
    }
    let mut left = a.snapshot();
    let mut right = b.snapshot();
    // The provider has one non-anonymous guest user. SID attributes, the
    // mandatory label (in Groups) and enabled privilege bits vary by token.
    for state in [&mut left, &mut right] {
        state.groups.sort_unstable();
        state.restricted.sort_unstable();
        state.privileges.sort_unstable();
    }
    Ok(left.user_attrs == right.user_attrs
        && left.groups == right.groups
        && left.restricted == right.restricted
        && left.write_restricted == right.write_restricted
        && left.mandatory_policy == right.mandatory_policy
        && left.privileges == right.privileges)
}
