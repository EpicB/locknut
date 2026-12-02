# `src/web/extensions/mod.rs`

The `auth-agent` home for the tokens the sign-in and refresh paths are built from: JWT
issue/verify and opaque refresh-token generation and hashing. Password hashing and the
emailed reset code are the other half, in [`crate::core::extensions`]. Nothing in this
module names an HTTP or entity type (technical-spec §7), so the service layer composes it
without this module reaching back up into the request.

Like the sibling modules, this `mod.rs` is the module's public surface and holds no
logic (code-style §8).
