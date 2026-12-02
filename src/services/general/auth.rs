//! `AuthService` — the [`IAuthService`] impl behind register, sign-in, refresh, sign-out, and
//! password reset (technical-spec §6, §7, §8; password-reset technical-spec §6, §9, §13;
//! session-revocation technical-spec §6).

use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use sea_orm::ActiveValue::Set;
use sea_orm::{ColumnTrait, SqlErr};
use tracing::Instrument;

use crate::core::entities::{outbox_message, password_reset_code, refresh_token, user};
use crate::core::enums::{OutboxKind, UserRole};
use crate::core::extensions::password::{DummyHash, HashPermit, hash_password, verify_password};
use crate::core::extensions::reset_code;
use crate::core::notifications::email::IEmailSender;
use crate::core::services::general::auth::{IAuthService, IssuedTokens};
use crate::core::settings::config::Settings;
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::core::utilities::realtime::IRealtimePush;
use crate::infrastructure::persistence::{Q, RepositoryFactory, UnitOfWork};
use crate::utilities::realtime::{CLOSE_SESSION_REVOKED, RealtimeMessage};
use crate::web::extensions::jwt;
use crate::web::extensions::refresh_token as refresh;

/// The credential service: the pool factory, the resolved settings, the boot-time dummy hash
/// that keeps the unknown-email sign-in path in timing parity with a real one, and the
/// outbound mail seam the reset flow spawns its send onto.
pub struct AuthService {
    /// The pool factory. Every operation builds a fresh per-request repository from it, so a
    /// write is stamped by the acting session rather than a boot session (CLAUDE rule 7).
    db: RepositoryFactory,
    /// The resolved configuration, read for the JWT secret/issuer/audience, the two TTLs, the
    /// Argon2 cost parameters, and the two OTP thresholds.
    settings: Arc<Settings>,
    /// One Argon2id hash of a fixed non-secret, built once at construction from the same cost
    /// real hashes use, so the unknown-email path spends exactly one verification's worth of
    /// CPU before returning `INVALID_CREDENTIALS` (technical-spec §7, decision 4).
    dummy_hash: DummyHash,
    /// The email sender (password-reset technical-spec §7, §8), behind an `Arc` because the
    /// send it is read for is **spawned** and the task must own a handle that outlives the
    /// request.
    mail: Arc<dyn IEmailSender>,
    /// The realtime push seam (realtime-websocket-push technical-spec §7), behind an `Arc` for
    /// the same reason [`mail`](Self::mail) is: the push is **spawned**, so the task has to own
    /// a handle that outlives the request it was started from.
    realtime: Arc<dyn IRealtimePush>,
}

impl AuthService {
    /// Build the service, computing the dummy hash once (one real Argon2id hash at the
    /// configured cost).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] (the coarse internal 500 path) if the dummy hash cannot
    /// be built.
    pub async fn new(
        db: RepositoryFactory,
        settings: Arc<Settings>,
        mail: Arc<dyn IEmailSender>,
        realtime: Arc<dyn IRealtimePush>,
    ) -> Result<Self, AppError> {
        let auth = &settings.auth;
        let dummy_hash = DummyHash::new(
            auth.argon2_memory_kib,
            auth.argon2_iterations,
            auth.argon2_parallelism,
        )
        .await?;
        Ok(Self {
            db,
            settings,
            dummy_hash,
            mail,
            realtime,
        })
    }

    /// Sign a fresh access token and persist a fresh refresh token for `user_id`, both at
    /// `session_version`, returning the pair. The version comes from the read that authorised
    /// the issue (D109).
    async fn issue_tokens(
        &self,
        user_id: i64,
        role: UserRole,
        session_version: i32,
    ) -> Result<IssuedTokens, AppError> {
        let auth = &self.settings.auth;
        let access_token = jwt::sign(
            user_id,
            role,
            session_version,
            auth.jwt_secret.as_bytes(),
            &auth.jwt_issuer,
            &auth.jwt_audience,
            Duration::seconds(auth.access_ttl_secs as i64),
        )?;

        let issued = refresh::generate()?;
        let session = SessionContext::for_actor(user_id.to_string());
        let row = refresh_token::ActiveModel {
            token_hash: Set(issued.hash),
            user_id: Set(user_id),
            session_version: Set(session_version),
            expires_at: Set(Utc::now() + Duration::seconds(auth.refresh_ttl_secs as i64)),
            ..Default::default()
        };
        self.db
            .repository::<refresh_token::Entity>(&session)
            .add(row)
            .await?;

        Ok(IssuedTokens {
            access_token,
            refresh_token: issued.plaintext,
            expires_in: auth.access_ttl_secs as i64,
        })
    }

    /// The body of [`refresh`](IAuthService::refresh), run inside a live [`UnitOfWork`]. It
    /// refuses a token whose session version is not its account's (D109).
    async fn rotate_within(
        &self,
        uow: &UnitOfWork,
        token_hash: &str,
    ) -> Result<IssuedTokens, AppError> {
        let consumed = uow
            .repository::<refresh_token::Entity>(&SessionContext::anonymous())
            .consume_if_live(token_hash)
            .await?
            .ok_or(AppError::InvalidRefreshToken)?;
        let user_id = consumed.user_id;

        let account = uow
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(user_id)))
            .await?
            .ok_or(AppError::InvalidRefreshToken)?;

        if consumed.session_version != account.session_version {
            return Err(AppError::InvalidRefreshToken);
        }

        let auth = &self.settings.auth;
        let access_token = jwt::sign(
            user_id,
            account.user_type,
            account.session_version,
            auth.jwt_secret.as_bytes(),
            &auth.jwt_issuer,
            &auth.jwt_audience,
            Duration::seconds(auth.access_ttl_secs as i64),
        )?;

        let issued = refresh::generate()?;
        let actor = SessionContext::for_actor(user_id.to_string());
        let replacement = refresh_token::ActiveModel {
            token_hash: Set(issued.hash),
            user_id: Set(user_id),
            session_version: Set(account.session_version),
            expires_at: Set(Utc::now() + Duration::seconds(auth.refresh_ttl_secs as i64)),
            ..Default::default()
        };
        uow.repository::<refresh_token::Entity>(&actor)
            .add(replacement)
            .await?;

        Ok(IssuedTokens {
            access_token,
            refresh_token: issued.plaintext,
            expires_in: auth.access_ttl_secs as i64,
        })
    }

    /// Load the live account for a canonical `email`, or `None`.
    async fn account_by_email<C: sea_orm::ConnectionTrait>(
        repo: &crate::infrastructure::persistence::Repository<user::Entity, C>,
        email: &str,
    ) -> Result<Option<user::Model>, AppError> {
        repo.get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))
            .await
    }

    /// The body of [`request_password_reset`](IAuthService::request_password_reset)'s write,
    /// run inside a live [`UnitOfWork`].
    async fn issue_code_within(
        uow: &UnitOfWork,
        user_id: i64,
        code_hash: String,
        expires_at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let session = SessionContext::anonymous();
        let codes = uow.repository::<password_reset_code::Entity>(&session);

        codes.supersede_live_for_user(user_id).await?;
        codes
            .add(password_reset_code::ActiveModel {
                user_id: Set(user_id),
                code_hash: Set(code_hash),
                expires_at: Set(expires_at),
                ..Default::default()
            })
            .await?;

        Ok(())
    }

    /// Hand the reset message to the sender **on a detached task**, and return immediately.
    fn spawn_reset_email(&self, user_id: i64, to: String, code: String) {
        let mail = Arc::clone(&self.mail);
        let auth = &self.settings.auth;
        let ttl = StdDuration::from_secs(u64::from(auth.otp_ttl_secs));
        let max_attempts = auth.otp_max_attempts;

        let send = async move {
            if let Err(error) = mail
                .send_password_reset(&to, &code, ttl, max_attempts)
                .await
            {
                tracing::warn!(
                    user_id,
                    error = %error,
                    "the password-reset email was not sent; the request was already answered \
                     and nothing will retry it"
                );
            }
        };
        tokio::spawn(send.instrument(tracing::Span::current()));
    }

    /// Tell this account's live sockets that their session is gone, and then close them — **on
    /// one detached task** — and return immediately (realtime-websocket-push technical-spec §7).
    fn spawn_session_revoked_push(&self, user_id: i64) {
        let realtime = Arc::clone(&self.realtime);

        let push = async move {
            realtime
                .send_to_user(user_id, &RealtimeMessage::session_revoked())
                .await;
            realtime
                .disconnect_user(user_id, CLOSE_SESSION_REVOKED)
                .await;
        };
        tokio::spawn(push.instrument(tracing::Span::current()));
    }

    /// The body of [`reset_password`](IAuthService::reset_password), run inside a live
    /// [`UnitOfWork`]. It hashes on `permit`, which the caller took before it opened the
    /// transaction, and takes no second one (D105).
    async fn reset_within(
        &self,
        uow: &UnitOfWork,
        email: &str,
        code_hash: &str,
        new_password: &str,
        permit: HashPermit,
    ) -> Result<Presentation, AppError> {
        let anonymous = SessionContext::anonymous();

        let Some(account) =
            Self::account_by_email(&uow.repository::<user::Entity>(&anonymous), email).await?
        else {
            return Ok(Presentation::Rejected);
        };

        let consumed = uow
            .repository::<password_reset_code::Entity>(&anonymous)
            .charge_attempt_and_consume_match(
                account.user_id,
                code_hash,
                self.settings.auth.otp_max_attempts,
            )
            .await?;
        let Some(consumed) = consumed else {
            return Ok(Presentation::Rejected);
        };

        let auth = &self.settings.auth;
        let password_hash = permit
            .hash_password(
                new_password.to_owned(),
                auth.argon2_memory_kib,
                auth.argon2_iterations,
                auth.argon2_parallelism,
            )
            .await?;

        let actor = SessionContext::for_actor(account.user_id.to_string());
        uow.repository::<user::Entity>(&actor)
            .update(user::ActiveModel {
                user_id: Set(account.user_id),
                password_hash: Set(password_hash),
                ..Default::default()
            })
            .await?;

        uow.repository::<user::Entity>(&actor)
            .bump_session_version(account.user_id)
            .await?;

        uow.repository::<refresh_token::Entity>(&actor)
            .revoke_all_for_user(account.user_id)
            .await?;

        let queued = uow
            .repository::<outbox_message::Entity>(&actor)
            .add(outbox_message::ActiveModel {
                kind: Set(OutboxKind::PasswordChanged),
                user_id: Set(account.user_id),
                next_attempt_at: Set(consumed.consumed_at.unwrap_or_else(Utc::now)),
                ..Default::default()
            })
            .await?;

        Ok(Presentation::Accepted {
            user_id: account.user_id,
            message_id: queued.outbox_message_id,
        })
    }
}

/// What one presentation of a reset code did inside its transaction — and therefore whether
/// the caller commits or rolls back.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Presentation {
    /// The code matched a live row: it is consumed, the new hash is written, the account's
    /// session version moves on (D108), every live refresh token for the account is revoked,
    /// and the password-changed notice is queued. Commit, answer 204, and push the account's
    /// sockets closed.
    Accepted {
        /// The account whose password was reset — one of the two identifiers anything
        /// downstream of this presentation may carry into a log line (security.md §2 `\[HARD\]`).
        user_id: i64,
        /// The queued notice's `outbox_message_id`, off the `RETURNING` of the insert above —
        /// the other of the two. Carried out rather than logged in place because the row is
        /// only real once the caller's `COMMIT` returns (correlation-ids technical-spec §6.3).
        message_id: i64,
    },
    /// The code did not redeem — no account, no live code, a wrong code, an expired one, an
    /// already-consumed one, or a budget already spent. Commit **anyway** (the attempt was
    /// charged), then answer the one opaque [`AppError::InvalidOtp`] all six share.
    Rejected,
}

#[async_trait]
impl IAuthService for AuthService {
    async fn register(
        &self,
        email: &str,
        password: &str,
        full_name: &str,
    ) -> Result<IssuedTokens, AppError> {
        let auth = &self.settings.auth;
        let password_hash = hash_password(
            password.to_owned(),
            auth.argon2_memory_kib,
            auth.argon2_iterations,
            auth.argon2_parallelism,
        )
        .await?;

        let model = user::ActiveModel {
            email: Set(email.to_owned()),
            password_hash: Set(password_hash),
            full_name: Set(full_name.to_owned()),
            user_type: Set(UserRole::User),
            ..Default::default()
        };
        let created = self
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .add(model)
            .await
            .map_err(map_unique_violation)?;

        self.issue_tokens(created.user_id, created.user_type, created.session_version)
            .await
    }

    async fn login(&self, email: &str, password: &str) -> Result<IssuedTokens, AppError> {
        let account = self
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))
            .await?;

        let Some(account) = account else {
            self.dummy_hash.verify(password.to_owned()).await?;
            return Err(AppError::InvalidCredentials);
        };

        let matches = verify_password(password.to_owned(), account.password_hash.clone()).await?;
        if !matches {
            return Err(AppError::InvalidCredentials);
        }

        let actor = SessionContext::for_actor(account.user_id.to_string());
        let stamp = user::ActiveModel {
            user_id: Set(account.user_id),
            last_login: Set(Some(Utc::now())),
            ..Default::default()
        };
        self.db
            .repository::<user::Entity>(&actor)
            .update(stamp)
            .await?;

        self.issue_tokens(account.user_id, account.user_type, account.session_version)
            .await
    }

    async fn refresh(&self, refresh_token: &str) -> Result<IssuedTokens, AppError> {
        let token_hash = refresh::hash(refresh_token);

        let uow = self.db.begin_transaction().await?;
        match self.rotate_within(&uow, &token_hash).await {
            Ok(tokens) => {
                uow.save_changes().await?;
                Ok(tokens)
            }
            Err(err) => {
                uow.rollback().await?;
                Err(err)
            }
        }
    }

    async fn logout(&self, refresh_token: &str) -> Result<(), AppError> {
        let token_hash = refresh::hash(refresh_token);

        self.db
            .repository::<refresh_token::Entity>(&SessionContext::anonymous())
            .consume_if_live(&token_hash)
            .await?;

        Ok(())
    }

    async fn request_password_reset(&self, email: &str) -> Result<(), AppError> {
        let account = Self::account_by_email(
            &self
                .db
                .repository::<user::Entity>(&SessionContext::anonymous()),
            email,
        )
        .await?;
        let Some(account) = account else {
            return Ok(());
        };

        let issued = reset_code::generate()?;
        let expires_at = Utc::now() + Duration::seconds(i64::from(self.settings.auth.otp_ttl_secs));

        let uow = self.db.begin_transaction().await?;
        match Self::issue_code_within(&uow, account.user_id, issued.hash, expires_at).await {
            Ok(()) => uow.save_changes().await?,
            Err(err) => {
                uow.rollback().await?;
                return Err(err);
            }
        }

        self.spawn_reset_email(account.user_id, email.to_owned(), issued.plaintext);

        Ok(())
    }

    async fn reset_password(
        &self,
        email: &str,
        code: &str,
        new_password: &str,
    ) -> Result<(), AppError> {
        let code_hash = reset_code::hash(code);

        let permit = HashPermit::acquire().await?;
        let uow = self.db.begin_transaction().await?;
        match self
            .reset_within(&uow, email, &code_hash, new_password, permit)
            .await
        {
            Ok(outcome) => {
                uow.save_changes().await?;
                match outcome {
                    Presentation::Accepted {
                        user_id,
                        message_id,
                    } => {
                        tracing::info!(
                            message_id,
                            user_id,
                            "the password-changed notice was queued"
                        );

                        self.spawn_session_revoked_push(user_id);
                        Ok(())
                    }
                    Presentation::Rejected => Err(AppError::InvalidOtp),
                }
            }
            Err(err) => {
                uow.rollback().await?;
                Err(err)
            }
        }
    }
}

/// Translate the registration-race unique violation to [`AppError::EmailExists`], leaving
/// every other error untouched.
fn map_unique_violation(err: AppError) -> AppError {
    if let AppError::Database(ref db_err) = err
        && let Some(SqlErr::UniqueConstraintViolation(_)) = db_err.sql_err()
    {
        return AppError::EmailExists;
    }
    err
}

#[cfg(test)]
#[path = "../../../tests/services/general/auth.rs"]
mod tests;
