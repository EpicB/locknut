//! File upload over HTTP: one authenticated write (file-upload technical-spec §2, §5, §14,
//! §15). **Bare `§` references in this module are to that spec**, not to the auth one
//! `controllers/auth.rs` cites, the i18n one `controllers/localization.rs` cites, or the reference-data
//! one `controllers/lookups.rs` cites.

use std::error::Error;
use std::sync::Arc;

use axum::Json;
use axum::extract::multipart::{MultipartError, MultipartRejection};
use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use http_body_util::LengthLimitError;

use super::docs;
use crate::core::dtos::upload::UploadResponse;
use crate::core::services::general::upload::IUploadService;
use crate::core::settings::error::AppError;
use crate::core::upload_filename::UploadFilename;
use crate::web::middlewares::current_user::CurrentUser;
use crate::web::startup::UploadsEnabled;

/// The name of the multipart part the file is expected on, and the only field name a
/// part-shaped rejection reports (§14.4).
const FILE_FIELD: &str = "file";

/// The 422 every part-shaped failure collapses to: one status, one code, one field name.
fn a_bad_file_part() -> AppError {
    AppError::Validation {
        fields: vec![FILE_FIELD],
    }
}

/// Is a body-length refusal anywhere in this error's source chain?
fn is_a_length_refusal(error: &(dyn Error + 'static)) -> bool {
    let mut link = Some(error);

    while let Some(current) = link {
        if current.is::<LengthLimitError>() {
            return true;
        }

        link = current.source();
    }

    false
}

/// Maps a [`MultipartError`] to its [`AppError`], and drops the error.
fn multipart_failure(error: MultipartError) -> AppError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE || is_a_length_refusal(&error) {
        return AppError::PayloadTooLarge;
    }

    a_bad_file_part()
}

/// `POST /api/uploads` — accept one file, store it, and answer with the record (§2, §14).
///
/// **201** with the stored record on success; the full failure table is §14.4 and every row of it
/// is produced here or below, and D104 adds the switch's row:
///
/// | Condition | Status | Code | Fields |
/// |---|---|---|---|
/// | no or invalid credential | 401 | `UNAUTHENTICATED` | — |
/// | body over the cap | 413 | `PAYLOAD_TOO_LARGE` | — |
/// | uploads switched off (`upload.enabled`), whatever the body | 404 | `NOT_FOUND` | — |
/// | not multipart, malformed, no `file` part, more than one part | 422 | `VALIDATION` | `["file"]` |
/// | filename missing, empty, or rejected by §9 | 422 | `VALIDATION` | `["filename"]` |
/// | bytes match no allowlist entry, zero bytes included | 415 | `UNSUPPORTED_MEDIA_TYPE` | — |
/// | the filesystem or the database refuses | 500 | `INTERNAL` | — |
///
/// 201 rather than 200 because a row now exists at the id in the body. **No `Location`** (§2): a
/// `Location` must name something a client can `GET`, and this slice ships no retrieval route —
/// a header pointing at a 404 is worse than no header.
///
/// # The order of the four steps, which is not arbitrary
///
/// The switch is ahead of all four: while [`UploadsEnabled`] is off the answer is
/// [`AppError::NotFound`], returned without looking at the multipart result, so no byte of the
/// body is read (D104).
///
/// 1. The extraction rejection is mapped and dropped — before anything is read, so a request
///    that is not multipart at all costs one branch.
/// 2. The **first** part is taken and required to be named `file`. A differently-named part is
///    the same 422 as no part: §14.4 gives them one row.
/// 3. [`UploadFilename::parse`] on the part's filename — **the first statement after
///    extraction**, before a single byte of the body is read (§9, security §5 \[HARD\]). A
///    rejected label therefore never reaches the service, never reaches the sniff, and above all
///    never reaches a `format!` — and a part carrying no filename at all is the same 422 naming
///    `filename`, because "no label" and "an unusable label" are one answer to the sender.
/// 4. The bytes are collected, and only then is a **second** part looked for. It has to be this
///    way round: `next_field` invalidates the previous field, so the check for a second part
///    cannot precede the read of the first.
///
/// The type of the content is decided nowhere in this function. §7 makes it the leading bytes'
/// business and the service's call, so no `Content-Type` from the part is read here — there is
/// deliberately not even a variable holding one.
///
/// # Errors
/// Every variant in the table above. [`AppError::Validation`] carries `&'static str` field names
/// only, so neither the sender's filename, nor the file's bytes, nor a parser's complaint about
/// them can reach the response body or a log line (security §2 \[HARD\]).
#[utoipa::path(
    post,
    path = "/api/uploads",
    tag = "uploads",
    summary = "Upload one file",
    description = "`multipart/form-data` with exactly one part, named `file`; a second \
        part, a differently named part, or no part at all is a 422. The type is read from \
        the file's leading bytes against a three-entry allowlist — PNG, JPEG, PDF — so the \
        declared content type and the file name have no say in whether it is accepted. The \
        stored name is generated by the server and is what the response returns. A deployment \
        may switch uploads off — production does — and the route then answers a signed-in \
        caller 404 with the same body any unknown path answers.",
    security(("bearerAuth" = [])),
    request_body(
        content = inline(docs::UploadForm),
        content_type = "multipart/form-data",
        description = "One part named `file`, carrying the file's bytes.",
    ),
    responses(
        (status = 201, description = "The file was stored.", body = UploadResponse),
        (status = 401, response = docs::Unauthorized),
        (status = 404, response = docs::NotFound),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 415, response = docs::UnsupportedMediaType),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn upload(
    current: CurrentUser,
    State(uploads): State<Arc<dyn IUploadService>>,
    State(UploadsEnabled(enabled)): State<UploadsEnabled>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<UploadResponse>), AppError> {
    if !enabled {
        return Err(AppError::NotFound);
    }

    let mut multipart = multipart.map_err(|_| a_bad_file_part())?;

    let Some(field) = multipart.next_field().await.map_err(multipart_failure)? else {
        return Err(a_bad_file_part());
    };

    if field.name() != Some(FILE_FIELD) {
        return Err(a_bad_file_part());
    }

    let filename = match field.file_name() {
        Some(label) => UploadFilename::parse(label)?,
        None => {
            return Err(AppError::Validation {
                fields: vec![UploadFilename::FIELD],
            });
        }
    };

    let bytes = field.bytes().await.map_err(multipart_failure)?;

    if multipart
        .next_field()
        .await
        .map_err(multipart_failure)?
        .is_some()
    {
        return Err(a_bad_file_part());
    }

    let stored = uploads.store(&current, &filename, &bytes).await?;

    Ok((StatusCode::CREATED, Json(UploadResponse::from(stored))))
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/uploads.rs"]
mod tests;
