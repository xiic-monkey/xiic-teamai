//! 任务附件与交付物：上传原始字节、列目录、下载与删除。

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use teamai_core::attachment::{Attachment, Deliverable};
use teamai_core::ids::{AttachmentId, CommentId, IssueId};
use teamai_service::NewAttachment;

use crate::error::{ApiError, parse_id};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    pub filename: String,
    pub content_type: Option<String>,
    pub comment_id: Option<String>,
}

pub async fn upload(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Attachment>), ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    let comment_id = match q
        .comment_id
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
    {
        Some(raw) => Some(parse_id::<CommentId>(raw, "评论")?),
        None => None,
    };
    let content_type = q.content_type.unwrap_or_else(|| {
        headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string()
    });
    let file = NewAttachment::new(q.filename, content_type, body.to_vec());
    let attachment = st.team.upload_attachment(issue_id, comment_id, file)?;
    Ok((StatusCode::CREATED, Json(attachment)))
}

pub async fn list(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Attachment>>, ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.attachments(issue_id)?))
}

pub async fn deliverables(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Deliverable>>, ApiError> {
    let issue_id: IssueId = parse_id(&id, "任务")?;
    Ok(Json(st.team.deliverables(issue_id)?))
}

pub async fn get(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Attachment>, ApiError> {
    let id: AttachmentId = parse_id(&id, "附件")?;
    Ok(Json(st.team.attachment(id)?))
}

pub async fn download(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id: AttachmentId = parse_id(&id, "附件")?;
    let attachment = st.team.attachment(id)?;
    let data = st.team.attachment_data(id)?;
    let mut response = Response::new(Body::from(data));
    if let Ok(value) = HeaderValue::from_str(&attachment.content_type) {
        response.headers_mut().insert(CONTENT_TYPE, value);
    } else {
        response.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
    }
    let disposition = content_disposition(&attachment.filename);
    response.headers_mut().insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).unwrap_or(HeaderValue::from_static("attachment")),
    );
    response.headers_mut().insert(
        axum::http::header::CONTENT_LENGTH,
        HeaderValue::from_str(&attachment.size_bytes.to_string())
            .unwrap_or(HeaderValue::from_static("0")),
    );
    Ok(response)
}

pub async fn delete(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Attachment>, ApiError> {
    let id: AttachmentId = parse_id(&id, "附件")?;
    Ok(Json(st.team.delete_attachment(id)?))
}

fn content_disposition(filename: &str) -> String {
    let ascii: String = filename
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | ' ') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
        percent_encode(filename.as_bytes())
    )
}

fn percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 3);
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'.' | b'_' | b'~') {
            out.push(*byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}
